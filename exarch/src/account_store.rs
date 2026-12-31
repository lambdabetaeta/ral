//! One product's persisted account holdings.
//!
//! Keys and MCP tokens lie in its vault, and in its state the endpoints typed into `/providers` and
//! the servers that have a token. The config files are only read. It sits above both
//! [`crate::config`] and [`crate::provider`].
//!
//! A change checks everything before it writes anything, and writes its store: it is in force once
//! the stores are read again, as [`AccountStore::change`] does after it. The vault is touched with the
//! [`CredentialStore`] unlocked: a keychain may stop to ask the user.

use crate::app::App;
use crate::config::{Endpoint, Settings, Stated};
use crate::exarchate::IdleLimit;
use crate::mcp::Address;
use crate::place::Place;
use crate::provider::accounts::{checked_key, declare_endpoint, find};
use crate::provider::credential::{CredentialStore, Secret};
use crate::provider::identity::{Auth, Service, built_in, key_services};
use crate::provider::keychain::{Keychain, OS_VAULT_NAME};
use crate::provider::oauth;
use crate::{boot, config};
use ral_core::data::datum::Datum;
use ral_core::data::json::{from_datum_slice, to_datum_vec};
use ral_core::own::OwnDir;
use ral_core::path::{Visibility, XdgKind, shown};
use ral_core::sync::LockExt;
use std::collections::BTreeSet;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Why any of the stores did not say what it holds.
pub type StoreErrors = BTreeSet<String>;

/// What exarch itself keeps beside the config files, and changes under the accounts' lock.
#[derive(Clone, Default, PartialEq, Datum)]
struct Kept {
    settings: Settings,
    /// The MCP servers that a token was saved for, since a vault cannot be listed.
    mcp: BTreeSet<Address>,
}

const KEPT: &str = "kept.json";

/// A product's account storage: keys in the vault, and what it declares.
#[derive(Clone)]
pub struct AccountStore {
    app: App,
    pub(crate) keychain: Keychain,
    /// The config files as they were read when this process, or launch, began, or as
    /// [`Self::restate`] has them since: in an exarchate at a yes, in a window at `/providers`.
    stated: Arc<Mutex<Result<Vec<Stated>, String>>>,
}

/// The stores while [`AccountStore::change`] has them written.
pub struct Writing<'a> {
    account_store: &'a AccountStore,
    store: &'a Mutex<CredentialStore>,
}

/// The vault's name for the key of `service` at `address`: a declared one's holds the address, since
/// two projects may give one name two of them.
fn vault_id(service: &Service, address: &str) -> String {
    let name = &service.name;
    if built_in(name).is_some() {
        name.as_str().into()
    } else {
        format!("{name} {address}")
    }
}

impl AccountStore {
    /// One app's vault, and what `stated` and the app's state declare.
    #[must_use]
    pub fn of(app: App, stated: Result<Vec<Stated>, String>) -> Self {
        Self {
            app,
            keychain: Keychain::for_app(app),
            stated: Arc::new(Mutex::new(stated)),
        }
    }

    /// The config files that it was made over.
    ///
    /// # Errors
    /// One could not be read.
    pub(crate) fn stated(&self) -> Result<Vec<Stated>, String> {
        self.stated.lock_ignore_poison().clone()
    }

    /// Have this store, and each copy of it, be over `stated`.
    pub(crate) fn restate(&self, stated: Result<Vec<Stated>, String>) {
        *self.stated.lock_ignore_poison() = stated;
    }

    /// The place `name`, as [`Settings::place`].
    ///
    /// # Errors
    /// As that, and [`Self::settings`].
    pub(crate) fn place(&self, name: &str) -> Result<Place, String> {
        self.settings()?.place(name, &self.stated()?)
    }

    fn kept(&self) -> Result<Kept, String> {
        let state = OwnDir::xdg_existing(self.app.name(), XdgKind::State);
        let Some(state) = state.map_err(|e| e.to_string())? else {
            return Ok(Kept::default());
        };
        match state.read(KEPT) {
            Ok(bytes) => from_datum_slice(&bytes)
                .map_err(|e| format!("{} cannot be read: {e}", shown(state.path().join(KEPT)))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Kept::default()),
            Err(e) => Err(e.to_string()),
        }
    }

    /// What the config files and exarch's own state say together.
    ///
    /// # Errors
    /// One cannot be read, or two contradict each other.
    pub(crate) fn settings(&self) -> Result<Settings, String> {
        let stated = self.stated()?;
        let kept = self.kept()?;
        let state = self.app.xdg_dir(XdgKind::State).unwrap_or_default();
        let files = stated
            .iter()
            .map(|file| (shown(&file.path), &file.says.settings));
        let kept = (shown(state.join(KEPT)), &kept.settings);
        config::joined(&files.chain([kept]).collect::<Vec<_>>())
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

    /// How long an exarchate that begins from now on lives with no window and nothing to do: `idle`,
    /// if given, is kept, and the answer is the smallest that anything says, or `unset`.
    ///
    /// # Errors
    /// `idle` is no time, or what is declared cannot be read or written.
    pub fn keep_open(&self, unset: Duration, idle: Option<&str>) -> Result<String, String> {
        if let Some(idle) = idle {
            let idle = idle.parse()?;
            self.rekeep(|kept| {
                kept.settings.exarchate_idle = Some(idle);
                Ok(())
            })?;
        }
        let set = self.settings()?.exarchate_idle;
        Ok(set.unwrap_or(IdleLimit::After(unset)).to_string())
    }

    /// Change what is kept as it is now: another process may have written it since this one read
    /// it.
    fn rekeep(&self, change: impl FnOnce(&mut Kept) -> Result<(), String>) -> Result<(), String> {
        let _lock = self.keychain.lock()?;
        let before = self.kept()?;
        let mut kept = before.clone();
        change(&mut kept)?;
        if kept == before {
            return Ok(());
        }
        let state = (self.app.own(XdgKind::State)).map_err(|e| e.to_string())?;
        state
            .replace(KEPT, &to_datum_vec(kept), Visibility::Private)
            .map_err(|e| e.to_string())
    }

    /// The MCP servers that a token was saved for.
    pub(crate) fn mcp_servers(&self) -> Result<BTreeSet<Address>, String> {
        Ok(self.kept()?.mcp)
    }

    /// The token saved for `address`, which may stop to ask the person.
    pub(crate) fn mcp_token(&self, address: &Address) -> Result<Option<Secret>, String> {
        let address = address.to_string();
        self.keychain.read(&address, &address)?.transpose()
    }

    /// Keep the token that `ask` gives for the server at `address`, and declare it.
    pub(crate) fn save_mcp_token(
        &self,
        address: &Address,
        ask: impl FnOnce() -> Result<String, String>,
    ) -> Result<(), String> {
        let id = address.to_string();
        let token = checked_key(&id, &ask()?)?;
        // `redacted` strikes nothing shorter.
        if token.expose().len() < 8 {
            return Err(format!(
                "the token for {id} is shorter than 8 bytes: was the whole of it entered?"
            ));
        }
        // First, so that no server is listed for a token that the vault refused.
        self.keychain.store(&id, &id, &token)?;
        let listed = self.rekeep(|kept| {
            kept.mcp.insert(address.clone());
            Ok(())
        });
        listed.map_err(|why| {
            format!(
                "the token for {id} is saved, but its server is not listed: {why}. `exarch login {id}` \
                 again lists it, `exarch logout {id}` forgets the token"
            )
        })
    }

    /// Forget the token for `address`; where the vault refuses, the server stays listed.
    pub(crate) fn forget_mcp_token(&self, address: &Address) -> Result<(), String> {
        self.keychain.forget(&address.to_string())?;
        self.rekeep(|kept| {
            kept.mcp.remove(address);
            Ok(())
        })
    }

    fn declared(&self) -> Result<Vec<Service>, String> {
        (self.settings()?.providers.iter())
            .map(|(name, endpoint)| endpoint.service(name))
            .collect()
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
            let id = vault_id(&service, &service.endpoint);
            let key = match self.keychain.read(&id, &service.endpoint) {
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
        let vault_id = vault_id(&service, address);
        (self.account_store.keychain).store(&vault_id, address, &checked_key(id, key)?)
    }

    /// Forget the key saved for the account named `id`, which is then used no more. Total: an
    /// account with no saved key is not an error.
    ///
    /// # Errors
    /// Returns a plain sentence if the vault would not give the key up.
    pub fn forget_key(&self, id: &str) -> Result<(), String> {
        // One that no store knows has no address to file it under.
        let account = find(&self.store.lock_ignore_poison(), id);
        let entry = account.map_or_else(
            |_| id.into(),
            |account| vault_id(&account.service, &account.service.endpoint),
        );
        self.account_store.keychain.forget(&entry)?;
        self.store.lock_ignore_poison().suspend(id);
        Ok(())
    }

    /// Declare another service: a name, an address, the protocol it speaks,
    /// and `key` as typed, blank for none.
    ///
    /// # Errors
    /// Returns a plain sentence if the name is taken, the address is not one,
    /// the protocol is not one of [`crate::provider::identity::protocols`], the key is
    /// malformed, or the state or vault refused the write.
    pub fn add_endpoint(
        &self,
        name: &str,
        endpoint: &str,
        protocol: &str,
        key: &str,
    ) -> Result<(), String> {
        let service = declare_endpoint(name, endpoint, protocol, "/providers")?;
        let name = service.name.as_str();
        let typed = Some(key)
            .filter(|k| !k.trim().is_empty())
            .map(|k| checked_key(name, k))
            .transpose()?;

        self.account_store.rekeep(|kept| {
            // In a config file too, which may say something else of it.
            let said = self.account_store.settings()?;
            if said.providers.contains_key(name) {
                return Err(format!("There is already a service called {name}."));
            }
            let declared = Endpoint {
                endpoint: service.endpoint.clone(),
                protocol: protocol.into(),
            };
            let more = Settings {
                providers: [(name.to_owned(), declared)].into(),
                ..Settings::default()
            };
            said.join(more.clone())?;
            kept.settings.providers.extend(more.providers);
            Ok(())
        })?;
        // Declared now, whatever the vault says.
        typed.map_or(Ok(()), |key| {
            let entry = vault_id(&service, &service.endpoint);
            (self.account_store.keychain).store(&entry, &service.endpoint, &key)
        })
    }

    /// Withdraw the endpoint `name` that was added here, which is then used no more. Its key is
    /// [`Self::forget_key`]'s, whose vault may hang or refuse.
    ///
    /// # Errors
    /// Returns a plain sentence if `name` was not added here, as no built-in service is, or if
    /// the state refused the write.
    pub fn undeclare(&self, name: &str) -> Result<(), String> {
        self.account_store.rekeep(|kept| {
            if kept.settings.providers.remove(name).is_some() {
                return Ok(());
            }
            let stated = self.account_store.stated()?;
            let file = (stated.iter()).find(|file| file.says.settings.providers.contains_key(name));
            Err(file.map_or_else(
                || format!("{name} is not declared, so it cannot be removed."),
                |file| {
                    format!(
                        "{name} is declared in {}: take it out there, and it is gone from the \
                         next start on.",
                        shown(&file.path)
                    )
                },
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

    fn kept_at(account_store: &AccountStore) -> std::path::PathBuf {
        account_store
            .app
            .xdg_dir(XdgKind::State)
            .unwrap()
            .join(KEPT)
    }

    fn write_config(source: &str) {
        let dir = ral_core::path::app_dir(XdgKind::Config, "exarch").unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(crate::app::CONFIG_FILE), source).unwrap();
    }

    fn read_anew() -> AccountStore {
        crate::product::EXARCH_PRODUCT.account_store()
    }

    /// An isolated account store in a separate process.
    fn alone(body: impl FnOnce(&AccountStore)) {
        let dir = tempfile::tempdir().unwrap();
        for base in ["XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"] {
            // SAFETY: the isolated test has one thread.
            unsafe { std::env::set_var(base, dir.path()) };
        }
        body(&crate::product::EXARCH_PRODUCT.account_store());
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
            let path = &kept_at(self);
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
                assert_eq!(account_store.reread(&store), (None, String::new()));
                assert_eq!(running.tails(), (None, None));

                account_store.type_key(&store, "sk-typed");
                assert_eq!(
                    account_store.reread(&store),
                    (Some("yped".into()), String::new())
                );

                // By a window that has not read the edit.
                let stale = Mutex::default();
                account_store.edit("/new/", "/old/");
                account_store.reread(&stale);
                account_store.edit("/old/", "/new/");
                account_store.type_key(&stale, "sk-stale");
                assert_eq!(account_store.reread(&store).0, Some("yped".into()));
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
                // Nor to one that uses it still, where what is kept cannot be read.
                let kept = std::fs::read(kept_at(account_store)).unwrap();
                std::fs::write(kept_at(account_store), "{").unwrap();
                account_store.refresh(&store);
                assert!(running.credential().is_none());
                std::fs::write(kept_at(account_store), kept).unwrap();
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
                let entry = "local http://localhost/old/";
                std::fs::write(account_store.keys(), format!(r#"{{"{entry}": "{OLD}"}}"#)).unwrap();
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
                let refusal = account_store
                    .save_mcp_token(&own, || Ok("1234567".into()))
                    .unwrap_err();
                assert!(!refusal.contains("1234567"), "{refusal}");
                assert_eq!(account_store.mcp_servers(), Ok([].into()));
                let here = at("http://127.0.0.1:1/mcp");
                let save = || account_store.save_mcp_token(&here, || Ok("a-long-token".into()));
                save().unwrap();
                account_store.forget_mcp_token(&here).unwrap();
                std::fs::write(kept_at(account_store), "{").unwrap();
                let unlisted = save().unwrap_err();
                assert!(unlisted.contains("exarch login") && unlisted.contains("exarch logout"));
                std::fs::remove_file(kept_at(account_store)).unwrap();
                save().unwrap();
                assert_eq!(account_store.mcp_servers(), Ok([here.clone()].into()));
                let kept_here = account_store.mcp_token(&here);
                assert_eq!(kept_here, Ok(Some("a-long-token".into())));
                account_store.forget_mcp_token(&here).unwrap();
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
                // A vault that refuses leaves it listed, and lists no other.
                std::fs::write(account_store.keys(), "{").unwrap();
                assert!(account_store.forget_mcp_token(&own).is_err());
                assert!(save().is_err());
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
            alone(|_| {
                write_config("return [providers: [");
                let half = read_anew();
                // The names of its services are not known, so every name may be one.
                let vars = ["OPENAI_API_KEY", "HOUSE_API_KEY"];
                for var in vars {
                    // SAFETY: as above.
                    unsafe { std::env::set_var(var, "sk-planted") };
                }
                assert!(half.swept().is_err());
                assert_eq!(vars.map(std::env::var_os), [None, None]);
                assert!(half.add("local", "old", "").is_err());

                write_config("return [:]");
                let account_store = read_anew();
                let store = Mutex::default();
                account_store.add("local", "old", OLD).unwrap();
                account_store.reread(&store);
                let kept = std::fs::read(kept_at(&account_store)).unwrap();
                std::fs::write(kept_at(&account_store), "{").unwrap();
                let (key, why) = account_store.reread(&store);
                assert_eq!(key.as_deref(), Some("-old"));
                assert!(why.starts_with("the services stay as they were: "), "{why}");
                account_store.type_key(&store, "sk-typed");
                assert_eq!(account_store.reread(&store).0.as_deref(), Some("-old"));

                std::fs::write(kept_at(&account_store), kept).unwrap();
                std::fs::write(account_store.keys(), "{").unwrap();
                let (key, why) = account_store.reread(&store);
                assert_eq!(key.as_deref(), Some("-old"));
                assert_eq!(why.lines().count(), 1, "one vault, one complaint: {why}");
            });
        });
    }

    #[test]
    fn what_a_file_declares_is_left_to_the_file() {
        ral_core::isolated!(what_a_file_declares_is_left_to_the_file, || alone(|_| {
            write_config(
                "return [providers: [work: [endpoint: 'https://w.example/', protocol: \
                 'responses']], exarchate-idle: '1h']",
            );
            let account_store = read_anew();
            let refusal = account_store.add("work", "new", "").unwrap_err();
            assert!(refusal.contains("already"), "{refusal}");
            let refusal = account_store
                .undeclare(&Mutex::default(), "work")
                .unwrap_err();
            assert!(refusal.contains(crate::app::CONFIG_FILE), "{refusal}");
            let unset = Duration::from_secs(60);
            assert_eq!(account_store.keep_open(unset, Some("2h")).unwrap(), "1h");
        }));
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
                assert_eq!(
                    account_store.settings().unwrap().exarchate_idle,
                    "5m".parse().ok()
                );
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
