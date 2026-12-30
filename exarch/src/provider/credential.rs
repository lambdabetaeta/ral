//! The credentials each account authenticates with.
//!
//! A key comes from two layers, the launch environment's outranking the
//! vault's: a variable set for one run is the narrower and more deliberate
//! act. Each key variable is read once at startup and then scrubbed, so no
//! child a tool call spawns inherits a live key; the scrub is also why that
//! layer is never refilled. The vault is the computer's credential manager
//! ([`crate::provider::keychain`]). Where a key is optional and neither layer
//! has one, the request carries `NO_AUTH_PLACEHOLDER`.
//!
//! Signed-in accounts ([`crate::provider::oauth`]) come from the token store,
//! one account per issuer identity. They are distinct from API-key accounts:
//! a login and an `OPENAI_API_KEY` are separately selectable accounts.
//!
//! Each [`Account`] holds its own credential, shared by every clone of it.
//! Lock order: the store, then an account's [`AccountCredentials`], then the sign-in's own
//! state. A credential's account reading is a leaf.

use crate::provider::ProviderError;
use crate::provider::account_reading::AccountReading;
use crate::provider::identity::{self, Account, Auth, Service, ServiceName};
#[cfg(test)]
use crate::provider::oauth::OAuthToken;
use crate::provider::oauth::{self, CredentialHandle};
use genai::resolver::AuthData;
use ral_core::sync::LockExt;
use regex::{Regex, RegexBuilder};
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
pub(crate) fn redacted(text: &str, secrets: &[&Secret]) -> String {
    (secrets.iter().map(|secret| secret.expose()))
        .filter(|secret| secret.len() >= 8)
        .fold(text.to_owned(), |text, secret| {
            spelled(secret)
                .replace_all(&text, "[redacted]")
                .into_owned()
        })
}

/// What reads as `secret`, each character as itself or as JSON may escape it (`\/`, `\u0041`).
fn spelled(secret: &str) -> Regex {
    let one = |c: char| {
        let slash = if matches!(c, '"' | '\\' | '/') {
            r"\\?"
        } else {
            ""
        };
        let itself = regex::escape(c.encode_utf8(&mut [0; 4]));
        let units = (c.encode_utf16(&mut [0; 2]).iter())
            .map(|unit| format!(r"\\u(?i:{unit:04x})"))
            .collect::<Vec<_>>()
            .concat();
        format!("(?:{slash}{itself}|{units})")
    };
    let pattern: String = secret.chars().map(one).collect();
    (RegexBuilder::new(&pattern).size_limit(usize::MAX).build()).expect("escaped characters")
}

/// Account authentication and state learned from its service.
/// Replacing the credential discards that state.
#[derive(Debug)]
pub struct Credential {
    pub(super) kind: Kind,
    /// Names it in the run log, as the signer of the thoughts written under it.
    /// A sign-in is its account in every process; nothing made from a key may be
    /// written down, so a key is a new signer each time it is held.
    pub(super) signer: String,
    pub(super) account_reading: Mutex<AccountReading>,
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
            account_reading: Mutex::default(),
        })
    }

    pub fn sign_in(&self) -> Option<&CredentialHandle> {
        match &self.kind {
            Kind::SignIn(login) => Some(login),
            Kind::Key(_) | Kind::Keyless => None,
        }
    }

    pub(super) fn key(&self) -> Option<&Secret> {
        match &self.kind {
            Kind::Key(key) => Some(key),
            Kind::SignIn(_) | Kind::Keyless => None,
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
            result = login.prepare(admit) => result.map(drop).map_err(|why| match why {
                oauth::PrepareError::Credential(why) => ProviderError::Credential(why),
                oauth::PrepareError::Unavailable(why) => ProviderError::Unavailable(why),
            }),
        }
    }

    /// Read the request's authentication data and secret together.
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
pub(super) struct AccountCredentials(Mutex<CredentialSlots>);

#[derive(Default)]
struct CredentialSlots {
    environment: Option<Arc<Credential>>,
    saved: Option<Arc<Credential>>,
    /// Keyless credentials for services that allow them.
    unkeyed: Option<Arc<Credential>>,
    /// The first reading that may fill these.
    since: u64,
}

impl std::fmt::Debug for AccountCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Access").finish_non_exhaustive()
    }
}

impl AccountCredentials {
    /// Create an account with no key.
    pub(super) fn of(service: &Service) -> Arc<Self> {
        let unkeyed = service.key_optional.then(|| Credential::of(Kind::Keyless));
        Arc::new(Self(Mutex::new(CredentialSlots {
            unkeyed,
            ..CredentialSlots::default()
        })))
    }

    fn layers(&self) -> MutexGuard<'_, CredentialSlots> {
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

    /// Hold what the vault has. A key that says the same stays, and with it its signer and what its
    /// service has said.
    fn hold(&self, reading: u64, key: Option<Secret>) {
        let mut layers = self.access.layers();
        if reading >= layers.since
            && layers.saved.as_ref().and_then(|held| held.key()) != key.as_ref()
        {
            layers.saved = key.map(|key| Credential::of(Kind::Key(key)));
        }
    }

    /// Drop every credential, the environment's too.
    fn withdraw(&self) {
        *self.access.layers() = CredentialSlots::default();
    }

    /// The tails of the environment's key and of the saved one.
    pub fn tails(&self) -> (Option<String>, Option<String>) {
        let layers = self.access.layers();
        let tail = |held: &Option<Arc<Credential>>| Some(held.as_ref()?.key()?.tail());
        (tail(&layers.environment), tail(&layers.saved))
    }
}

/// Every known account, as the latest reading of the stores has them: what changes one writes to
/// its store, and has the stores read again.
#[derive(Default)]
pub struct CredentialStore {
    accounts: Vec<Account>,
    /// The environment's keys, which can be read only once, each for its service at the address that
    /// it then had.
    environment: BTreeMap<(ServiceName, String), Secret>,
    /// How many readings were begun. Only the latest is taken on.
    readings: u64,
}

impl CredentialStore {
    /// Sweep every built-in and declared service's key variable, then scrub
    /// every one that was *present* — the malformed one too, since a value
    /// with a pasted newline is still a live secret for a child to inherit.
    /// The process is sealed first (`ral_core::process::seal`), and each variable erased (`erase`).
    /// If `declared` cannot be read, treat every `NAME_API_KEY` as a candidate.
    ///
    /// SAFETY: call this while the process is still single-threaded (before any
    /// session worker thread exists), so the env scrub races nothing.
    pub fn resolve_and_scrub(declared: Option<&[Service]>) -> Self {
        ral_core::process::seal();
        let mut store = Self::of(declared.unwrap_or_default());
        let mut scrub = BTreeSet::new();
        if declared.is_none() {
            let names = ral_core::host::vars_os().filter_map(|(name, _)| name.into_string().ok());
            scrub.extend(names.filter(|name| name.ends_with("_API_KEY")));
        }
        for account in &store.accounts {
            if let Auth::Key(var) = &account.service.auth
                && let Some(raw) = ral_core::host::var(var)
            {
                scrub.insert(var.clone());
                if let Some(key) = Secret::key(&raw) {
                    store
                        .environment
                        .insert(addressed(&account.service), key.clone());
                    account.access.layers().environment = Some(Credential::of(Kind::Key(key)));
                }
            }
        }
        // Also what the configuration no longer declares.
        if let Some(handed) = ral_core::host::var(HANDED) {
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
        store
    }

    /// The key-bearing accounts, built in and `declared`, none with a saved key yet.
    pub fn of(declared: &[Service]) -> Self {
        let mut store = Self::default();
        store.renew(0, Some(declared), None);
        store
    }

    /// Give `command` the keys that were taken out of this process's environment.
    pub(crate) fn hand_on(&self, command: &mut std::process::Command) {
        let mut vars = BTreeSet::new();
        for account in &self.accounts {
            if let Auth::Key(var) = &account.service.auth
                && let Some(held) = &account.access.layers().environment
                && let Some(key) = held.key()
            {
                command.env(var, key.expose());
                vars.insert(var.as_str());
            }
        }
        // Set even when empty: it also says that a starter came first.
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

    /// Begin a reading, which ends every one begun before: nothing can be taken on out of turn.
    pub(crate) const fn begin(&mut self) -> u64 {
        self.readings += 1;
        self.readings
    }

    /// Use `id`'s saved credential no more, nor a declared service at all, unless a reading begun
    /// after this finds it. The store that had it is to be written before.
    pub(crate) fn suspend(&self, id: &str) {
        let Some(account) = self.accounts.iter().find(|a| a.id.as_str() == id) else {
            return;
        };
        let mut layers = account.access.layers();
        if identity::built_in(&account.service.name).is_some() {
            layers.saved = None;
        } else {
            *layers = CredentialSlots::default();
        }
        layers.since = self.readings + 1;
    }

    /// Take on the `declared` services and the sign-ins; of `None`, not read, the accounts stay.
    /// An account that stays, on the same service, keeps its [`AccountCredentials`], so that a running
    /// provider sees the change; one that left holds nothing.
    pub(crate) fn renew(
        &mut self,
        reading: u64,
        declared: Option<&[Service]>,
        logins: Option<Vec<CredentialHandle>>,
    ) {
        if reading != self.readings {
            return;
        }
        let (mut signed_in, mut keyed): (Vec<_>, Vec<_>) = std::mem::take(&mut self.accounts)
            .into_iter()
            .partition(|account| matches!(account.service.auth, Auth::OAuth(_)));
        if let Some(mut logins) = logins {
            logins.retain(|login| !login.is_retired());
            logins.sort_by_cached_key(|login| {
                let token = login.snapshot();
                (token.login(), token.handle(), oauth::to_account(&token).id)
            });
            let fresh = logins
                .iter()
                .map(|login| oauth::to_account(&login.snapshot()));
            signed_in = succeed(signed_in, fresh);
            for (account, login) in signed_in.iter().zip(logins) {
                let mut layers = account.access.layers();
                if reading >= layers.since {
                    (layers.saved).get_or_insert_with(|| Credential::of(Kind::SignIn(login)));
                }
            }
        }
        if let Some(declared) = declared {
            let services = identity::key_services().chain(declared.iter().cloned());
            keyed = succeed(keyed, services.map(Account::of_service));
            for account in &keyed {
                let mut layers = account.access.layers();
                if reading < layers.since {
                    continue;
                }
                if let Some(key) = self.environment.get(&addressed(&account.service)) {
                    let key = || Credential::of(Kind::Key(key.clone()));
                    (layers.environment).get_or_insert_with(key);
                }
                if account.service.key_optional {
                    (layers.unkeyed).get_or_insert_with(|| Credential::of(Kind::Keyless));
                }
            }
        }
        let first_declared = keyed.len().min(identity::key_services().count());
        keyed.splice(first_declared..first_declared, signed_in);
        self.accounts = keyed;
    }

    /// Take on the `key` that the vault has for `service`; `false` if a later reading has begun.
    pub(crate) fn keep(&self, reading: u64, service: &Service, key: Option<Secret>) -> bool {
        let latest = reading == self.readings;
        if latest && let Some(account) = self.accounts.iter().find(|a| a.service == *service) {
            account.hold(reading, key);
        }
        latest
    }
}

/// What a key of `service` is for.
fn addressed(service: &Service) -> (ServiceName, String) {
    (service.name.clone(), service.endpoint.clone())
}

/// `fresh`, each with the [`AccountCredentials`] that it had among those `held`, where the rest lose theirs.
fn succeed(mut held: Vec<Account>, fresh: impl Iterator<Item = Account>) -> Vec<Account> {
    let seated = fresh
        .map(|mut account| {
            let stays = (held.iter())
                .position(|held| held.id == account.id && held.service == account.service);
            if let Some(at) = stays {
                account.access = held.swap_remove(at).access;
            }
            account
        })
        .collect();
    held.iter().for_each(Account::withdraw);
    seated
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
    use identity::{AccountId, Login};
    use ral_core::own::{OwnDir, TestDir};
    use ral_core::process::{CancelCause, SessionScope};

    // `resolve_and_scrub` is tested in `tests/integration/credentials.rs`: it
    // changes the process's environment, which no library test may share.

    /// An API key from the environment.
    fn keyed(account: Account) -> Account {
        account.access.layers().environment = Some(Credential::of(Kind::Key("from-env".into())));
        account
    }

    /// The secret a request by `account` would send.
    fn sent(account: &Account) -> Option<String> {
        let held = account.credential()?;
        let (_, secret) = held.auth_data(&account.service.endpoint).unwrap();
        Some(secret.expose().to_owned())
    }

    fn login_cell(account: &Account) -> CredentialHandle {
        account.credential().unwrap().sign_in().unwrap().clone()
    }

    impl Account {
        pub(crate) fn save(&self, key: Secret) {
            self.hold(u64::MAX, Some(key));
        }

        fn forget(&self) {
            self.hold(u64::MAX, None);
        }
    }

    impl CredentialStore {
        /// Know `account`, and what it holds.
        pub(crate) fn declare(&mut self, account: Account) {
            self.accounts.push(account);
        }

        /// Read `declared` and the sign-ins of `state` anew.
        fn read(&mut self, declared: &[Service], logins: Vec<CredentialHandle>) -> u64 {
            let reading = self.begin();
            self.renew(reading, Some(declared), Some(logins));
            reading
        }
    }

    fn known<'a>(store: &'a CredentialStore, id: &str) -> &'a Account {
        store.known().find(|a| a.id.as_str() == id).unwrap()
    }

    #[test]
    fn a_reading_begun_before_another_changes_nothing() {
        let service = Account::declared("local").service;
        let mut store = CredentialStore::of(&[]);
        let openrouter = known(&store, "openrouter").clone();
        let stale = store.begin();
        assert!(store.keep(stale, &openrouter.service, Some("sk-first".into())));
        // Which says nothing of the others that it reads.
        store.suspend("openrouter");
        let deepseek = known(&store, "deepseek").clone();
        for account in [&openrouter, &deepseek] {
            assert!(store.keep(stale, &account.service, Some("sk-first".into())));
        }
        assert_eq!(
            [sent(&openrouter), sent(&deepseek)],
            [None, Some("sk-first".into())]
        );
        store.begin();
        assert!(!store.keep(stale, &deepseek.service, Some("sk-stale".into())));
        assert_eq!(sent(&deepseek).as_deref(), Some("sk-first"));
        store.renew(stale, Some(&[service]), Some(Vec::new()));
        assert_eq!(sent(&openrouter), None);
        assert!(store.known().eq(CredentialStore::of(&[]).known()));
        let latest = store.begin();
        assert!(store.keep(latest, &openrouter.service, Some("sk-next".into())));
        assert_eq!(sent(&openrouter).as_deref(), Some("sk-next"));
    }

    #[test]
    fn a_new_reading_reaches_every_copy_of_an_account_and_keeps_what_says_the_same() {
        let local = [Account::declared("local").service];
        let mut store = CredentialStore::of(&local);
        let [held, endpoint] = ["openrouter", "local"].map(|id| known(&store, id).clone());
        let signer = |account: &Account| account.credential().unwrap().signer.clone();
        let mut read = |declared: &[Service], key: Option<&str>| {
            let reading = store.read(declared, Vec::new());
            for account in [&held, &endpoint] {
                // Unread, a key stays.
                if let Some(key) = key {
                    store.keep(reading, &account.service, Some(key.into()));
                }
            }
        };
        read(&local, Some("sk-first"));
        let first = signer(&held);
        read(&local, Some("sk-first"));
        assert_eq!(signer(&held), first);
        read(&local, None);
        assert_eq!(signer(&held), first);
        read(&local, Some("sk-next"));
        assert_eq!(sent(&held).as_deref(), Some("sk-next"));
        assert_ne!(signer(&held), first);
        read(&[], Some("sk-next"));
        assert!(endpoint.credential().is_none());
    }

    #[test]
    fn a_suspended_endpoint_is_asked_nothing_until_it_is_found_declared() {
        let service = Account::declared("local").service;
        for (environment, then) in [(None, NO_AUTH_PLACEHOLDER), (Some("from-env"), "from-env")] {
            for declared in [&[][..], std::slice::from_ref(&service)] {
                let mut store = CredentialStore::default();
                if let Some(key) = environment {
                    (store.environment).insert(addressed(&service), key.into());
                }
                store.read(std::slice::from_ref(&service), Vec::new());
                let held = known(&store, "local").clone();
                assert_eq!(sent(&held).as_deref(), Some(then));
                held.save("sk-saved".into());
                store.suspend("local");
                assert_eq!(sent(&held), None);
                store.read(declared, Vec::new());
                assert_eq!(sent(&held).as_deref(), declared.first().map(|_| then));
            }
        }
    }

    #[test]
    fn the_environments_key_stays_with_the_address_that_it_was_read_for() {
        let service = Account::declared("local").service;
        let mut moved = service.clone();
        moved.endpoint.push_str("v2/");
        let mut store = CredentialStore::of(std::slice::from_ref(&service));
        let held = known(&store, "local").clone();
        (store.environment).insert(addressed(&service), "from-env".into());
        for (declared, key) in [
            (&[service.clone()][..], Some("from-env")),
            (&[], None),
            (&[moved], Some(NO_AUTH_PLACEHOLDER)),
            (&[service], Some("from-env")),
        ] {
            store.read(declared, Vec::new());
            let now = store.known().find(|a| a.id == held.id).and_then(sent);
            assert_eq!(now.as_deref(), key);
        }
        assert_eq!(sent(&held), None);
    }

    /// What the old address listed and held says nothing of the new one.
    #[test]
    fn a_service_declared_at_another_address_gets_a_fresh_credential() {
        let service = Account::declared("local").service;
        let mut moved = service.clone();
        moved.endpoint.push_str("v2/");
        let mut store = CredentialStore::default();
        (store.environment).insert(addressed(&service), "from-env".into());
        let mut credential = |service: &Service| {
            store.read(std::slice::from_ref(service), Vec::new());
            let account = store.known().find(|a| a.service == *service);
            account.and_then(Account::credential).unwrap()
        };
        let first = credential(&service);
        assert!(Arc::ptr_eq(&first, &credential(&service)));
        assert!(!Arc::ptr_eq(&first, &credential(&moved)));
    }

    /// The `authorization` of the request `peer` heard next, and its body, which names the signer.
    fn bearer(engine: &Pool, peer: &mut Peer) -> (String, String) {
        let request = engine.block_on(peer.request());
        let mut lines = request.head.lines();
        let value = lines.find_map(|line| line.strip_prefix("authorization: bearer "));
        (value.expect("a bearer").to_owned(), request.body)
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
                let (sent, body) = bearer(&engine, &mut peer);
                assert_eq!(sent, first);
                if let Some(next) = next {
                    let (sent, other) = bearer(&engine, &mut peer);
                    assert_eq!(sent, next);
                    assert_eq!(body == other, first == next, "made for each signer");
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
                "sk-live-0123",
                r#"{"k": "C:\\sk-live-0123"}"#,
                r#"{"k": "C:\\[redacted]"}"#,
            ),
            (
                "sk/live/0123",
                r#"{"k": "sk\/live\/0123"}"#,
                r#"{"k": "[redacted]"}"#,
            ),
            (
                "sk-live-0123",
                r#"{"k": "\u0073k-live-\u00301\u00323"}"#,
                r#"{"k": "[redacted]"}"#,
            ),
        ] {
            assert_eq!(redacted(text, &[&secret.into()]), told, "{text}");
        }
    }

    #[test]
    fn the_environment_outranks_the_vault() {
        let account = keyed(Account::built_in("anthropic"));
        account.save("from-vault".into());
        assert_eq!(sent(&account).as_deref(), Some("from-env"));
        let [env, vault] = ["-env", "ault"].map(|tail| Some(tail.to_owned()));
        assert_eq!(account.tails(), (env.clone(), vault));
        account.forget();
        assert_eq!(sent(&account).as_deref(), Some("from-env"));
        assert_eq!(account.tails(), (env, None));
    }

    /// The cell a live provider holds sees the refresh; a sibling on the same
    /// email does not. One signed out is dropped.
    #[test]
    fn signing_in_again_updates_that_accounts_shared_cell_and_handle() {
        let state = OwnDir::for_test("credentials").unwrap();
        let mut store = CredentialStore::default();
        let sign_in = |id, email| oauth::commit_for_test(&state, &token(Login::Chatgpt, id, email));
        let logins = vec![
            sign_in("personal", None),
            sign_in("team", Some("alex@work")),
        ];
        store.read(&[], logins.clone());
        let [personal, team] = ["personal", "team"].map(|issued| {
            let id = Account::login(Login::Chatgpt, issued, "").id;
            known(&store, id.as_str()).clone()
        });
        let cells = [&personal, &team].map(login_cell);
        assert!(!cells[0].shares_owner(&cells[1]));
        let fresh = OAuthToken {
            access_token: "fresh".into(),
            ..token(Login::Chatgpt, "personal", Some("alex@work"))
        };
        oauth::commit_for_test(&state, &fresh);
        store.read(&[], logins.clone());
        let again = known(&store, personal.id.as_str());
        assert!(Arc::ptr_eq(&again.access, &personal.access));
        assert_eq!(
            (&*personal.handle, &*again.handle),
            ("personal", "alex@work")
        );
        let held = cells.map(|cell| cell.snapshot().access_token);
        assert_eq!(held, ["fresh", "at"].map(Secret::from));

        // One wrongly told to be gone is found again, and by whoever had it.
        store.suspend(personal.id.as_str());
        assert!(personal.credential().is_none());
        let reading = store.begin();
        store.renew(reading, Some(&[]), None);
        store.renew(reading, None, Some(logins.clone()));
        assert!(personal.is_available());

        oauth::remove_at(&state, personal.id.as_str()).unwrap();
        store.read(&[], logins);
        assert!(store.known().all(|account| account.id != personal.id));
        assert!(personal.credential().is_none());
        assert!(store.known().any(|account| account.id == team.id));
    }

    #[test]
    fn accounts_sort_by_kind_then_service_handle_and_id() {
        let state = OwnDir::for_test("credentials").unwrap();
        let declared = Account::declared("local-llama");
        let mut logins = Vec::new();
        let mut expected: Vec<_> = identity::key_services()
            .map(|service| AccountId::of_service(&service.name))
            .collect();
        for login in Login::ALL {
            for issued in ["c", "b", "a"] {
                let handle = if issued == "c" {
                    "first@work"
                } else {
                    "same@work"
                };
                let token = token(login, issued, Some(handle));
                logins.push(oauth::commit_for_test(&state, &token));
            }
            let id = |issued| Account::login(login, issued, "").id;
            expected.extend(["c", "a", "b"].map(id));
        }
        expected.push(declared.id);
        let mut store = CredentialStore::default();
        let reading = store.read(std::slice::from_ref(&declared.service), logins);
        // Those not read stay, in their order.
        store.renew(reading, None, None);
        store.renew(reading, Some(&[declared.service]), None);
        let ids: Vec<_> = store.known().map(|a| a.id.clone()).collect();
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
