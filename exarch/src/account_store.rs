//! One product's persisted account holdings: keys and MCP tokens in its vault,
//! declared endpoints and MCP servers in its declarations file. It sits above
//! both [`crate::config`] and [`crate::provider`].
//!
//! A change checks everything before it writes anything, and writes its store: it is in force once
//! the stores are read again, as [`AccountStore::change`] does after it. The vault is touched with the
//! [`CredentialStore`] unlocked: a keychain may stop to ask the user.

use crate::app::App;
use crate::bus::IdleLimit;
use crate::config::Declared;
use crate::mcp::Address;
use crate::provider::accounts::{checked_key, declare_endpoint, find};
use crate::provider::credential::{CredentialStore, Secret};
use crate::provider::identity::{Auth, Service, key_services};
use crate::provider::keychain::{Keychain, OS_VAULT_NAME};
use crate::provider::oauth;
use crate::{boot, config};
use ral_core::own::{OwnError, UserFile};
use ral_core::path::XdgKind;
use ral_core::sync::LockExt;
use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::Duration;

/// Why any of the stores did not say what it holds.
pub type StoreErrors = BTreeSet<String>;

/// A product's account storage: keys in the vault and endpoints in the declarations file.
#[derive(Clone)]
pub struct AccountStore {
    pub(crate) keychain: Keychain,
    declarations: UserFile,
    /// How the declarations file names itself when it has a complaint.
    label: &'static str,
}

/// The stores while [`AccountStore::change`] has them written.
pub struct Writing<'a> {
    account_store: &'a AccountStore,
    store: &'a Mutex<CredentialStore>,
}

impl AccountStore {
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

    /// [`Self::swept`], and then read.
    ///
    /// # Errors
    /// Returns a sentence if declarations cannot be read or decoded.
    ///
    /// # Panics
    /// Must be called while the process is still single-threaded:
    /// the credential scrub mutates the environment.
    pub fn prepare(&self) -> Result<CredentialStore, String> {
        Ok(self.read(self.swept()?))
    }

    /// `swept` with what the stores say. What one does not, and that one keeps this waiting, is told
    /// on stderr.
    pub(crate) fn read(&self, swept: CredentialStore) -> CredentialStore {
        let store = Mutex::new(swept);
        let _slow = boot::unless_soon(format!("waiting for {OS_VAULT_NAME}, which holds the keys"));
        for why in self.refresh(&store) {
            ral_core::errln!("warning: {why}");
        }
        store.into_inner_ignore_poison()
    }

    /// The environment's keys, which this takes out of it, and the sign-ins that can be read: no
    /// vault is asked.
    ///
    /// # Errors
    /// As [`Self::prepare`], once every variable is out that may hold a key.
    pub(crate) fn swept(&self) -> Result<CredentialStore, String> {
        let declared = self.declared();
        let mut store = CredentialStore::resolve_and_scrub(declared.as_deref().ok());
        store.renew(0, None, oauth::credentials().ok());
        declared.map(|_| store)
    }

    /// The settings `agent-idle` and `exarchate-idle`, where the declarations file has them.
    pub(crate) fn idles(&self) -> Result<(Option<IdleLimit>, Option<IdleLimit>), String> {
        let declared = config::load_declared(&self.declarations, self.label)?;
        Ok((declared.agent_idle, declared.exarchate_idle))
    }

    /// How long an exarchate that begins from now on lives with no window and nothing to do: `idle`,
    /// if given, and else what the file says, or `unset`.
    ///
    /// # Errors
    /// `idle` is no time, or the file cannot be read or written.
    pub fn keep_open(&self, unset: Duration, idle: Option<&str>) -> Result<String, String> {
        if let Some(idle) = idle {
            let idle = idle.parse()?;
            self.redeclare(|declared| {
                declared.exarchate_idle = Some(idle);
                Ok(())
            })?;
        }
        let (_, set) = self.idles()?;
        Ok(set.unwrap_or(IdleLimit::After(unset)).to_string())
    }

    /// Change the declarations as the file has them now: another process may have written it since
    /// this one read it. The file is written whole, so where nothing changes it is left alone.
    fn redeclare(
        &self,
        change: impl FnOnce(&mut Declared) -> Result<(), String>,
    ) -> Result<(), String> {
        let _lock = self.keychain.lock()?;
        let before = config::load_declared(&self.declarations, self.label)?;
        let mut declared = before.clone();
        change(&mut declared)?;
        if declared == before {
            return Ok(());
        }
        config::save_declared(&self.declarations, declared, self.label)
    }

    /// The MCP servers that a token was saved for.
    pub(crate) fn mcp_servers(&self) -> Result<BTreeSet<Address>, String> {
        Ok(config::load_declared(&self.declarations, self.label)?.mcp)
    }

    /// The token saved for `address`, which may stop to ask the person.
    pub(crate) fn mcp_token(&self, address: &Address) -> Result<Option<Secret>, String> {
        let address = address.to_string();
        self.keychain.read(&address, &address)?.transpose()
    }

    /// Declare the server at `address` and keep the token that `ask` gives for it.
    pub(crate) fn save_mcp_token(
        &self,
        address: &Address,
        ask: impl FnOnce() -> Result<String, String>,
    ) -> Result<(), String> {
        if address.is_here() {
            return Err(
                "a token is kept for an https address alone: at an http address on this \
                 computer any program may answer, an agent's own too"
                    .into(),
            );
        }
        let id = address.to_string();
        let token = checked_key(&id, &ask()?)?;
        // `redacted` strikes nothing shorter.
        if token.expose().len() < 8 {
            return Err(format!(
                "the token for {id} is shorter than 8 bytes: was the whole of it entered?"
            ));
        }
        // First, so that no token is kept where the file cannot name its server.
        self.redeclare(|declared| {
            declared.mcp.insert(address.clone());
            Ok(())
        })?;
        self.keychain.store(&id, &id, &token)
    }

    /// Forget the token for `address`; where the vault refuses, the server stays listed.
    pub(crate) fn forget_mcp_token(&self, address: &Address) -> Result<(), String> {
        self.keychain.forget(&address.to_string())?;
        self.redeclare(|declared| {
            declared.mcp.remove(address);
            Ok(())
        })
    }

    fn declared(&self) -> Result<Vec<Service>, String> {
        Ok(config::load_declared(&self.declarations, self.label)?.services)
    }

    /// Have `store` hold what the stores say from now on, unless this is called again meanwhile; it
    /// blocks on them. A store that does not say leaves its accounts as they were, and why is told.
    pub fn refresh(&self, store: &Mutex<CredentialStore>) -> StoreErrors {
        let store = || store.lock_ignore_poison();
        let mut unread = StoreErrors::new();
        let reading = store().begin();
        // Each at once, since the next may hang.
        let declared = match self.declared() {
            Ok(declared) => {
                // One declared since the launch may have its key in the environment still.
                for service in &declared {
                    if let Auth::Key(var) = &service.auth {
                        ral_core::host::withhold(var);
                    }
                }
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
            let key = match self.keychain.read(service.name.as_str(), &service.endpoint) {
                Ok(kept) => kept.and_then(|own| own.map_err(|why| unread.insert(why)).ok()),
                Err(why) => {
                    unread.insert(why);
                    continue;
                }
            };
            if !store().keep(reading, &service, key) {
                // The later reading says what there is to say.
                return StoreErrors::new();
            }
        }
        unread
    }

    /// Make `change`, and then have `store` hold what the stores say, as [`Self::refresh`] does.
    pub fn change<T>(
        &self,
        store: &Mutex<CredentialStore>,
        change: impl FnOnce(&Writing<'_>) -> T,
    ) -> (T, StoreErrors) {
        let account_store = self;
        let made = change(&Writing {
            account_store,
            store,
        });
        (made, self.refresh(store))
    }
}

impl Writing<'_> {
    /// Save `key` for the account named `id` at `address`, which is the one that the person was
    /// shown. Where a key is optional, a blank one leaves the service without.
    ///
    /// # Errors
    /// Returns a plain sentence if no such account is known, if it takes no
    /// key, if the key is malformed, or if the vault would not keep it.
    pub fn set_key(&self, id: &str, address: &str, key: &str) -> Result<(), String> {
        let service = find(&self.store.lock_ignore_poison(), id)?.service;
        if !matches!(service.auth, Auth::Key(_)) {
            return Err(format!("{id} takes no key: is it the service you meant?"));
        }
        if key.trim().is_empty() && service.key_optional {
            return self.forget_key(id);
        }
        // A key-bearing account's label is its service's name.
        (self.account_store.keychain).store(id, address, &checked_key(id, key)?)
    }

    /// Forget the key saved for the account named `id`, which is then used no more. Total: an
    /// account with no saved key is not an error.
    ///
    /// # Errors
    /// Returns a plain sentence if the vault would not give the key up.
    pub fn forget_key(&self, id: &str) -> Result<(), String> {
        self.account_store.keychain.forget(id)?;
        self.store.lock_ignore_poison().suspend(id);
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
        name: &str,
        endpoint: &str,
        protocol: &str,
        key: &str,
    ) -> Result<(), String> {
        let service = declare_endpoint(name, endpoint, protocol, self.account_store.label)?;
        let name = service.name.as_str();
        let typed = Some(key)
            .filter(|k| !k.trim().is_empty())
            .map(|k| checked_key(name, k))
            .transpose()?;

        self.account_store.redeclare(|declared| {
            let declared = &mut declared.services;
            if declared.iter().any(|known| known.name.as_str() == name) {
                return Err(format!("There is already a service called {name}."));
            }
            declared.push(service.clone());
            declared.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(())
        })?;
        // Declared now, whatever the vault says.
        typed.map_or(Ok(()), |key| {
            (self.account_store.keychain).store(name, &service.endpoint, &key)
        })
    }

    /// Withdraw the declared endpoint `name`, which is then used no more. Its key is
    /// [`Self::forget_key`]'s, whose vault may hang or refuse.
    ///
    /// # Errors
    /// Returns a plain sentence if `name` is not declared, as no built-in service is, or if the
    /// file refused the write.
    pub fn undeclare(&self, name: &str) -> Result<(), String> {
        self.account_store.redeclare(|declared| {
            let declared = &mut declared.services;
            let before = declared.len();
            declared.retain(|known| known.name.as_str() != name);
            if declared.len() < before {
                return Ok(());
            }
            let label = self.account_store.label;
            Err(format!(
                "{name} is not declared in {label}, so it cannot be removed."
            ))
        })?;
        self.store.lock_ignore_poison().suspend(name);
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

    /// An isolated account store in a separate process.
    fn alone(body: impl FnOnce(&AccountStore)) {
        let dir = tempfile::tempdir().unwrap();
        for base in ["XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"] {
            // SAFETY: the isolated test has one thread.
            unsafe { std::env::set_var(base, dir.path()) };
        }
        let app = App::new("exarch");
        body(&AccountStore::of(app, config::CONFIG_FILE, config::LABEL).unwrap());
    }

    impl AccountStore {
        fn add(&self, name: &str, at: &str, key: &str) -> Result<(), String> {
            let endpoint = format!("http://localhost/{at}/");
            let add =
                |stores: &Writing<'_>| stores.add_endpoint(name, &endpoint, "completions", key);
            self.change(&Mutex::default(), add).0
        }

        fn undeclare(&self, store: &Mutex<CredentialStore>, name: &str) -> Result<(), String> {
            self.change(store, |stores| stores.undeclare(name)).0
        }

        fn forget_key(&self, store: &Mutex<CredentialStore>, id: &str) -> Result<(), String> {
            self.change(store, |stores| stores.forget_key(id)).0
        }

        /// The key held for `local`, once the stores are read anew, and what they did not say.
        fn reread(&self, store: &Mutex<CredentialStore>) -> (Option<String>, String) {
            let unread = Vec::from_iter(self.refresh(store)).join("\n");
            let local = find(&store.lock_ignore_poison(), "local").unwrap();
            (local.tails().1, unread)
        }

        /// `key` typed at the row that `store` has now.
        fn type_key(&self, store: &Mutex<CredentialStore>, key: &str) {
            let rows = entries(&store.lock_ignore_poison());
            let shown = rows.iter().find(|entry| entry.id == "local").unwrap();
            let set = |stores: &Writing<'_>| stores.set_key(&shown.id, &shown.endpoint, key);
            self.change(store, set).0.unwrap();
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
            |account_store| {
                let store = Mutex::default();
                account_store.add("local", "old", OLD).unwrap();
                assert_eq!(
                    account_store.reread(&store),
                    (Some("-old".into()), String::new())
                );
                let running = find(&store.lock_ignore_poison(), "local").unwrap();

                // Edited by hand.
                account_store.edit("/old/", "/new/");
                let (key, why) = account_store.reread(&store);
                assert_eq!((key, running.tails()), (None, (None, None)));
                assert!(
                    why.contains("localhost/new/") && why.contains("again"),
                    "{why}"
                );
                assert!(!why.contains("sk-"), "{why}");

                account_store.type_key(&store, "sk-typed");
                assert_eq!(
                    account_store.reread(&store),
                    (Some("yped".into()), String::new())
                );

                // By a window that has not read the edit; and what was saved before is no more.
                let stale = Mutex::default();
                account_store.edit("/new/", "/old/");
                account_store.reread(&stale);
                account_store.edit("/old/", "/new/");
                account_store.type_key(&stale, "sk-stale");
                assert_eq!(account_store.reread(&store).0, None);
            }
        ));
    }

    #[test]
    fn a_key_that_the_vault_would_not_forget_serves_no_later_service_of_its_name() {
        ral_core::isolated!(
            a_key_that_the_vault_would_not_forget_serves_no_later_service_of_its_name,
            || alone(|account_store| {
                let store = Mutex::default();
                account_store.add("local", "old", OLD).unwrap();
                account_store.reread(&store);
                let running = find(&store.lock_ignore_poison(), "local").unwrap();
                let kept = std::fs::read(account_store.keys()).unwrap();
                std::fs::write(account_store.keys(), "{").unwrap();
                account_store.undeclare(&store, "local").unwrap();
                assert!(account_store.forget_key(&store, "local").is_err());
                assert!(running.credential().is_none());
                std::fs::write(account_store.keys(), &kept).unwrap();
                // Nor to one that uses it still, where the declarations cannot be read.
                let config = std::fs::read(account_store.declarations.path()).unwrap();
                std::fs::write(account_store.declarations.path(), "return [").unwrap();
                account_store.refresh(&store);
                assert!(running.credential().is_none());
                std::fs::write(account_store.declarations.path(), config).unwrap();
                account_store.add("local", "new", "").unwrap();
                assert_eq!(account_store.reread(&store).0, None);
            })
        );
    }

    #[test]
    fn a_key_saved_without_its_address_counts_as_none_and_can_be_cleared() {
        ral_core::isolated!(
            a_key_saved_without_its_address_counts_as_none_and_can_be_cleared,
            || alone(|account_store| {
                let store = Mutex::default();
                account_store.add("local", "old", OLD).unwrap();
                std::fs::write(account_store.keys(), format!(r#"{{"local": "{OLD}"}}"#)).unwrap();
                let (key, why) = account_store.reread(&store);
                assert_eq!(key, None);
                assert!(
                    why.contains("the key saved for local") && !why.contains(OLD),
                    "{why}"
                );
                account_store.forget_key(&store, "local").unwrap();
                assert_eq!(account_store.reread(&store), (None, String::new()));
            })
        );
    }

    #[test]
    fn a_token_is_read_for_its_own_address_until_it_is_forgotten() {
        ral_core::isolated!(
            a_token_is_read_for_its_own_address_until_it_is_forgotten,
            || alone(|account_store| {
                let at = |address: &str| address.parse::<Address>().unwrap();
                let own = at("https://mcp.example.com/mcp");
                for (address, token) in [
                    (&own, "1234567"),
                    (&at("http://127.0.0.1:1/mcp"), "a-long-token"),
                ] {
                    let refusal = account_store
                        .save_mcp_token(address, || Ok(token.into()))
                        .unwrap_err();
                    assert!(!refusal.contains(token), "{refusal}");
                }
                assert_eq!(account_store.mcp_servers(), Ok([].into()));
                account_store
                    .save_mcp_token(&own, || Ok(" the-token\n".into()))
                    .unwrap();
                assert_eq!(account_store.mcp_token(&own), Ok(Some("the-token".into())));
                assert_eq!(account_store.mcp_servers(), Ok([own.clone()].into()));
                for other in [
                    "https://mcp.example.com/other",
                    "https://mcp.example.com:8443/mcp",
                ] {
                    assert_eq!(account_store.mcp_token(&at(other)), Ok(None), "{other}");
                }
                let kept = std::fs::read_to_string(account_store.keys()).unwrap();
                // The entry's address line, edited by hand.
                let edited = kept.replace(r"/mcp\n", r"/other\n");
                assert_ne!(edited, kept);
                std::fs::write(account_store.keys(), edited).unwrap();
                let refusal = account_store.mcp_token(&own).unwrap_err();
                assert!(!refusal.contains("the-token"), "{refusal}");
                // Of one that is not listed, the user's own program stays.
                let program = "let at = '/w'\nreturn [places: [here: [run: [sh], cwd: $at]]]";
                let file = account_store.declarations.path();
                let written = std::fs::read(file).unwrap();
                std::fs::write(file, program).unwrap();
                account_store
                    .forget_mcp_token(&at("https://b.example/"))
                    .unwrap();
                assert_eq!(std::fs::read_to_string(file).unwrap(), program);
                std::fs::write(file, written).unwrap();
                // A vault that refuses leaves it listed.
                std::fs::write(account_store.keys(), "{").unwrap();
                assert!(account_store.forget_mcp_token(&own).is_err());
                assert_eq!(account_store.mcp_servers(), Ok([own.clone()].into()));
                std::fs::write(account_store.keys(), kept).unwrap();
                account_store.forget_mcp_token(&own).unwrap();
                assert_eq!(account_store.mcp_servers(), Ok([].into()));
                assert_eq!(account_store.mcp_token(&own), Ok(None));
            })
        );
    }

    #[test]
    fn what_cannot_be_read_leaves_its_accounts_as_they_were() {
        ral_core::isolated!(what_cannot_be_read_leaves_its_accounts_as_they_were, || {
            alone(|account_store| {
                let config = account_store.declarations.path();
                let half = "return [providers: [";
                std::fs::create_dir_all(config.parent().unwrap()).unwrap();
                std::fs::write(config, half).unwrap();
                // The names of its services are not known, so every name may be one.
                let vars = ["OPENAI_API_KEY", "HOUSE_API_KEY"];
                for var in vars {
                    // SAFETY: as above.
                    unsafe { std::env::set_var(var, "sk-planted") };
                }
                assert!(account_store.swept().is_err());
                assert_eq!(vars.map(std::env::var_os), [None, None]);
                assert!(account_store.add("local", "old", "").is_err());
                assert_eq!(std::fs::read_to_string(config).unwrap(), half);

                std::fs::remove_file(config).unwrap();
                let store = Mutex::default();
                account_store.add("local", "old", OLD).unwrap();
                account_store.reread(&store);
                std::fs::write(config, half).unwrap();
                let (key, why) = account_store.reread(&store);
                assert_eq!(key.as_deref(), Some("-old"));
                assert!(why.starts_with("the services stay as they were: "), "{why}");
                account_store.type_key(&store, "sk-typed");
                assert_eq!(account_store.reread(&store).0.as_deref(), Some("-old"));

                std::fs::remove_file(config).unwrap();
                account_store.add("local", "old", "").unwrap();
                std::fs::write(account_store.keys(), "{").unwrap();
                let (key, why) = account_store.reread(&store);
                assert_eq!(key.as_deref(), Some("-old"));
                assert_eq!(why.lines().count(), 1, "one vault, one complaint: {why}");
            });
        });
    }

    #[test]
    fn a_change_is_made_to_the_declarations_as_they_stand() {
        ral_core::isolated!(
            a_change_is_made_to_the_declarations_as_they_stand,
            || alone(|account_store| {
                let store = Mutex::default();
                account_store.add("second", "old", "").unwrap();
                account_store.add("first", "old", "").unwrap();
                let refusal = account_store.add("first", "new", "").unwrap_err();
                assert!(
                    refusal.contains("already a service called first"),
                    "{refusal}"
                );
                let names = || -> Vec<String> {
                    let services = account_store.declared().unwrap().into_iter();
                    services
                        .map(|service| service.name.as_str().into())
                        .collect()
                };
                assert_eq!(names(), ["first", "second"]);
                let refusal = account_store.undeclare(&store, "anthropic").unwrap_err();
                assert!(refusal.contains("cannot be removed"), "{refusal}");
                account_store.undeclare(&store, "first").unwrap();
                assert_eq!(names(), ["second"]);

                let _held = account_store.keychain.lock().unwrap();
                let refusal = account_store.add("third", "old", "").unwrap_err();
                assert!(refusal.contains("another program"), "{refusal}");
            })
        );
    }

    #[test]
    fn the_variable_of_a_service_declared_after_the_launch_is_hidden_from_shells() {
        ral_core::isolated!(
            the_variable_of_a_service_declared_after_the_launch_is_hidden_from_shells,
            || alone(|account_store| {
                // SAFETY: as above.
                unsafe { std::env::set_var("LOCAL_API_KEY", "sk-planted") };
                let seen = || {
                    let shell = ral_core::environ::EnvVars::new();
                    shell.visible().any(|(name, _)| name == "LOCAL_API_KEY")
                };
                drop(account_store.swept().unwrap());
                assert!(seen(), "it is no key yet");
                account_store.add("local", "old", "").unwrap();
                assert!(!seen());
            })
        );
    }

    #[test]
    fn how_long_exarchates_stay_open_is_written_beside_the_services() {
        ral_core::isolated!(
            how_long_exarchates_stay_open_is_written_beside_the_services,
            || alone(|account_store| {
                let keep = |idle| {
                    account_store.keep_open(crate::product::EXARCH_PRODUCT.exarchate_idle, idle)
                };
                account_store.add("local", "old", "").unwrap();
                assert_eq!(keep(None).unwrap(), "7d");
                assert!(keep(Some("soon")).is_err());
                assert_eq!(keep(Some("5m")).unwrap(), "5m");
                assert_eq!(keep(None).unwrap(), "5m");
                // As a launch reads it.
                assert_eq!(account_store.idles().unwrap().1, "5m".parse().ok());
                assert_eq!(account_store.declared().unwrap().len(), 1);
            })
        );
    }

    #[test]
    fn a_launch_has_the_keys_and_beside_them_the_sign_ins() {
        ral_core::isolated!(
            a_launch_has_the_keys_and_beside_them_the_sign_ins,
            || alone(|account_store| {
                // SAFETY: as above.
                unsafe { std::env::set_var("OPENAI_API_KEY", "sk-planted") };
                account_store.add("local", "old", OLD).unwrap();
                let tokens = [Login::Chatgpt, Login::Grok].map(|login| token(login, "same", None));
                for token in &tokens {
                    assert!(!oauth::save_one(token).unwrap());
                }
                let store = account_store.prepare().unwrap();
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
