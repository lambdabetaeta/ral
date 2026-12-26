//! The credentials each account authenticates with.
//!
//! A key comes from two layers, the launch environment's outranking the
//! vault's: a variable set for one run is the narrower and more deliberate
//! act. Each key variable is read once at startup and then scrubbed, so no
//! child a tool call spawns inherits a live key; the scrub is also why that
//! layer is never refilled. The vault, the computer's credential
//! manager ([`crate::provider::keychain`]), is read just after, and changes as
//! an accounts screen saves and forgets keys. Where a key is optional and
//! neither layer has one, the request carries `NO_AUTH_PLACEHOLDER`.
//!
//! Signed-in accounts ([`crate::provider::oauth`]) come from the token store,
//! one account per issuer identity. They are distinct from API-key accounts:
//! a login and an `OPENAI_API_KEY` are separately selectable accounts.
//!
//! Each [`Account`] holds its own credential, shared by every clone of it.
//! Lock order: the store, then an account's [`Access`], then the sign-in's own
//! state. A credential's standing is a leaf.

use crate::provider::ProviderError;
use crate::provider::identity::{self, Account, AccountId, Auth, Login, Service};
#[cfg(test)]
use crate::provider::oauth::OAuthToken;
use crate::provider::oauth::{self, CredentialHandle};
use crate::provider::rations::Standing;
use genai::resolver::AuthData;
use ral_core::sync::LockExt;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

/// The inert bearer of a request sent without a key.
///
/// Ollama and its kin ignore `Authorization` entirely, but `genai`'s `OpenAI`
/// adapter always attaches one.
pub(super) const NO_AUTH_PLACEHOLDER: &str = "no-auth";

/// Names the variables whose keys were handed on to this process.
const HANDED: &str = "EXARCH_KEYS";

/// A key or a token. Nothing prints or serialises it; [`Self::expose`] is the one
/// way out.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    /// A typed or stored key as it will be used, or `None` when it
    /// authenticates nothing: blank, or carrying a control character — a
    /// newline copied along with the key being the usual way.
    ///
    /// One rule wherever a key arrives, so a secret refused on one route is not
    /// quietly accepted at another: the environment here, a window, or the
    /// computer's credential manager ([`crate::provider::keychain`]).
    pub fn key(raw: &str) -> Option<Self> {
        let key = raw.trim();
        (!key.is_empty() && !key.bytes().any(|b| b < 0x20 || b == 0x7f)).then(|| key.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    /// The last four characters: enough to recognise which key is set,
    /// useless to anyone reading over a shoulder.
    fn tail(&self) -> String {
        let at = self.0.char_indices().rev().nth(3).map_or(0, |(i, _)| i);
        self.0[at..].to_owned()
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

impl From<String> for Secret {
    fn from(secret: String) -> Self {
        Self(secret)
    }
}

impl From<&str> for Secret {
    fn from(secret: &str) -> Self {
        Self(secret.to_owned())
    }
}

/// `text`, with every spelling of each of `secrets` struck and the rest as it
/// was. One under 8 bytes is no secret: a local server is typed `x` or `EMPTY`,
/// and no issuer hands out so short a token.
pub(super) fn redacted(text: &str, secrets: &[&Secret]) -> String {
    let strike = |text: &str| {
        secrets
            .iter()
            .map(|secret| secret.expose())
            .filter(|secret| secret.len() >= 8)
            .fold(text.to_owned(), |text, secret| {
                let quoted = serde_json::to_string(secret).expect("string JSON");
                text.replace(&quoted[1..quoted.len() - 1], "[redacted]")
                    .replace(secret, "[redacted]")
            })
    };
    let struck = strike(text);
    // JSON may spell a character as it likes (`\/`, `\u0041`): its one
    // serialisation is searched too.
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&struck) {
        let written = value.to_string();
        let restruck = strike(&written);
        if restruck != written {
            return restruck;
        }
    }
    struck
}

/// What an account's requests authenticate with, and what its service has said
/// to it. Replaced whole, so nothing learnt under one outlives it.
#[derive(Debug)]
pub struct Credential {
    pub(super) kind: Kind,
    /// Names it in the run log, as the signer of the thoughts written under it.
    /// A sign-in is its account in every process; nothing made from a key may be
    /// written down, so a key is a new signer each time it is held.
    pub(super) signer: String,
    pub(super) standing: Mutex<Standing>,
}

#[derive(Debug)]
pub(super) enum Kind {
    Key(Secret),
    /// Sign-ins share an owner; only the OAuth transaction boundary can
    /// publish or retire it.
    SignIn(CredentialHandle),
    Keyless,
}

impl Credential {
    pub(super) fn of(kind: Kind) -> Arc<Self> {
        let signer = match &kind {
            Kind::SignIn(login) => oauth::to_account(&login.snapshot()).id.as_str().into(),
            Kind::Key(_) | Kind::Keyless => oauth::random_b64url(9),
        };
        Arc::new(Self {
            kind,
            signer,
            standing: Mutex::default(),
        })
    }

    pub fn sign_in(&self) -> Option<&CredentialHandle> {
        match &self.kind {
            Kind::SignIn(login) => Some(login),
            Kind::Key(_) | Kind::Keyless => None,
        }
    }

    /// Make ready to authenticate one request; only a sign-in ever waits.
    pub(super) async fn prepare(
        &self,
        cancel: &ral_core::process::Scope,
        admit: &super::Admission,
    ) -> Result<(), ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        let Some(login) = self.sign_in() else {
            return Ok(());
        };
        tokio::select! {
            biased;
            () = super::retry::wait_for_cancel(cancel) => Err(ProviderError::Cancelled),
            result = login.prepare(admit) => result.map_err(|why| match why {
                oauth::PrepareError::Credential(why) => ProviderError::Credential(why),
                oauth::PrepareError::Unavailable(why) => ProviderError::Unavailable(why),
            }),
        }
    }

    /// What one request to `endpoint` authenticates with, and the secret it
    /// thereby sends, read together.
    pub(super) fn auth_data(&self, endpoint: &str) -> Result<(AuthData, Secret), ProviderError> {
        let single = |key: Secret| Ok((AuthData::from_single(key.expose()), key));
        match &self.kind {
            Kind::Key(key) => single(key.clone()),
            Kind::Keyless => single(NO_AUTH_PLACEHOLDER.into()),
            Kind::SignIn(login) => login.auth_data(endpoint).map_err(ProviderError::Credential),
        }
    }
}

/// An account's credentials: the launch environment's outranks the saved one.
#[derive(Default)]
pub(super) struct Access(Mutex<Layers>);

#[derive(Default)]
struct Layers {
    environment: Option<Arc<Credential>>,
    saved: Option<Arc<Credential>>,
    /// What a service whose key is optional is asked with when neither layer has one.
    unkeyed: Option<Arc<Credential>>,
}

impl std::fmt::Debug for Access {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Access").finish_non_exhaustive()
    }
}

impl Access {
    /// What a new account of `service` holds: no key yet.
    pub(super) fn of(service: &Service) -> Arc<Self> {
        let unkeyed = service.key_optional.then(|| Credential::of(Kind::Keyless));
        Arc::new(Self(Mutex::new(Layers {
            unkeyed,
            ..Layers::default()
        })))
    }

    fn layers(&self) -> MutexGuard<'_, Layers> {
        self.0.lock_ignore_poison()
    }
}

impl Account {
    /// The credential in force. A signed-out login's is still it: preparing it
    /// is what finds that the account was signed in again elsewhere.
    pub fn credential(&self) -> Option<Arc<Credential>> {
        let layers = self.access.layers();
        (layers.environment.as_ref())
            .or(layers.saved.as_ref())
            .or(layers.unkeyed.as_ref())
            .cloned()
    }

    /// Whether this account is one to offer.
    pub fn is_available(&self) -> bool {
        self.credential()
            .is_some_and(|held| held.sign_in().is_none_or(|login| !login.is_retired()))
    }

    /// Hold `key`, typed or read from the vault, if this account takes one.
    pub(crate) fn save(&self, key: Secret) {
        if matches!(self.service.auth, Auth::Key(_)) {
            self.access.layers().saved = Some(Credential::of(Kind::Key(key)));
        }
    }

    /// Drop the saved key; the environment's, if any, is untouched.
    pub(crate) fn forget(&self) {
        let mut layers = self.access.layers();
        layers
            .saved
            .take_if(|held| matches!(held.kind, Kind::Key(_)));
    }

    /// Drop every credential, the environment's too: the service is gone.
    pub(crate) fn withdraw(&self) {
        *self.access.layers() = Layers::default();
    }

    /// Take on `fresh`'s saved credential. The one held stays where it says the same, and with
    /// it its signer and what its service has said.
    fn adopt(&self, fresh: &Self) {
        let read = fresh.access.layers().saved.take();
        let mut layers = self.access.layers();
        let kinds = (layers.saved.iter())
            .zip(&read)
            .next()
            .map(|(held, read)| (&held.kind, &read.kind));
        let same = match kinds {
            Some((Kind::Key(held), Kind::Key(read))) => held == read,
            Some((Kind::SignIn(held), Kind::SignIn(_))) => !held.is_retired(),
            _ => false,
        };
        if !same {
            layers.saved = read;
        }
    }

    /// The tails of the environment's key and of the saved one.
    pub fn tails(&self) -> (Option<String>, Option<String>) {
        let layers = self.access.layers();
        let tail = |held: &Option<Arc<Credential>>| match &held.as_ref()?.kind {
            Kind::Key(key) => Some(key.tail()),
            Kind::SignIn(_) | Kind::Keyless => None,
        };
        (tail(&layers.environment), tail(&layers.saved))
    }
}

/// A place a running product keeps typed-in secrets.
///
/// The platform credential manager, implemented by
/// [`crate::provider::keychain::Keychain`].
pub trait SecretVault {
    /// # Errors
    /// Why it cannot say whether it holds a key.
    fn read(&self, account: &Account) -> Result<Option<Secret>, String>;
}

/// Every known account.
#[derive(Default)]
pub struct CredentialStore {
    accounts: Vec<Account>,
    /// The environment's keys, which can be read only once.
    environment: BTreeMap<AccountId, Arc<Credential>>,
    /// How often the accounts were to be read anew.
    askings: u64,
    /// How often this process changed them.
    changes: u64,
}

impl CredentialStore {
    /// Sweep every built-in and declared service's key variable, then scrub
    /// every one that was *present* — the malformed one too, since a value
    /// with a pasted newline is still a live secret for a child to inherit.
    /// The process is sealed first (`ral_core::process::seal`), and each variable erased (`erase`).
    /// Signed-in accounts are folded in from the token store; a store that
    /// cannot be read warns on stderr and offers no logins.
    ///
    /// SAFETY: call this while the process is still single-threaded (before any
    /// session worker thread exists), so the env scrub races nothing.
    pub fn resolve_and_scrub(declared: Vec<Service>) -> Self {
        ral_core::process::seal();
        let mut store = Self::of(declared);
        let mut scrub = BTreeSet::new();
        for account in &store.accounts {
            if let Auth::Key(var) = &account.service.auth
                && let Some(raw) = ral_core::host::var(var)
            {
                scrub.insert(var.clone());
                if let Some(key) = Secret::key(&raw) {
                    let key = Credential::of(Kind::Key(key));
                    store
                        .environment
                        .insert(account.id.clone(), Arc::clone(&key));
                    account.access.layers().environment = Some(key);
                }
            }
        }
        // Also what the configuration no longer declares.
        let handed = ral_core::host::var(HANDED);
        if let Some(handed) = &handed {
            let named = handed
                .split(',')
                .filter(|var| !var.is_empty() && !var.contains('='));
            scrub.extend(named.map(str::to_owned));
            scrub.insert(HANDED.into());
        }
        for var in &scrub {
            // SAFETY: single-threaded startup, per this function's contract.
            unsafe { erase(var) };
        }

        // A founder has read the same store, and said so.
        if let Err(error) = store.add_sign_ins()
            && handed.is_none()
        {
            ral_core::errln!(
                "warning: no signed-in accounts were loaded, so none are offered: {error}"
            );
        }
        store
    }

    /// The key-bearing accounts, built in and `declared`, none with a key yet.
    pub(crate) fn of(declared: Vec<Service>) -> Self {
        let accounts = identity::built_in_services()
            .into_iter()
            .filter(|service| !matches!(service.auth, Auth::OAuth(_)))
            .chain(declared)
            .map(Account::of_service)
            .collect();
        Self {
            accounts,
            ..Self::default()
        }
    }

    /// Add the accounts of the token store.
    ///
    /// # Errors
    /// The store cannot be read.
    pub(crate) fn add_sign_ins(&mut self) -> Result<(), String> {
        for login in oauth::credentials()? {
            // One signed out since the reading is none of ours.
            let _ = self.add_login(&login);
        }
        Ok(())
    }

    /// Give `command` the keys that were taken out of this process's environment.
    pub(crate) fn hand_on(&self, command: &mut std::process::Command) {
        let mut vars = BTreeSet::new();
        for account in &self.accounts {
            if let Auth::Key(var) = &account.service.auth
                && let Some(credential) = &account.access.layers().environment
                && let Kind::Key(key) = &credential.kind
            {
                command.env(var, key.expose());
                vars.insert(var.as_str());
            }
        }
        // Set even when empty: it also says that a founder came first.
        command.env(HANDED, Vec::from_iter(vars).join(","));
    }

    /// The available accounts, in [`Self::known`]'s order.
    pub fn available(&self) -> Vec<Account> {
        self.accounts
            .iter()
            .filter(|account| account.is_available())
            .cloned()
            .collect()
    }

    /// Every account this store knows of, available or not — an account with
    /// no key yet is precisely the one an accounts screen exists for.
    pub fn known(&self) -> impl ExactSizeIterator<Item = &Account> + Clone {
        self.accounts.iter()
    }

    /// Attach the committed owner, never a delayed raw token snapshot.
    ///
    /// # Errors
    /// The account was signed out before admission.
    pub fn add_login(&mut self, login: &CredentialHandle) -> Result<Account, String> {
        if login.is_retired() {
            return Err(
                "this login was signed out before it could be admitted; sign in again".into(),
            );
        }
        let snapshot = login.snapshot();
        let mut account = oauth::to_account(&snapshot);
        // Re-placed under its current handle: an arrival takes its spot among
        // the other logins, and a refresh that has finally learned the email
        // or plan claim moves there without disturbing its identity.
        if let Some(at) = self.accounts.iter().position(|a| a.id == account.id) {
            account.access = self.accounts.remove(at).access;
        }
        account.access.layers().saved = Some(Credential::of(Kind::SignIn(login.clone())));
        self.changed();
        self.insert_login(snapshot.login(), account.clone());
        Ok(account)
    }

    #[cfg(test)]
    fn add_oauth(&mut self, state: &ral_core::own::OwnDir, token: &OAuthToken) -> Account {
        let login = oauth::commit_for_test(state, token);
        self.add_login(&login).unwrap()
    }

    /// Know `account` from now on — a declared endpoint's arrival.
    pub fn declare(&mut self, account: Account) {
        if !self.accounts.iter().any(|known| known.id == account.id) {
            if let Some(key) = self.environment.get(&account.id) {
                account.access.layers().environment = Some(Arc::clone(key));
            }
            self.accounts.push(account);
            self.changed();
        }
    }

    /// Retire the login named `id` unless a sign-in has landed meanwhile.
    pub(crate) fn retire_login(&mut self, id: &AccountId) {
        if self
            .accounts
            .iter()
            .any(|account| &account.id == id && !account.is_available())
        {
            self.retire(id);
        }
    }

    /// Drop `id` entirely: a withdrawn declaration, or a signed-out login.
    pub fn retire(&mut self, id: &AccountId) {
        self.accounts.retain(|account| &account.id != id);
        self.changed();
    }

    /// No reading begun before this is to be taken on.
    pub(crate) fn changed(&mut self) {
        self.changes += 1;
    }

    pub(crate) const fn changes(&self) -> u64 {
        self.changes
    }

    /// Hold `vault`'s key for every account that takes one. Returns those it could not say of,
    /// with why.
    pub(crate) fn read_vault(&self, vault: &impl SecretVault) -> Vec<(AccountId, String)> {
        let mut unread = Vec::new();
        for account in &self.accounts {
            if let Auth::Key(_) = account.service.auth {
                match vault.read(account) {
                    Ok(Some(key)) => account.save(key),
                    Ok(None) => {}
                    Err(why) => unread.push((account.id.clone(), why)),
                }
            }
        }
        unread
    }

    /// The accounts are to be read anew; `gone`'s saved credential is used no more from now on,
    /// and nothing is asked without a key in its stead before [`Self::redeclare`].
    /// Returns the number of this asking.
    pub(crate) fn asked(&mut self, gone: Option<&str>) -> u64 {
        if let Some(account) = (self.accounts.iter()).find(|a| Some(a.id.as_str()) == gone) {
            let mut layers = account.access.layers();
            (layers.saved, layers.unkeyed) = (None, None);
        }
        self.askings += 1;
        self.askings
    }

    /// Withdraw every endpoint that is not `declared`, unless there was a later asking.
    /// `false`: the accounts were changed after `since`, so what was read is to be read again.
    #[must_use]
    pub(crate) fn redeclare(&mut self, declared: &[Service], asking: u64, since: u64) -> bool {
        if asking != self.askings {
            return true;
        }
        if since != self.changes {
            return false;
        }
        self.accounts.retain(|account| {
            let service = &account.service;
            let stays = identity::built_in(&service.name).is_some() || declared.contains(service);
            if !stays {
                account.withdraw();
            } else if service.key_optional {
                let mut layers = account.access.layers();
                (layers.unkeyed).get_or_insert_with(|| Credential::of(Kind::Keyless));
            }
            stays
        });
        true
    }

    /// Take on `fresh`, as [`Self::redeclare`] would. An account that stays, on the same
    /// service, keeps its [`Access`], so that a running provider sees the change; one that
    /// left holds nothing. One that is `unread` keeps its saved credential too.
    #[must_use]
    pub(crate) fn renew(
        &mut self,
        mut fresh: Self,
        unread: &[AccountId],
        asking: u64,
        since: u64,
    ) -> bool {
        if asking != self.askings {
            return true;
        }
        if since != self.changes {
            return false;
        }
        for account in &mut fresh.accounts {
            let stays = (self.accounts.iter())
                .position(|held| held.id == account.id && held.service == account.service);
            if let Some(at) = stays {
                let held = self.accounts.remove(at);
                if !unread.contains(&account.id) {
                    held.adopt(account);
                }
                account.access = held.access;
            } else {
                account.access.layers().environment = self.environment.get(&account.id).cloned();
            }
        }
        for left in std::mem::replace(&mut self.accounts, fresh.accounts) {
            left.withdraw();
        }
        true
    }

    /// Where a login belongs among the accounts already known: after every
    /// built-in key-bearing service, in login/handle/id order, before the
    /// first declared service.
    fn insert_login(&mut self, login: Login, account: Account) {
        let pos = self
            .accounts
            .iter()
            .position(|other| match &other.service.auth {
                Auth::OAuth(other_login) => {
                    (*other_login, &other.handle, &other.id) > (login, &account.handle, &account.id)
                }
                Auth::Key(_) => identity::built_in(&other.service.name).is_none(),
            })
            .unwrap_or(self.accounts.len());
        self.accounts.insert(pos, account);
    }
}

/// Unset `var`, overwriting its value first: `unsetenv` drops only libc's
/// pointer, while `/proc/<pid>/environ` (Linux) and `KERN_PROCARGS2` (macOS)
/// read the launch bytes themselves.
///
/// SAFETY: no other thread may touch the environment.
#[cfg(unix)]
unsafe fn erase(var: &str) {
    let name = std::ffi::CString::new(var).expect("a variable `std::env::var` read holds no NUL");
    // SAFETY: per this function's contract.
    let value = unsafe { libc::getenv(name.as_ptr()) };
    if !value.is_null() {
        // SAFETY: POSIX forbids writing through `getenv`'s result only because
        // libc may share it; nothing here reads it again, `unsetenv` follows at
        // once, and the bytes are writable: the `execve` stack or libc's own copy.
        unsafe {
            let len = std::ffi::CStr::from_ptr(value).count_bytes();
            std::ptr::write_bytes(value, 0, len);
        }
    }
    // SAFETY: per this function's contract.
    unsafe { std::env::remove_var(var) };
}

#[cfg(not(unix))]
unsafe fn erase(var: &str) {
    // SAFETY: per this function's contract.
    unsafe { std::env::remove_var(var) };
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::failure::CredentialCause;
    use crate::provider::fixture::{self, Peer, greet, token};
    use crate::provider::{Admission, Pool};
    use identity::Login;
    use ral_core::own::{OwnDir, TestDir};
    use ral_core::process::{CancelCause, SessionScope};

    // `resolve_and_scrub` is tested in `tests/integration/credentials.rs`: it
    // changes the process's environment, which no library test may share.

    /// An API key from the environment.
    fn keyed(account: Account) -> Account {
        account.access.layers().environment = Some(Credential::of(Kind::Key("from-env".into())));
        account
    }

    /// What a request by `account` would send.
    fn sent(account: &Account) -> Option<String> {
        let held = account.credential()?;
        let (_, secret) = held.auth_data(&account.service.endpoint).unwrap();
        Some(secret.expose().to_owned())
    }

    fn login_cell(account: &Account) -> CredentialHandle {
        account.credential().unwrap().sign_in().unwrap().clone()
    }

    /// Answers for every account, though it holds keys alone.
    struct StickyVault;

    impl SecretVault for StickyVault {
        fn read(&self, _: &Account) -> Result<Option<Secret>, String> {
            Ok(Some("from-vault".into()))
        }
    }

    /// A vault that says the same of every account.
    struct Says(Result<&'static str, &'static str>);

    impl SecretVault for Says {
        fn read(&self, _: &Account) -> Result<Option<Secret>, String> {
            (self.0.map(|key| Some(key.into()))).map_err(Into::into)
        }
    }

    /// A store of the built-in services and `declared`, keyed as `vault` says, and what it
    /// could not say.
    fn reading(declared: &[Service], vault: &Says) -> (CredentialStore, Vec<AccountId>) {
        let store = CredentialStore::of(declared.to_vec());
        let unread = store.read_vault(vault);
        (store, unread.into_iter().map(|(id, _)| id).collect())
    }

    fn known<'a>(store: &'a CredentialStore, id: &str) -> &'a Account {
        store.known().find(|a| a.id.as_str() == id).unwrap()
    }

    #[test]
    fn a_reading_begun_before_a_withdrawal_revives_nothing() {
        let (mut store, _) = reading(&[], &Says(Ok("sk-first")));
        let asked_before = store.asked(None);
        let (stale, unread) = reading(&[], &Says(Ok("sk-first")));
        let asked_after = store.asked(Some("openrouter"));
        assert_eq!(sent(known(&store, "openrouter")), None);
        assert!(store.renew(stale, &unread, asked_before, store.changes()));
        assert_eq!(sent(known(&store, "openrouter")), None);
        let (fresh, unread) = reading(&[], &Says(Ok("sk-next")));
        assert!(store.renew(fresh, &unread, asked_after, store.changes()));
        let now = sent(known(&store, "openrouter"));
        assert_eq!(now.as_deref(), Some("sk-next"));
    }

    #[test]
    fn a_new_reading_reaches_every_copy_of_an_account_and_keeps_what_says_the_same() {
        let local = [Account::declared("local").service];
        let (mut store, _) = reading(&local, &Says(Ok("sk-first")));
        let held = known(&store, "openrouter").clone();
        let endpoint = known(&store, "local").clone();
        let signer = |account: &Account| account.credential().unwrap().signer.clone();
        let first = signer(&held);
        let mut renew = |declared: &[Service], vault| {
            let asking = store.asked(None);
            let (fresh, unread) = reading(declared, &vault);
            assert!(store.renew(fresh, &unread, asking, store.changes()));
        };
        renew(&local, Says(Ok("sk-first")));
        assert_eq!(signer(&held), first);
        renew(&local, Says(Err("locked")));
        assert_eq!(signer(&held), first);
        renew(&local, Says(Ok("sk-next")));
        assert_eq!(sent(&held).as_deref(), Some("sk-next"));
        assert_ne!(signer(&held), first);
        renew(&[], Says(Ok("sk-next")));
        assert!(endpoint.credential().is_none());
    }

    #[test]
    fn an_endpoint_removed_is_withdrawn_before_any_vault_is_asked() {
        let gone = keyed(Account::declared("local"));
        let stays = keyed(Account::declared("other"));
        let mut store = CredentialStore::of(Vec::new());
        store.declare(gone.clone());
        store.declare(stays.clone());
        let asking = store.asked(Some("local"));
        let listed = CredentialStore::of(vec![stays.service.clone()]);
        let every: Vec<_> = listed.known().map(|account| account.id.clone()).collect();
        assert!(store.renew(listed, &every, asking, store.changes()));
        assert_eq!(sent(&gone), None);
        assert_eq!(sent(&stays).as_deref(), Some("from-env"));
    }

    #[test]
    fn a_removed_endpoint_is_asked_nothing_and_one_that_stays_is_asked_without_a_key() {
        let service = Account::declared("local").service;
        for (declared, then) in [
            (&[][..], None),
            (std::slice::from_ref(&service), Some(NO_AUTH_PLACEHOLDER)),
        ] {
            let (mut store, _) = reading(std::slice::from_ref(&service), &Says(Ok("sk-first")));
            let held = known(&store, "local").clone();
            let asking = store.asked(Some("local"));
            assert_eq!(sent(&held), None);
            assert!(store.redeclare(declared, asking, store.changes()));
            assert_eq!(sent(&held).as_deref(), then);
        }
    }

    #[test]
    fn the_environments_key_outlives_a_change_of_its_services_declaration() {
        let service = Account::declared("local").service;
        let mut moved = service.clone();
        moved.endpoint.push_str("v2/");
        let mut store = CredentialStore::of(vec![service]);
        let held = keyed(known(&store, "local").clone());
        (store.environment).insert(held.id.clone(), held.credential().unwrap());
        for declared in [vec![], vec![moved]] {
            let asking = store.asked(None);
            assert!(store.renew(CredentialStore::of(declared), &[], asking, store.changes()));
        }
        assert_eq!(sent(&held), None);
        let now = sent(known(&store, "local"));
        assert_eq!(now.as_deref(), Some("from-env"));
        // Removed and added again here.
        store.retire(&held.id);
        store.declare(Account::declared("local"));
        let again = sent(known(&store, "local"));
        assert_eq!(again.as_deref(), Some("from-env"));
    }

    /// The `authorization` of the request `peer` heard next.
    fn bearer(engine: &Pool, peer: &mut Peer) -> String {
        let head = engine.block_on(peer.request()).head;
        let value = head
            .lines()
            .find_map(|line| line.strip_prefix("authorization: bearer "));
        value.expect("a bearer").to_owned()
    }

    /// Over one provider, what changes between two requests, or between a 429
    /// and its retry, reaches the second attempt.
    #[test]
    fn each_attempt_sends_what_the_account_holds_then() {
        let engine = Pool::direct_for_test();
        let typed = || Account::declared("local");
        let save: fn(&Account) = |account| account.save("sk-next".into());
        let built_in = || Account::built_in("openrouter");
        for retried in [false, true] {
            for (mut account, change, first, next) in [
                (typed(), save, "sk-first", Some("sk-next")),
                (
                    typed(),
                    Account::forget,
                    "sk-first",
                    Some(NO_AUTH_PLACEHOLDER),
                ),
                (built_in(), Account::forget, "sk-first", None),
                (keyed(typed()), save, "from-env", Some("from-env")),
                (keyed(typed()), Account::withdraw, "from-env", None),
            ] {
                let mut peer = engine.block_on(Peer::start());
                account.service.endpoint = format!("{}/v1/", peer.url);
                let provider = engine.keyed_for_test(&account, "sk-first", "m");
                let status = if retried { 429 } else { 400 };
                peer.reply(status, r#"{"error":{"retry_after":0,"message":"no"}}"#);
                peer.reply(400, r#"{"error":{"message":"no"}}"#);
                let ask = |on_retry: &dyn Fn()| greet(&provider, on_retry);
                let failed = if retried {
                    ask(&|| change(&account))
                } else {
                    ask(&|| {});
                    change(&account);
                    ask(&|| {})
                };
                assert_eq!(bearer(&engine, &mut peer), first);
                if let Some(next) = next {
                    assert_eq!(bearer(&engine, &mut peer), next);
                } else {
                    assert_eq!(peer.waiting(), 0);
                    assert!(
                        matches!(&failed, ProviderError::Terminal(why) if why.message.contains("nothing was sent")),
                        "{failed:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_refusal_of_a_request_sent_without_a_key_says_so() {
        let engine = Pool::direct_for_test();
        let mut account = Account::declared("local");
        let peer = engine.block_on(Peer::start());
        account.service.endpoint = format!("{}/v1/", peer.url);
        let provider = engine.keyed_for_test(&account, "sk-typed", "m");
        account.forget();
        peer.reply(401, r#"{"error":{"message":"who are you"}}"#);
        let why = greet(&provider, &|| {}).summary();
        assert!(
            why.contains("has no key") && why.contains("LOCAL_API_KEY"),
            "{why}"
        );
    }

    #[test]
    fn a_key_is_trimmed_or_refused_outright() {
        for (typed, key) in [
            (" sk-real ", Some("sk-real")),
            ("   ", None),
            ("sk-real\nGET /", None),
            ("sk\u{7f}real", None),
        ] {
            assert_eq!(Secret::key(typed).as_ref().map(Secret::expose), key);
        }
    }

    #[test]
    fn no_secret_is_printed() {
        let token = OAuthToken {
            access_token: "the-access-token".into(),
            refresh_token: "the-refresh-token".into(),
            grant: oauth::Grant::Chatgpt {
                id_token: "the-id-token".into(),
                client_id: "client".into(),
            },
            ..fixture::token(Login::Chatgpt, "subject", None)
        };
        for shown in [
            format!("{token:?}"),
            format!("{:?}", token.grant),
            format!("{:?}", Credential::of(Kind::Key("the-key".into()))),
            {
                let account = Account::built_in("anthropic");
                account.save("the-key".into());
                format!("{account:?}")
            },
        ] {
            assert!(!shown.contains("the-"), "{shown}");
        }
    }

    #[test]
    fn a_secret_is_struck_however_spelt_and_nothing_else_changes() {
        for (secret, text, told) in [
            (
                "sk-live-0123",
                "{ \"b\": \"sk-live-0123\",\n  \"a\": 1 }",
                "{ \"b\": \"[redacted]\",\n  \"a\": 1 }",
            ),
            ("x", r#"{"next": "x"}"#, r#"{"next": "x"}"#),
            (
                r#"pa"ss\word"#,
                r#"{"k": "pa\"ss\\word"}"#,
                r#"{"k": "[redacted]"}"#,
            ),
            (
                r#"pa"ss\word"#,
                r#"no pa"ss\word here"#,
                "no [redacted] here",
            ),
            (
                "sk/live/0123",
                r#"{"k": "sk\/live\/0123"}"#,
                r#"{"k":"[redacted]"}"#,
            ),
            (
                "sk-live-0123",
                r#"{"k": "\u0073k-live-0123"}"#,
                r#"{"k":"[redacted]"}"#,
            ),
        ] {
            assert_eq!(redacted(text, &[&secret.into()]), told, "{text}");
        }
    }

    #[test]
    fn the_environment_outranks_the_vault() {
        let account = keyed(Account::built_in("anthropic"));
        let mut store = CredentialStore::default();
        store.declare(account.clone());
        store.read_vault(&StickyVault);
        assert_eq!(sent(&account).as_deref(), Some("from-env"));
        let [env, vault] = ["-env", "ault"].map(|tail| Some(tail.to_owned()));
        assert_eq!(account.tails(), (env.clone(), vault));
        account.forget();
        assert_eq!(sent(&account).as_deref(), Some("from-env"));
        assert_eq!(account.tails(), (env, None));
    }

    #[test]
    fn a_vault_answers_for_no_sign_in() {
        let state = OwnDir::for_test("credentials").unwrap();
        let mut store = CredentialStore::default();
        let login = store.add_oauth(&state, &token(Login::Codex, "a", None));
        store.read_vault(&StickyVault);
        login.forget();
        assert_eq!(login.tails(), (None, None));
        login_cell(&login);
    }

    #[test]
    fn withdrawing_and_redeclaring_an_account_drops_its_key() {
        let account = Account::declared("house-llm");
        let mut store = CredentialStore::default();
        store.declare(account.clone());
        account.save("saved".into());
        store.declare(Account::declared("house-llm"));
        assert!(store.known().eq([&account]));
        assert_eq!(store.available(), std::slice::from_ref(&account));

        let held = account.clone();
        account.withdraw();
        store.retire(&account.id);
        assert_eq!(store.known().len(), 0);
        store.declare(Account::declared("house-llm"));
        assert_eq!(
            sent(&store.available()[0]).as_deref(),
            Some(NO_AUTH_PLACEHOLDER)
        );
        assert!(held.credential().is_none());
    }

    /// The cell a live provider holds sees the refresh; a sibling on the same
    /// email does not.
    #[test]
    fn signing_in_again_updates_that_accounts_shared_cell_and_handle() {
        let state = OwnDir::for_test("credentials").unwrap();
        let mut store = CredentialStore::default();
        let personal = store.add_oauth(&state, &token(Login::Chatgpt, "personal", None));
        let team = store.add_oauth(&state, &token(Login::Chatgpt, "team", Some("alex@work")));
        let cells = [&personal, &team].map(login_cell);
        assert!(!cells[0].shares_owner(&cells[1]));
        let again = store.add_oauth(
            &state,
            &OAuthToken {
                access_token: "fresh".into(),
                ..token(Login::Chatgpt, "personal", Some("alex@work"))
            },
        );
        assert_eq!(again.id, personal.id);
        assert!(Arc::ptr_eq(&again.access, &personal.access));
        assert_eq!(
            (&*personal.handle, &*again.handle),
            ("personal", "alex@work")
        );
        assert_eq!(store.known().len(), 2);
        let held = cells.map(|cell| cell.snapshot().access_token);
        assert_eq!(held, ["fresh", "at"].map(Secret::from));
    }

    #[test]
    fn accounts_sort_by_kind_then_service_handle_and_id() {
        let [key, declared] = [
            Account::built_in("anthropic"),
            Account::declared("local-llama"),
        ];
        let state = OwnDir::for_test("credentials").unwrap();
        let mut store = CredentialStore::default();
        store.declare(keyed(key.clone()));
        store.declare(declared.clone());
        let mut expected = vec![key.id];
        for login in Login::ALL {
            for issued in ["c", "b", "a"] {
                let handle = if issued == "c" {
                    "first@work"
                } else {
                    "same@work"
                };
                store.add_oauth(&state, &token(login, issued, Some(handle)));
            }
            let id = |issued| Account::login(login, issued, "").id;
            expected.extend(["c", "a", "b"].map(id));
        }
        expected.push(declared.id);
        let ids: Vec<_> = store.available().into_iter().map(|a| a.id).collect();
        assert_eq!(ids, expected);
    }

    #[test]
    fn a_sign_ins_authentication_is_read_at_each_request_and_refused_once_signed_out() {
        for login in Login::ALL {
            let state = OwnDir::for_test("auth-data").unwrap();
            let commit = |secret: &str| {
                let token = OAuthToken {
                    access_token: secret.into(),
                    expires_at: u64::MAX,
                    ..token(login, "subject", None)
                };
                oauth::commit_for_test(&state, &token)
            };
            let credential = Credential::of(Kind::SignIn(commit("old")));
            let endpoint = login.service().endpoint;
            for secret in ["old", "new"] {
                commit(secret);
                let (auth, sent) = credential.auth_data(&endpoint).unwrap();
                assert_eq!(sent.expose(), secret);
                match (login, auth) {
                    (Login::Chatgpt | Login::Grok, AuthData::Key(key)) => assert_eq!(key, secret),
                    (Login::Codex, AuthData::RequestOverride { url, headers }) => {
                        assert_eq!(url, "https://chatgpt.com/backend-api/codex/responses");
                        for (name, value) in [
                            ("authorization", &*format!("Bearer {secret}")),
                            ("chatgpt-account-id", "backend"),
                            ("openai-beta", "responses=experimental"),
                            ("originator", "codex_cli_rs"),
                            ("accept", "text/event-stream"),
                        ] {
                            let mut named = headers.iter().filter(|(key, _)| *key == name);
                            assert_eq!(named.next().unwrap().1, value);
                        }
                    }
                    _ => panic!("{login:?} chose another's authentication"),
                }
            }
            let account = Account::login(login, "subject", "");
            oauth::remove_at(&state, account.id.as_str()).unwrap();
            let refused = credential.auth_data(&endpoint);
            assert!(matches!(
                refused,
                Err(ProviderError::Credential(why)) if why.cause == CredentialCause::Removed
            ));
        }
    }

    /// A stale sign-in, whose preparation needs the store's lease.
    async fn stale_login(name: &'static str) -> (TestDir, Arc<Credential>) {
        let state = OwnDir::for_test(name).unwrap();
        let store = (*state).clone();
        let stale = fixture::token(Login::Grok, "subject", None);
        let commit = move || oauth::commit_for_test(&store, &stale);
        let handle = tokio::task::spawn_blocking(commit).await.unwrap();
        (state, Credential::of(Kind::SignIn(handle)))
    }

    #[tokio::test]
    async fn cancelling_a_preparation_does_not_wait_for_the_store_lease() {
        let (state, credential) = stale_login("cancel-prepare").await;
        let lock = state.open_write("oauth.lock").unwrap();
        lock.lock().unwrap();
        let cancel = SessionScope::default().child();
        let admit: Admission = Arc::new(|_| Ok(()));
        let preparation = credential.prepare(&cancel, &admit);
        tokio::pin!(preparation);
        assert!(futures_util::poll!(&mut preparation).is_pending());
        cancel.cancel(CancelCause::Interrupted);
        let prompt = std::time::Duration::from_secs(5);
        for result in [
            tokio::time::timeout(prompt, preparation).await.unwrap(),
            credential.prepare(&cancel, &admit).await,
        ] {
            assert!(matches!(result, Err(ProviderError::Cancelled)));
        }
    }

    #[tokio::test]
    async fn a_failed_preparation_keeps_the_credentials_cause() {
        use crate::failure::CredentialStoreOperation;
        let (state, credential) = stale_login("credential-prepare").await;
        std::fs::write(state.path().join("oauth.json"), b"{").unwrap();
        let cancel = SessionScope::default().child();
        let admit: Admission = Arc::new(|_| Ok(()));
        let Err(ProviderError::Credential(failure)) = credential.prepare(&cancel, &admit).await
        else {
            panic!("the store is unreadable")
        };
        assert!(matches!(
            failure.cause,
            CredentialCause::Store {
                operation: CredentialStoreOperation::Read,
                ..
            }
        ));
    }
}
