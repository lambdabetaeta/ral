//! One product's persisted account holdings: keys in its vault, declared
//! endpoints in its declarations file, each change applied live as well.
//! It sits above both [`crate::config`] and [`crate::provider`].
//!
//! Each method checks everything before it writes anything, and touches the
//! vault with the store unlocked: a keychain may stop to ask the user.

use crate::app::App;
use crate::config;
use crate::provider::Holdings;
use crate::provider::accounts::{checked_key, declare_endpoint, find, withdrawable};
use crate::provider::credential::CredentialStore;
use crate::provider::identity::{Account, Auth, Service};
use crate::provider::keychain::Keychain;
use ral_core::own::{OwnError, UserFile};
use ral_core::path::XdgKind;
use ral_core::sync::LockExt;

/// Where one product keeps what its accounts screen changes: keys in its
/// vault, declared endpoints in its declarations file.
pub struct Wallet {
    pub(crate) keychain: Keychain,
    declarations: UserFile,
    /// How the declarations file names itself when it has a complaint.
    label: &'static str,
}

impl Wallet {
    /// One app's vault and declarations file in its config home.
    ///
    /// # Errors
    /// [`OwnError::NoXdgBaseDir`] where the host names no config directory.
    pub fn of(app: App, declarations: &'static str, label: &'static str) -> Result<Self, OwnError> {
        Ok(Self {
            keychain: Keychain::for_app(app),
            declarations: UserFile::xdg(app.name(), XdgKind::Config, declarations)?,
            label,
        })
    }

    /// Load declarations, resolve and scrub environment keys, then read the vault.
    ///
    /// # Errors
    /// Returns a sentence if declarations cannot be read or decoded.
    /// An unreachable vault only reduces the available accounts.
    ///
    /// # Panics
    /// Must be called while the process is still single-threaded:
    /// the credential scrub mutates the environment.
    pub fn prepare(&self) -> Result<CredentialStore, String> {
        let store = self.swept()?;
        // At launch, what cannot be read is not offered.
        let _ = store.read_vault(&self.keychain);
        Ok(store)
    }

    /// Take the keys out of the environment, for a process that calls no provider.
    ///
    /// # Errors
    /// As [`Self::prepare`], and called as early.
    pub(crate) fn scrub(&self) -> Result<(), String> {
        self.swept().map(drop)
    }

    /// The environment's keys alone, which this takes out of it, as [`Self::prepare`] does.
    pub(crate) fn swept(&self) -> Result<CredentialStore, String> {
        let declared = self.declared();
        // The built-in services' keys go even where the file is broken.
        let services = declared.as_ref().map_or_else(|_| Vec::new(), Clone::clone);
        let store = CredentialStore::resolve_and_scrub(services);
        declared.map(|_| store)
    }

    fn declared(&self) -> Result<Vec<Service>, String> {
        Ok(config::load_declared(&self.declarations, self.label)?.services)
    }

    /// The accounts of the `declared` services and of the sign-ins, with no keychain asked.
    fn listed(declared: &[Service]) -> Result<CredentialStore, String> {
        let mut listed = CredentialStore::of(declared.to_vec());
        (listed.add_sign_ins()).map_err(|why| format!("could not read the sign-ins: {why}"))?;
        Ok(listed)
    }

    /// Have `holdings` take on what the stores hold now, for the `asking` that
    /// [`CredentialStore::asked`] numbered; it blocks on them. Returns what could not be read.
    pub(crate) fn refresh(&self, holdings: &Holdings, asking: u64) -> Option<String> {
        let store = || holdings.store.lock_ignore_poison();
        // What was changed meanwhile, here or in the declarations, is read again.
        let read = || loop {
            let since = store().changes();
            let declared = self.declared()?;
            // What hangs or cannot be read delays no withdrawal.
            if !store().redeclare(&declared, asking, since) {
                continue;
            }
            let listed = Self::listed(&declared)?;
            let every: Vec<_> = listed.known().map(|account| account.id.clone()).collect();
            if !store().renew(listed, &every, asking, since) {
                continue;
            }
            let fresh = Self::listed(&declared)?;
            let (ids, whys): (Vec<_>, Vec<_>) =
                fresh.read_vault(&self.keychain).into_iter().unzip();
            // A key is saved after its service is declared: one read for a service that is
            // still declared alike is for that address.
            if self.declared()? == declared && store().renew(fresh, &ids, asking, since) {
                return whys.into_iter().next().map_or(Ok(()), Err);
            }
        };
        (read().err()).map(|why: String| format!("the accounts stay as they were: {why}"))
    }

    /// Save `key` for the account named `id`, in force at once unless the
    /// launch environment's key outranks it. Where a key is optional, a blank
    /// one leaves the service without.
    ///
    /// # Errors
    /// Returns a plain sentence if no such account is known, if it takes no
    /// key, if the key is malformed, or if the vault would not keep it.
    pub fn set_key(&self, holdings: &Holdings, id: &str, key: &str) -> Result<(), String> {
        let account = find(&holdings.store.lock_ignore_poison(), id)?;
        // A key-bearing account's label is its service's name.
        let name = account.service.name.as_str();
        if !matches!(account.service.auth, Auth::Key(_)) {
            return Err(format!("{name} takes no key: is it the service you meant?"));
        }
        if key.trim().is_empty() && account.service.key_optional {
            return self.forget_key(holdings, id);
        }
        let key = checked_key(name, key)?;
        self.keychain.store(account.id.as_str(), &key)?;
        publish(holdings, &account, |held| held.save(key));
        Ok(())
    }

    /// Forget the key saved for the account named `id`. The account stays
    /// known, on the environment's key if it has one. Total: an account with
    /// no saved key is not an error.
    ///
    /// # Errors
    /// Returns a plain sentence if no such account is known, or if the vault
    /// would not give the key up.
    pub fn forget_key(&self, holdings: &Holdings, id: &str) -> Result<(), String> {
        let account = find(&holdings.store.lock_ignore_poison(), id)?;
        self.keychain.forget(account.id.as_str())?;
        publish(holdings, &account, Account::forget);
        Ok(())
    }

    /// Declare another service: a name, an address, the protocol it speaks,
    /// and `key` as typed, blank for none.
    ///
    /// # Errors
    /// Returns a plain sentence if the name is taken, the address is not one,
    /// the protocol is not one of [`crate::provider::identity::protocols`], the key is
    /// malformed, or the declarations file or vault refused the write.
    pub fn add_endpoint(
        &self,
        holdings: &Holdings,
        name: &str,
        endpoint: &str,
        protocol: &str,
        key: &str,
    ) -> Result<(), String> {
        let service = declare_endpoint(
            &holdings.store.lock_ignore_poison(),
            name,
            endpoint,
            protocol,
            self.label,
        )?;
        let typed = Some(key)
            .filter(|k| !k.trim().is_empty())
            .map(|k| checked_key(service.name.as_str(), k))
            .transpose()?;

        self.redeclare(|declared| {
            if declared.iter().any(|known| known.name == service.name) {
                return Err(format!(
                    "There is already a service called {}: another window or terminal added it.",
                    service.name
                ));
            }
            declared.push(service.clone());
            declared.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(())
        })?;
        let account = Account::of_service(service);
        holdings.store.lock_ignore_poison().declare(account.clone());
        // Declared now, whether or not the vault keeps the key.
        if let Some(key) = typed {
            self.keychain.store(account.id.as_str(), &key)?;
            publish(holdings, &account, |held| held.save(key));
        }
        Ok(())
    }

    /// Withdraw a declared endpoint: out of the file, the vault, and the live
    /// store.
    ///
    /// # Errors
    /// Returns a plain sentence if `id` names no known account, if it names a
    /// built-in service rather than a declared endpoint, or if the file or
    /// vault refused the write.
    pub fn forget_endpoint(&self, holdings: &Holdings, id: &str) -> Result<(), String> {
        let account = withdrawable(&holdings.store.lock_ignore_poison(), id)?;
        self.redeclare(|declared| {
            declared.retain(|known| known.name != account.service.name);
            Ok(())
        })?;
        // Before the keychain, which may hang or refuse.
        account.withdraw();
        holdings.store.lock_ignore_poison().retire(&account.id);
        self.keychain.forget(account.id.as_str())
    }

    /// Change the declarations as the file has them now: another process may
    /// have written it since this one read it.
    fn redeclare(
        &self,
        change: impl FnOnce(&mut Vec<Service>) -> Result<(), String>,
    ) -> Result<(), String> {
        let _lock = self.keychain.lock()?;
        let mut declared = config::load_declared(&self.declarations, self.label)?;
        change(&mut declared.services)?;
        config::save_declared(&self.declarations, declared, self.label)
    }
}

/// `change` the keys of `account`, unless it has left the store since it was found there,
/// and have no reading begun before this undo it.
fn publish(holdings: &Holdings, account: &Account, change: impl FnOnce(&Account)) {
    let mut store = holdings.store.lock_ignore_poison();
    store.changed();
    if let Ok(held) = find(&store, account.id.as_str())
        && held.service == account.service
    {
        change(&held);
    }
    drop(store);
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    #[test]
    fn a_change_is_made_to_the_declarations_as_they_stand() {
        ral_core::isolated!(a_change_is_made_to_the_declarations_as_they_stand, || {
            let dir = tempfile::tempdir().unwrap();
            for base in ["XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"] {
                // SAFETY: the isolated test has one thread.
                unsafe { std::env::set_var(base, dir.path()) };
            }
            let app = App::new("exarch");
            let wallet = Wallet::of(app, config::CONFIG_FILE, config::LABEL).unwrap();
            let add = |holdings: &Holdings, name| {
                wallet.add_endpoint(holdings, name, "http://localhost/v1/", "completions", "")
            };
            let [one, other] =
                [(); 2].map(|()| Holdings::offline_for_test(CredentialStore::default()));
            add(&one, "first").unwrap();
            add(&other, "second").unwrap();
            let refusal = add(&other, "first").unwrap_err();
            assert!(
                refusal.contains("already a service called first"),
                "{refusal}"
            );
            let kept = config::load_declared(&wallet.declarations, config::LABEL).unwrap();
            let names: Vec<_> = kept
                .services
                .iter()
                .map(|service| service.name.as_str())
                .collect();
            assert_eq!(names, ["first", "second"]);

            let (begun, since) = {
                let mut store = other.store.lock_ignore_poison();
                (store.asked(None), store.changes())
            };
            add(&other, "fourth").unwrap();
            let mut store = other.store.lock_ignore_poison();
            assert!(!store.renew(CredentialStore::default(), &[], begun, since));
            assert!(find(&store, "fourth").is_ok());
            drop(store);

            let held = wallet.keychain.lock().unwrap();
            let refusal = add(&one, "third").unwrap_err();
            assert!(refusal.contains("another program"), "{refusal}");
            drop(held);

            let half = "return [providers: [";
            std::fs::write(wallet.declarations.path(), half).unwrap();
            assert!(add(&one, "third").is_err());
            // A reading of it fails too, and so does what `attach` makes of it.
            let known = |holdings: &Holdings| holdings.store.lock_ignore_poison().known().len();
            let before = known(&one);
            let asking = one.store.lock_ignore_poison().asked(None);
            let why = wallet.refresh(&one, asking).expect("it says why");
            assert!(why.starts_with("the accounts stay as they were: "), "{why}");
            assert_eq!(known(&one), before);
            // SAFETY: as above.
            unsafe { std::env::set_var("OPENAI_API_KEY", "sk-planted") };
            assert!(wallet.swept().is_err());
            assert!(std::env::var_os("OPENAI_API_KEY").is_none());
            let left = std::fs::read_to_string(wallet.declarations.path()).unwrap();
            assert_eq!(left, half);
        });
    }

    /// Each reading of the declarations is given its own text by a pipe.
    #[cfg(target_os = "linux")]
    #[test]
    fn no_key_goes_to_the_address_that_its_service_had_before() {
        ral_core::isolated!(
            no_key_goes_to_the_address_that_its_service_had_before,
            || {
                let dir = tempfile::tempdir().unwrap();
                for base in ["XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"] {
                    // SAFETY: the isolated test has one thread.
                    unsafe { std::env::set_var(base, dir.path()) };
                }
                for bus in ["DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR"] {
                    // SAFETY: as above.
                    unsafe { std::env::remove_var(bus) };
                }
                let app = App::new("exarch");
                let wallet = Wallet::of(app, config::CONFIG_FILE, config::LABEL).unwrap();
                let holdings = Holdings::offline_for_test(CredentialStore::default());
                let add = |at| wallet.add_endpoint(&holdings, "local", at, "completions", "");
                add("http://localhost/old/").unwrap();
                let config = wallet.declarations.path().to_owned();
                let old = std::fs::read_to_string(&config).unwrap();
                let new = old.replace("/old/", "/new/");
                let held = find(&holdings.store.lock_ignore_poison(), "local").unwrap();
                wallet
                    .keychain
                    .store("local", &"sk-of-the-new".into())
                    .unwrap();

                // A new pipe for each text, in place before the last one is closed.
                let pipe = move |config: &std::path::Path| {
                    let next = config.with_extension("next");
                    let made = std::process::Command::new("mkfifo").arg(&next).status();
                    assert!(made.unwrap().success());
                    std::fs::rename(next, config).unwrap();
                };
                pipe(&config);
                std::thread::spawn(move || {
                    for text in std::iter::once(&old).chain(std::iter::repeat(&new)) {
                        let mut end = std::fs::File::options().write(true).open(&config).unwrap();
                        std::io::Write::write_all(&mut end, text.as_bytes()).unwrap();
                        pipe(&config);
                    }
                });
                let asking = holdings.store.lock_ignore_poison().asked(None);
                assert_eq!(wallet.refresh(&holdings, asking), None);
                assert_eq!(held.tails(), (None, None));
                let now = find(&holdings.store.lock_ignore_poison(), "local").unwrap();
                assert!(now.service.endpoint.ends_with("/new/"));
                assert_eq!(now.tails(), (None, Some("-new".into())));
            }
        );
    }
}
