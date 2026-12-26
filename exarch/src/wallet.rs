//! One product's persisted account holdings: keys in its vault, declared
//! endpoints in its declarations file. It sits above both [`crate::config`]
//! and [`crate::provider`].
//!
//! A change checks everything before it writes anything, and writes its store: it is in force once
//! [`Wallet::refresh`] has read the stores after it. The vault is touched with the
//! [`CredentialStore`] unlocked: a keychain may stop to ask the user.

use crate::app::App;
use crate::provider::accounts::{checked_key, declare_endpoint, find};
use crate::provider::credential::CredentialStore;
use crate::provider::identity::{Auth, Service, key_services};
use crate::provider::keychain::{Keychain, OS_VAULT_NAME};
use crate::provider::oauth;
use crate::{boot, config};
use ral_core::own::{OwnError, UserFile};
use ral_core::path::XdgKind;
use ral_core::sync::LockExt;
use std::collections::BTreeSet;
use std::sync::Mutex;

/// Why any of the stores did not say what it holds.
pub type Unread = BTreeSet<String>;

/// Where one product keeps what its accounts screen changes: keys in its
/// vault, declared endpoints in its declarations file.
#[derive(Clone)]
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

    /// Take the environment's keys out of it, then read the stores. What a store does not say, and
    /// that one keeps this waiting, is told on stderr.
    ///
    /// # Errors
    /// Returns a sentence if declarations cannot be read or decoded.
    ///
    /// # Panics
    /// Must be called while the process is still single-threaded:
    /// the credential scrub mutates the environment.
    pub fn prepare(&self) -> Result<CredentialStore, String> {
        let store = Mutex::new(self.swept()?);
        let _slow = boot::unless_soon(format!("waiting for {OS_VAULT_NAME}, which holds the keys"));
        for why in self.refresh(&store) {
            ral_core::errln!("warning: {why}");
        }
        Ok(store.into_inner_ignore_poison())
    }

    /// The environment's keys, which this takes out of it as [`Self::prepare`] does, and the
    /// sign-ins that can be read: no vault is asked.
    ///
    /// # Errors
    /// As [`Self::prepare`], once every variable is out that may hold a key.
    pub(crate) fn swept(&self) -> Result<CredentialStore, String> {
        let declared = self.declared();
        let mut store = CredentialStore::resolve_and_scrub(declared.as_deref().ok());
        store.renew(0, None, oauth::credentials().ok());
        declared.map(|_| store)
    }

    fn declared(&self) -> Result<Vec<Service>, String> {
        Ok(config::load_declared(&self.declarations, self.label)?.services)
    }

    /// Have `store` hold what the stores say from now on, unless this is called again meanwhile; it
    /// blocks on them. A store that does not say leaves its accounts as they were, and why is told.
    pub fn refresh(&self, store: &Mutex<CredentialStore>) -> Unread {
        let store = || store.lock_ignore_poison();
        let mut unread = Unread::new();
        let reading = store().begin();
        // Each at once, since the next may hang.
        let declared = match self.declared() {
            Ok(declared) => {
                store().renew(reading, Some(&declared), None);
                declared
            }
            Err(why) => {
                unread.insert(format!("the services stay as they were: {why}"));
                Vec::new()
            }
        };
        match oauth::credentials() {
            Ok(logins) => store().renew(reading, None, Some(logins)),
            Err(why) => drop(unread.insert(format!("no sign-in was read: {why}"))),
        }
        for service in key_services().chain(declared) {
            let key = match self.keychain.read(&service) {
                Ok(kept) => kept.and_then(|own| own.map_err(|why| unread.insert(why)).ok()),
                Err(why) => {
                    unread.insert(why);
                    continue;
                }
            };
            if !store().keep(reading, &service, key) {
                // The later reading says what there is to say.
                return Unread::new();
            }
        }
        unread
    }

    /// Save `key` for the account named `id` at `address`, which is the one that the person was
    /// shown. Where a key is optional, a blank one leaves the service without.
    ///
    /// # Errors
    /// Returns a plain sentence if no such account is known, if it takes no
    /// key, if the key is malformed, or if the vault would not keep it.
    pub fn set_key(
        &self,
        store: &Mutex<CredentialStore>,
        id: &str,
        address: &str,
        key: &str,
    ) -> Result<(), String> {
        let service = find(&store.lock_ignore_poison(), id)?.service;
        if !matches!(service.auth, Auth::Key(_)) {
            return Err(format!("{id} takes no key: is it the service you meant?"));
        }
        if key.trim().is_empty() && service.key_optional {
            return self.forget_key(store, id);
        }
        // A key-bearing account's label is its service's name.
        self.keychain.store(id, address, &checked_key(id, key)?)
    }

    /// Forget the key saved for the account named `id`, which `store` then uses no more. Total: an
    /// account with no saved key is not an error.
    ///
    /// # Errors
    /// Returns a plain sentence if the vault would not give the key up.
    pub fn forget_key(&self, store: &Mutex<CredentialStore>, id: &str) -> Result<(), String> {
        self.keychain.forget(id)?;
        store.lock_ignore_poison().suspend(id);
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
        store: &Mutex<CredentialStore>,
        name: &str,
        endpoint: &str,
        protocol: &str,
        key: &str,
    ) -> Result<(), String> {
        let service = declare_endpoint(name, endpoint, protocol, self.label)?;
        let name = service.name.as_str();
        let typed = Some(key)
            .filter(|k| !k.trim().is_empty())
            .map(|k| checked_key(name, k))
            .transpose()?;

        self.redeclare(store, |declared| {
            if declared.iter().any(|known| known.name.as_str() == name) {
                return Err(format!("There is already a service called {name}."));
            }
            declared.push(service.clone());
            declared.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(())
        })?;
        // Declared now, whatever the vault says.
        typed.map_or(Ok(()), |key| {
            self.keychain.store(name, &service.endpoint, &key)
        })
    }

    /// Withdraw the declared endpoint `name`. Its key is [`Self::forget_key`]'s, whose vault may
    /// hang or refuse.
    ///
    /// # Errors
    /// Returns a plain sentence if `name` is not declared, as no built-in service is, or if the
    /// file refused the write.
    pub fn undeclare(&self, store: &Mutex<CredentialStore>, name: &str) -> Result<(), String> {
        self.redeclare(store, |declared| {
            let before = declared.len();
            declared.retain(|known| known.name.as_str() != name);
            if declared.len() < before {
                return Ok(());
            }
            let label = self.label;
            Err(format!(
                "{name} is not declared in {label}, so it cannot be removed."
            ))
        })
    }

    /// Change the declarations as the file has them now: another process may
    /// have written it since this one read it. What is written is itself a reading for `store`.
    fn redeclare(
        &self,
        store: &Mutex<CredentialStore>,
        change: impl FnOnce(&mut Vec<Service>) -> Result<(), String>,
    ) -> Result<(), String> {
        let _lock = self.keychain.lock()?;
        let mut declared = config::load_declared(&self.declarations, self.label)?;
        change(&mut declared.services)?;
        let services = declared.services.clone();
        config::save_declared(&self.declarations, declared, self.label)?;
        let mut store = store.lock_ignore_poison();
        let reading = store.begin();
        store.renew(reading, Some(&services), None);
        drop(store);
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::provider::accounts::entries;
    use crate::provider::fixture::token;
    use crate::provider::identity::Login;

    const OLD: &str = "sk-of-the-old";

    /// A wallet over files of its own, in a process of its own.
    fn alone(body: impl FnOnce(&Wallet)) {
        let dir = tempfile::tempdir().unwrap();
        for base in ["XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"] {
            // SAFETY: the isolated test has one thread.
            unsafe { std::env::set_var(base, dir.path()) };
        }
        let app = App::new("exarch");
        body(&Wallet::of(app, config::CONFIG_FILE, config::LABEL).unwrap());
    }

    impl Wallet {
        fn add(&self, name: &str, at: &str, key: &str) -> Result<(), String> {
            let endpoint = format!("http://localhost/{at}/");
            self.add_endpoint(&Mutex::default(), name, &endpoint, "completions", key)
        }

        /// The key held for `local`, once the stores are read anew, and what they did not say.
        fn read(&self, store: &Mutex<CredentialStore>) -> (Option<String>, String) {
            let unread = Vec::from_iter(self.refresh(store)).join("\n");
            let local = find(&store.lock_ignore_poison(), "local").unwrap();
            (local.tails().1, unread)
        }

        /// `key` typed at the row that `store` has now.
        fn type_key(&self, store: &Mutex<CredentialStore>, key: &str) {
            let rows = entries(&store.lock_ignore_poison());
            let shown = rows.iter().find(|entry| entry.id == "local").unwrap();
            self.set_key(store, &shown.id, &shown.endpoint, key)
                .unwrap();
        }

        fn edit(&self, from: &str, to: &str) {
            let path = self.declarations.path();
            let text = std::fs::read_to_string(path).unwrap();
            std::fs::write(path, text.replace(from, to)).unwrap();
        }

        fn keys(&self) -> std::path::PathBuf {
            self.keychain.fallback_path().unwrap()
        }
    }

    #[test]
    fn a_saved_key_is_of_no_use_at_another_address() {
        ral_core::isolated!(a_saved_key_is_of_no_use_at_another_address, || alone(
            |wallet| {
                let store = Mutex::default();
                wallet.add("local", "old", OLD).unwrap();
                assert_eq!(wallet.read(&store), (Some("-old".into()), String::new()));
                let running = find(&store.lock_ignore_poison(), "local").unwrap();

                // Edited by hand.
                wallet.edit("/old/", "/new/");
                let (key, why) = wallet.read(&store);
                assert_eq!((key, running.tails()), (None, (None, None)));
                assert!(
                    why.contains("localhost/new/") && why.contains("again"),
                    "{why}"
                );
                assert!(!why.contains("sk-"), "{why}");

                wallet.type_key(&store, "sk-typed");
                assert_eq!(wallet.read(&store), (Some("yped".into()), String::new()));

                // By a window that has not read the edit; and what was saved before is no more.
                let stale = Mutex::default();
                wallet.edit("/new/", "/old/");
                wallet.read(&stale);
                wallet.edit("/old/", "/new/");
                wallet.type_key(&stale, "sk-stale");
                assert_eq!(wallet.read(&store).0, None);
            }
        ));
    }

    #[test]
    fn a_key_that_the_vault_would_not_forget_serves_no_later_service_of_its_name() {
        ral_core::isolated!(
            a_key_that_the_vault_would_not_forget_serves_no_later_service_of_its_name,
            || alone(|wallet| {
                let store = Mutex::default();
                wallet.add("local", "old", OLD).unwrap();
                wallet.read(&store);
                let running = find(&store.lock_ignore_poison(), "local").unwrap();
                let kept = std::fs::read(wallet.keys()).unwrap();
                std::fs::write(wallet.keys(), "{").unwrap();
                wallet.undeclare(&store, "local").unwrap();
                assert!(wallet.forget_key(&store, "local").is_err());
                assert!(running.credential().is_none());
                std::fs::write(wallet.keys(), &kept).unwrap();
                // Nor to one that uses it still, where the declarations cannot be read.
                let config = std::fs::read(wallet.declarations.path()).unwrap();
                std::fs::write(wallet.declarations.path(), "return [").unwrap();
                wallet.read(&store);
                assert!(running.credential().is_none());
                std::fs::write(wallet.declarations.path(), config).unwrap();
                wallet.add("local", "new", "").unwrap();
                assert_eq!(wallet.read(&store).0, None);
            })
        );
    }

    #[test]
    fn a_key_saved_without_its_address_counts_as_none_and_can_be_cleared() {
        ral_core::isolated!(
            a_key_saved_without_its_address_counts_as_none_and_can_be_cleared,
            || alone(|wallet| {
                let store = Mutex::default();
                wallet.add("local", "old", OLD).unwrap();
                std::fs::write(wallet.keys(), format!(r#"{{"local": "{OLD}"}}"#)).unwrap();
                let (key, why) = wallet.read(&store);
                assert_eq!(key, None);
                assert!(
                    why.contains("the key saved for local") && !why.contains(OLD),
                    "{why}"
                );
                wallet.forget_key(&store, "local").unwrap();
                assert_eq!(wallet.read(&store), (None, String::new()));
            })
        );
    }

    #[test]
    fn what_cannot_be_read_leaves_its_accounts_as_they_were() {
        ral_core::isolated!(what_cannot_be_read_leaves_its_accounts_as_they_were, || {
            alone(|wallet| {
                let config = wallet.declarations.path();
                let half = "return [providers: [";
                std::fs::create_dir_all(config.parent().unwrap()).unwrap();
                std::fs::write(config, half).unwrap();
                // The names of its services are not known, so every name may be one.
                let vars = ["OPENAI_API_KEY", "HOUSE_API_KEY"];
                for var in vars {
                    // SAFETY: as above.
                    unsafe { std::env::set_var(var, "sk-planted") };
                }
                assert!(wallet.swept().is_err());
                assert_eq!(vars.map(std::env::var_os), [None, None]);
                assert!(wallet.add("local", "old", "").is_err());
                assert_eq!(std::fs::read_to_string(config).unwrap(), half);

                std::fs::remove_file(config).unwrap();
                let store = Mutex::default();
                wallet.add("local", "old", OLD).unwrap();
                wallet.read(&store);
                std::fs::write(config, half).unwrap();
                let (key, why) = wallet.read(&store);
                assert_eq!(key.as_deref(), Some("-old"));
                assert!(why.starts_with("the services stay as they were: "), "{why}");
                wallet.type_key(&store, "sk-typed");
                assert_eq!(wallet.read(&store).0.as_deref(), Some("-old"));

                std::fs::remove_file(config).unwrap();
                wallet.add("local", "old", "").unwrap();
                std::fs::write(wallet.keys(), "{").unwrap();
                let (key, why) = wallet.read(&store);
                assert_eq!(key.as_deref(), Some("-old"));
                assert_eq!(why.lines().count(), 1, "one vault, one complaint: {why}");
            });
        });
    }

    #[test]
    fn a_change_is_made_to_the_declarations_as_they_stand() {
        ral_core::isolated!(
            a_change_is_made_to_the_declarations_as_they_stand,
            || alone(|wallet| {
                let store = Mutex::default();
                wallet.add("second", "old", "").unwrap();
                wallet.add("first", "old", "").unwrap();
                let refusal = wallet.add("first", "new", "").unwrap_err();
                assert!(
                    refusal.contains("already a service called first"),
                    "{refusal}"
                );
                let names = || -> Vec<String> {
                    let services = wallet.declared().unwrap().into_iter();
                    services
                        .map(|service| service.name.as_str().into())
                        .collect()
                };
                assert_eq!(names(), ["first", "second"]);
                let refusal = wallet.undeclare(&store, "anthropic").unwrap_err();
                assert!(refusal.contains("cannot be removed"), "{refusal}");
                wallet.undeclare(&store, "first").unwrap();
                assert_eq!(names(), ["second"]);

                let _held = wallet.keychain.lock().unwrap();
                let refusal = wallet.add("third", "old", "").unwrap_err();
                assert!(refusal.contains("another program"), "{refusal}");
            })
        );
    }

    #[test]
    fn a_launch_has_the_keys_and_beside_them_the_sign_ins() {
        ral_core::isolated!(
            a_launch_has_the_keys_and_beside_them_the_sign_ins,
            || alone(|wallet| {
                // SAFETY: as above.
                unsafe { std::env::set_var("OPENAI_API_KEY", "sk-planted") };
                wallet.add("local", "old", OLD).unwrap();
                let tokens = [Login::Chatgpt, Login::Grok].map(|login| token(login, "same", None));
                for token in &tokens {
                    assert!(!oauth::save_one(token).unwrap());
                }
                let store = wallet.prepare().unwrap();
                assert!(std::env::var_os("OPENAI_API_KEY").is_none());
                let held = |id: &str| find(&store, id).unwrap();
                assert_eq!(held("openai").tails(), (Some("nted".into()), None));
                assert_eq!(held("local").tails(), (None, Some("-old".into())));
                for token in tokens {
                    let id = oauth::to_account(&token).id;
                    let credential = held(id.as_str()).credential().unwrap();
                    assert_eq!(credential.sign_in().unwrap().snapshot(), token);
                }
            })
        );
    }
}
