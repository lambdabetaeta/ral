//! The credentials each account authenticates with.
//!
//! A key comes from two layers, the launch environment's outranking the
//! vault's: a variable set for one run is the narrower and more deliberate
//! act. Each key variable is read once at startup and then scrubbed, so no
//! child a tool call spawns inherits a live key; the scrub is also why that
//! layer never changes afterwards. The vault, the computer's credential
//! manager ([`crate::provider::keychain`]), is read just after, and changes as
//! an accounts screen saves and forgets keys. A keyless declared endpoint
//! authenticates with [`NO_AUTH_PLACEHOLDER`].
//!
//! Signed-in accounts ([`crate::provider::oauth`]) come from the token store,
//! one account per issuer identity. They are distinct from API-key accounts:
//! a login and an `OPENAI_API_KEY` are separately selectable accounts.

use crate::provider::ProviderError;
use crate::provider::identity::{self, Account, AccountId, Auth, Login, Service};
#[cfg(test)]
use crate::provider::oauth::OAuthToken;
use crate::provider::oauth::{self, CredentialHandle};
use genai::resolver::AuthData;
use serde::Deserialize;
use std::collections::BTreeSet;
#[cfg(test)]
use std::sync::Arc;

/// The inert bearer bound to a keyless declared endpoint.
///
/// Ollama and its kin ignore `Authorization` entirely, but `genai`'s `OpenAI`
/// adapter always attaches one; `pub` so `tests/integration/credentials.rs` can name
/// it.
pub const NO_AUTH_PLACEHOLDER: &str = "no-auth";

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

/// A resolved credential — what an account's requests authenticate with.
///
/// OAuth credentials share an owner; only the OAuth transaction boundary
/// can publish or retire them. Cached providers read its current snapshot.
#[derive(Clone, Debug)]
pub enum Credential {
    ApiKey(Secret),
    OAuth(CredentialHandle),
}

impl Credential {
    /// Make ready to authenticate one request; a key always is.
    pub(super) async fn prepare(
        &self,
        cancel: &ral_core::process::Scope,
        admit: &super::Admission,
    ) -> Result<(), ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        let Self::OAuth(login) = self else {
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
        match self {
            Self::ApiKey(key) => Ok((AuthData::from_single(key.expose()), key.clone())),
            Self::OAuth(login) => login.auth_data(endpoint).map_err(ProviderError::Credential),
        }
    }
}

/// A place a running product keeps typed-in secrets.
///
/// The platform credential manager, implemented by
/// [`crate::provider::keychain::Keychain`].
pub trait SecretVault {
    fn read(&self, account: &Account) -> Option<Secret>;
}

/// Every known account, and the layers its credential is drawn from.
#[derive(Default)]
pub struct CredentialStore {
    entries: Vec<AccountEntry>,
    #[cfg(test)]
    test_state: Option<Arc<ral_core::own::TestDir>>,
}

struct AccountEntry {
    account: Account,
    auth: AccountAuth,
}

enum AccountAuth {
    Key {
        environment: Option<Secret>,
        vault: Option<Secret>,
    },
    OAuth(CredentialHandle),
    Keyless,
}

impl AccountEntry {
    fn declared(account: Account) -> Self {
        let auth = match &account.service.auth {
            Auth::Key(_) => AccountAuth::Key {
                environment: None,
                vault: None,
            },
            Auth::Keyless => AccountAuth::Keyless,
            Auth::OAuth(_) => unreachable!("logins must be admitted with their committed owner"),
        };
        Self { account, auth }
    }

    fn credential(&self) -> Option<Credential> {
        match &self.auth {
            AccountAuth::Key { environment, vault } => environment
                .as_ref()
                .or(vault.as_ref())
                .cloned()
                .map(Credential::ApiKey),
            AccountAuth::OAuth(login) => {
                (!login.is_retired()).then(|| Credential::OAuth(login.clone()))
            }
            AccountAuth::Keyless => Some(Credential::ApiKey(NO_AUTH_PLACEHOLDER.into())),
        }
    }
}

impl CredentialStore {
    /// Sweep every built-in and declared service's key variable, then scrub
    /// every one that was *present* — the malformed one too, since a value
    /// with a pasted newline is still a live secret for a child to inherit.
    /// The process is sealed first (`seal`), and each variable erased (`erase`).
    /// Signed-in accounts are folded in from the token store; a store that
    /// cannot be read warns on stderr and offers no logins.
    ///
    /// SAFETY: call this while the process is still single-threaded (before any
    /// session worker thread exists), so the env scrub races nothing.
    pub fn resolve_and_scrub(declared: Vec<Service>) -> Self {
        seal();
        let mut entries: Vec<AccountEntry> = identity::built_in_services()
            .into_iter()
            .filter(|service| !matches!(service.auth, Auth::OAuth(_)))
            .chain(declared)
            .map(|service| AccountEntry::declared(Account::of_service(service)))
            .collect();
        let mut scrub = BTreeSet::new();
        for entry in &mut entries {
            if let Auth::Key(var) = &entry.account.service.auth
                && let Some(raw) = ral_core::host::var(var)
                && let AccountAuth::Key { environment, .. } = &mut entry.auth
            {
                scrub.insert(var.clone());
                *environment = Secret::key(&raw);
            }
        }
        for var in &scrub {
            // SAFETY: single-threaded startup, per this function's contract.
            unsafe { erase(var) };
        }

        let mut store = Self {
            entries,
            #[cfg(test)]
            test_state: None,
        };
        match oauth::credentials() {
            Ok(logins) => {
                for login in logins {
                    let _ = store.add_login(&login);
                }
            }
            Err(error) => ral_core::errln!(
                "warning: no signed-in accounts were loaded, so none are offered: {error}"
            ),
        }
        store
    }

    /// What `id` authenticates with, or `None` when it is not available.
    pub fn get(&self, id: &AccountId) -> Option<Credential> {
        self.entries
            .iter()
            .find(|entry| &entry.account.id == id)
            .and_then(AccountEntry::credential)
    }

    pub fn is_available(&self, id: &AccountId) -> bool {
        self.get(id).is_some()
    }

    /// The available accounts, in [`Self::known`]'s order.
    pub fn available(&self) -> Vec<Account> {
        self.entries
            .iter()
            .filter(|entry| entry.credential().is_some())
            .map(|entry| entry.account.clone())
            .collect()
    }

    /// Every account this store knows of, available or not — an account with
    /// no key yet is precisely the one an accounts screen exists for.
    pub fn known(&self) -> impl ExactSizeIterator<Item = &Account> + Clone {
        self.entries.iter().map(|entry| &entry.account)
    }

    /// The key the launch environment supplied for `id`.
    pub fn from_environment(&self, id: &AccountId) -> Option<&Secret> {
        self.entries.iter().find_map(|entry| match &entry.auth {
            AccountAuth::Key { environment, .. } if &entry.account.id == id => environment.as_ref(),
            _ => None,
        })
    }

    /// The key the vault holds for `id`, whether or not it is in force.
    pub fn from_vault(&self, id: &AccountId) -> Option<&Secret> {
        self.entries.iter().find_map(|entry| match &entry.auth {
            AccountAuth::Key { vault, .. } if &entry.account.id == id => vault.as_ref(),
            _ => None,
        })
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
        let account = oauth::to_account(&snapshot);
        // Re-placed under its current handle: an arrival takes its spot among
        // the other logins, and a refresh that has finally learned the email
        // or plan claim moves there without disturbing its identity.
        self.entries.retain(|entry| entry.account.id != account.id);
        self.insert_login(
            snapshot.login(),
            AccountEntry {
                account: account.clone(),
                auth: AccountAuth::OAuth(login.clone()),
            },
        );
        Ok(account)
    }

    #[cfg(test)]
    fn add_oauth(&mut self, token: &OAuthToken) -> Account {
        let state = self.test_state.get_or_insert_with(|| {
            Arc::new(ral_core::own::OwnDir::for_test("credentials").unwrap())
        });
        let login = oauth::commit_for_test(state, token);
        self.add_login(&login).unwrap()
    }

    /// Know `account` from now on — a declared endpoint's arrival.
    pub fn declare(&mut self, account: Account) {
        if !self
            .entries
            .iter()
            .any(|entry| entry.account.id == account.id)
        {
            self.entries.push(AccountEntry::declared(account));
        }
    }

    /// The vault now holds `key` for a known key-bearing account.
    pub fn save_key(&mut self, id: &AccountId, key: Secret) {
        if let Some(AccountEntry {
            auth: AccountAuth::Key { vault, .. },
            ..
        }) = self
            .entries
            .iter_mut()
            .find(|entry| &entry.account.id == id)
        {
            *vault = Some(key);
        }
    }

    /// The vault no longer holds a key for `id`; the environment's, if any,
    /// is untouched.
    pub fn forget_key(&mut self, id: &AccountId) {
        if let Some(AccountEntry {
            auth: AccountAuth::Key { vault, .. },
            ..
        }) = self
            .entries
            .iter_mut()
            .find(|entry| &entry.account.id == id)
        {
            *vault = None;
        }
    }

    pub(crate) fn retire_login(&mut self, id: &AccountId) {
        if self.entries.iter().any(|entry| {
            &entry.account.id == id
                && matches!(&entry.auth, AccountAuth::OAuth(login) if login.is_retired())
        }) {
            self.retire(id);
        }
    }

    /// Drop `id` entirely: a withdrawn declaration, or a signed-out login.
    pub fn retire(&mut self, id: &AccountId) {
        self.entries.retain(|entry| &entry.account.id != id);
    }

    /// Read `vault`'s key for every account that takes one. An ordinary second
    /// call after [`Self::resolve_and_scrub`], which keeps that function's
    /// SAFETY contract its own.
    pub(crate) fn read_vault(&mut self, vault: &impl SecretVault) {
        for entry in &mut self.entries {
            if let AccountAuth::Key { vault: saved, .. } = &mut entry.auth {
                *saved = vault.read(&entry.account);
            }
        }
    }

    /// Where a login belongs among the accounts already known: after every
    /// built-in key-bearing service, in login/handle/id order, before the
    /// first declared service.
    fn insert_login(&mut self, login: Login, entry: AccountEntry) {
        let account = &entry.account;
        let pos = self
            .entries
            .iter()
            .map(|entry| &entry.account)
            .position(|other| match &other.service.auth {
                Auth::OAuth(other_login) => {
                    (*other_login, &other.handle, &other.id) > (login, &account.handle, &account.id)
                }
                _ => identity::built_in(&other.service.name).is_none(),
            })
            .unwrap_or(self.entries.len());
        self.entries.insert(pos, entry);
    }

    /// This store's available accounts and credentials as a [`Roster`].
    pub fn roster(&self) -> Roster {
        Roster {
            entries: self
                .entries
                .iter()
                .filter_map(|entry| Some((entry.account.clone(), entry.credential()?)))
                .collect(),
        }
    }
}

/// Every available account and its resolved credential, cloned out of the
/// store at one instant — the form a background thread can hold.
///
/// OAuth owners stay shared, so committed refresh and retirement are live here.
#[derive(Clone, Default)]
pub struct Roster {
    entries: Vec<(Account, Credential)>,
}

impl Roster {
    pub fn account(&self, id: &AccountId) -> Option<&Account> {
        self.entries
            .iter()
            .find(|(account, _)| &account.id == id)
            .map(|(account, _)| account)
    }

    pub fn credential(&self, id: &AccountId) -> Option<&Credential> {
        self.entries
            .iter()
            .find(|(account, _)| &account.id == id)
            .map(|(_, credential)| credential)
    }

    /// The one place a label naming an account in an error has the full set to
    /// disambiguate against.
    pub fn label(&self, account: &Account) -> String {
        identity::label(account, &self.accounts().cloned().collect::<Vec<_>>())
    }

    pub fn accounts(&self) -> impl ExactSizeIterator<Item = &Account> + Clone {
        self.entries.iter().map(|(account, _)| account)
    }
}

/// Make this process non-dumpable, so its `/proc/<pid>/{environ,mem,maps}`
/// belong to root and no same-uid process, itself included, can read the keys
/// it holds. `execve` restores dumpability, so children are unaffected.
#[cfg(target_os = "linux")]
fn seal() {
    // SAFETY: changes only this process's dumpable flag.
    let rc = unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) };
    debug_assert_eq!(rc, 0, "PR_SET_DUMPABLE is infallible with valid arguments");
}

#[cfg(not(target_os = "linux"))]
fn seal() {}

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
    use crate::provider::Admission;
    use crate::provider::fixture::{self, token};
    use genai::adapter::AdapterKind;
    use identity::{Login, ServiceName};
    use ral_core::own::{OwnDir, TestDir};
    use ral_core::process::{CancelCause, SessionScope};

    // `resolve_and_scrub` is tested in `tests/integration/credentials.rs`: it
    // changes the process's environment, which no library test may share.

    fn keyless(name: &str) -> Account {
        let service = Service::declared(
            ServiceName::declared(name).unwrap(),
            &format!("http://{name}/v1/"),
            AdapterKind::OpenAI,
            Auth::Keyless,
        );
        Account::of_service(service.unwrap())
    }

    /// An API key from the environment.
    fn keyed(account: Account) -> AccountEntry {
        AccountEntry {
            account,
            auth: AccountAuth::Key {
                environment: Some("from-env".into()),
                vault: None,
            },
        }
    }

    fn store(entries: Vec<AccountEntry>) -> CredentialStore {
        CredentialStore {
            entries,
            ..CredentialStore::default()
        }
    }

    fn api_key(store: &CredentialStore, id: &AccountId) -> Option<String> {
        match store.get(id)? {
            Credential::ApiKey(key) => Some(key.expose().to_owned()),
            Credential::OAuth(_) => None,
        }
    }

    fn login_cell(store: &CredentialStore, id: &AccountId) -> CredentialHandle {
        match store.get(id) {
            Some(Credential::OAuth(cell)) => cell,
            _ => panic!("{id:?} is no sign-in"),
        }
    }

    /// Answers for every account, though it holds keys alone.
    struct StickyVault;

    impl SecretVault for StickyVault {
        fn read(&self, _: &Account) -> Option<Secret> {
            Some("from-vault".into())
        }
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
            format!("{:?}", Credential::ApiKey("the-key".into())),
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
        let account = Account::built_in("anthropic");
        let mut store = store(vec![keyed(account.clone())]);
        store.read_vault(&StickyVault);
        assert_eq!(api_key(&store, &account.id).as_deref(), Some("from-env"));
        assert_eq!(
            store.from_environment(&account.id).map(Secret::expose),
            Some("from-env")
        );
        assert_eq!(
            store.from_vault(&account.id).map(Secret::expose),
            Some("from-vault")
        );
        store.forget_key(&account.id);
        assert_eq!(api_key(&store, &account.id).as_deref(), Some("from-env"));
    }

    #[test]
    fn a_vault_answers_for_neither_a_keyless_endpoint_nor_a_sign_in() {
        let mut store = CredentialStore::default();
        let ollama = keyless("ollama");
        store.declare(ollama.clone());
        store.save_key(&ollama.id, "ignored".into());
        let login = store.add_oauth(&token(Login::Codex, "a", None));
        store.read_vault(&StickyVault);
        let placeholder = Some(NO_AUTH_PLACEHOLDER);
        assert_eq!(api_key(&store, &ollama.id).as_deref(), placeholder);
        login_cell(&store, &login.id);
        for id in [&ollama.id, &login.id] {
            assert_eq!(store.from_vault(id), None);
        }
    }

    #[test]
    fn retiring_and_redeclaring_an_account_drops_its_key() {
        let account = Account::declared("house-llm");
        let mut store = CredentialStore::default();
        store.declare(account.clone());
        store.save_key(&account.id, "saved".into());
        store.declare(account.clone());
        assert!(store.known().eq([&account]));
        assert_eq!(store.from_vault(&account.id), Some(&"saved".into()));

        let roster = store.roster();
        store.retire(&account.id);
        assert_eq!(store.known().len(), 0);
        store.declare(account.clone());
        assert!(store.get(&account.id).is_none());
        assert!(matches!(
            roster.credential(&account.id),
            Some(Credential::ApiKey(key)) if key.expose() == "saved"
        ));
    }

    /// The cell a live provider holds sees the refresh; a sibling on the same
    /// email does not.
    #[test]
    fn signing_in_again_updates_that_accounts_shared_cell_and_handle() {
        let mut store = CredentialStore::default();
        let personal = store.add_oauth(&token(Login::Chatgpt, "personal", None));
        let team = store.add_oauth(&token(Login::Chatgpt, "team", Some("alex@work")));
        let cells = [&personal, &team].map(|account| login_cell(&store, &account.id));
        assert!(!cells[0].shares_owner(&cells[1]));
        let again = store.add_oauth(&OAuthToken {
            access_token: "fresh".into(),
            ..token(Login::Chatgpt, "personal", Some("alex@work"))
        });
        assert_eq!(again.id, personal.id);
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
        let [key, declared] = [Account::built_in("anthropic"), keyless("local-llama")];
        let mut store = store(vec![
            keyed(key.clone()),
            AccountEntry::declared(declared.clone()),
        ]);
        let mut expected = vec![key.id];
        for login in Login::ALL {
            for issued in ["c", "b", "a"] {
                let handle = if issued == "c" {
                    "first@work"
                } else {
                    "same@work"
                };
                store.add_oauth(&token(login, issued, Some(handle)));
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
            let credential = Credential::OAuth(commit("old"));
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
    async fn stale_login(name: &'static str) -> (TestDir, Credential) {
        let state = OwnDir::for_test(name).unwrap();
        let store = (*state).clone();
        let stale = fixture::token(Login::Grok, "subject", None);
        let commit = move || oauth::commit_for_test(&store, &stale);
        let handle = tokio::task::spawn_blocking(commit).await.unwrap();
        (state, Credential::OAuth(handle))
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
