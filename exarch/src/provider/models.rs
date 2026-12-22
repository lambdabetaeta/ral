//! Live model lists, cached with a TTL, behind a network seam.
//!
//! An account's model list is that account's to know: Anthropic, `DeepSeek` and
//! Gemini list through their own endpoints ([`native`]), other API-key services
//! through genai. Signed-in accounts use their service's own catalog. A listing
//! carries each model's context window where the wire reports one. The
//! listing is the authority on which models an account serves: a model it
//! does not name is never run on that account.
//!
//! All network I/O sits behind [`ModelSource`], so tests drive the resolution
//! logic against a fake; the unit tests here take [`ModelCatalog::memo_only`],
//! and `tests/model_cache.rs` drives the disk cache and its staleness path
//! against a real `XDG_CACHE_HOME`.

use crate::provider::credential::{Credential, CredentialStore, Roster};
use crate::provider::error::body_detail;
use crate::provider::identity::{self, Account, AccountId, Login};
use crate::provider::{Admission, Submission, admit, oauth};
use genai::Client;
use genai::resolver::{AuthData, Endpoint, ProviderConfig};
use native::Native;
use ral_core::data::json::Structural;
use ral_core::own::OwnDir;
use ral_core::path::{Visibility, XdgKind};
use ral_core::sync::LockExt;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

mod native;

/// How long a cached model list stays fresh.
const TTL: Duration = Duration::from_hours(6);

const PLAN_MODELS_URL: &str = "https://api.openai.com/v1/models";

/// The cache's file in the app's cache directory.
const CACHE_FILE: &str = "models.json";

/// A model a listing names, with the context window its provider reports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    pub id: String,
    pub context_window: Option<u64>,
}

impl Listed {
    /// A model whose provider reports no window.
    pub fn bare(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            context_window: None,
        }
    }
}

/// One upstream `OpenRouter` can serve a given model through — a tag of the
/// `/model` overlay's via row, distilled from the per-model `/endpoints`
/// listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderEndpoint {
    pub provider_name: String,
    /// The full endpoint tag `provider.order` takes, variant included, e.g.
    /// `deepinfra/fp4`.
    pub tag: String,
    pub context_length: Option<u64>,
    pub quantization: Option<String>,
}

/// Why an account's model list could not be had. Says nothing of which
/// account: the caller names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListFailure {
    UnknownAccount,
    NoCredential,
    Runtime(String),
    Request(String),
    Refresh(String),
    Http {
        status: reqwest::StatusCode,
        detail: String,
    },
    Parse(String),
}

impl std::fmt::Display for ListFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownAccount => f.write_str("not a known account"),
            Self::NoCredential => f.write_str("no resolved credential"),
            Self::Runtime(e) | Self::Request(e) => f.write_str(e),
            Self::Refresh(e) => write!(f, "could not refresh the login: {e}"),
            Self::Http { status, detail } => write!(f, "OpenAI returned HTTP {status}: {detail}"),
            Self::Parse(e) => write!(f, "could not parse the model list: {e}"),
        }
    }
}

/// The seam every fetch of an account's model list goes through: live against
/// genai and `OpenRouter`'s REST API, an in-memory fake in tests.
pub trait ModelSource {
    /// `account`'s full model list.
    ///
    /// # Errors
    /// Returns `Err` saying why the fetch failed, never which account.
    fn list(&self, account: &AccountId) -> Result<Vec<Listed>, ListFailure>;

    /// The upstream serving providers `OpenRouter` lists for `model`. Only a
    /// routing service reaches this, so the picker calls it for nothing else.
    ///
    /// # Errors
    /// Returns `Err` with a message describing why the fetch failed.
    fn endpoints(&self, model: &str) -> Result<Vec<ProviderEndpoint>, String>;
}

/// The live source over the in-memory credentials.
///
/// `Clone` is cheap, which is what lets the picker hand a copy to a
/// background fetch thread without sharing the catalog's caches.
#[derive(Clone)]
pub struct LiveSource {
    roster: Roster,
    /// One client for every account's listing call — the endpoint and key ride
    /// the per-call `ProviderConfig`.
    client: Client,
}

impl LiveSource {
    /// # Panics
    /// Never: `with_reqwest` supplies the client, so genai's `build()` cannot fail.
    pub fn new(store: &CredentialStore) -> Self {
        Self {
            roster: store.roster(),
            client: Client::builder()
                .with_reqwest(crate::provider::tls::client())
                .build()
                .expect("with_reqwest supplies the client, so build() cannot fail"),
        }
    }
}

/// A runtime for one blocking listing call — listing happens a handful of
/// times a session, so a runtime per call beats holding one open. `what` names
/// the caller in the build-failure message.
pub(super) fn blocking_runtime(what: &str) -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("build {what} runtime: {e}"))
}

impl ModelSource for LiveSource {
    fn list(&self, id: &AccountId) -> Result<Vec<Listed>, ListFailure> {
        self.list_admitted(id, None)
    }

    fn endpoints(&self, model: &str) -> Result<Vec<ProviderEndpoint>, String> {
        self.endpoints_admitted(model, None)
    }
}

impl LiveSource {
    pub(super) fn list_admitted(
        &self,
        id: &AccountId,
        admission: Option<&Admission>,
    ) -> Result<Vec<Listed>, ListFailure> {
        let account = self.roster.account(id).ok_or(ListFailure::UnknownAccount)?;
        let credential = self
            .roster
            .credential(id)
            .ok_or(ListFailure::NoCredential)?;
        match credential {
            Credential::ApiKey(key) => self.list_api_key(account, key, admission),
            Credential::OAuth(cell) => self.list_login(account, cell, admission),
        }
    }

    pub(super) fn endpoints_admitted(
        &self,
        model: &str,
        admission: Option<&Admission>,
    ) -> Result<Vec<ProviderEndpoint>, String> {
        let url = format!("https://openrouter.ai/api/v1/models/{model}/endpoints");
        let key = self
            .roster
            .accounts()
            .find(|account| account.service.routes)
            .and_then(|account| match self.roster.credential(&account.id) {
                Some(Credential::ApiKey(key)) => Some(key.clone()),
                _ => None,
            });
        let runtime = blocking_runtime("endpoints")?;
        runtime.block_on(async {
            let mut request = crate::provider::tls::client().get(&url);
            if let Some(key) = key {
                request = request.bearer_auth(key);
            }
            admit(admission, Submission::Catalog).map_err(|why| why.describe())?;
            let response = request
                .send()
                .await
                .map_err(|e| format!("list providers for {model}: {e}"))?;
            let status = response.status();
            if !status.is_success() {
                return Err(format!("list providers for {model}: HTTP {status}"));
            }
            let body: EndpointsResponse = response
                .json()
                .await
                .map_err(|e| format!("parse providers for {model}: {e}"))?;
            Ok(body
                .data
                .endpoints
                .into_iter()
                .filter_map(ProviderEndpoint::from_wire)
                .collect())
        })
    }

    fn list_api_key(
        &self,
        account: &Account,
        key: &str,
        admission: Option<&Admission>,
    ) -> Result<Vec<Listed>, ListFailure> {
        let runtime = blocking_runtime("listing").map_err(ListFailure::Runtime)?;
        match Native::of(account.service.model_protocol.default_adapter()) {
            Some(native) => runtime
                .block_on(native.list(account, key, admission))
                .map_err(ListFailure::Request),
            None => runtime.block_on(self.list_genai(account, key, admission)),
        }
    }

    /// Endpoint and key passed explicitly, so a catalog request never leans on
    /// the client's auth resolver. Both come from the account's service, so a
    /// declared endpoint lists exactly as a built-in one does.
    async fn list_genai(
        &self,
        account: &Account,
        key: &str,
        admission: Option<&Admission>,
    ) -> Result<Vec<Listed>, ListFailure> {
        let provider_config = ProviderConfig {
            endpoint: account.service.endpoint.clone().map(Endpoint::from_owned),
            auth: Some(AuthData::from_single(key.to_owned())),
        };
        admit(admission, Submission::Catalog)
            .map_err(|why| ListFailure::Request(why.describe()))?;
        self.client
            .all_model_names(
                account.service.model_protocol.default_adapter(),
                provider_config,
            )
            .await
            .map(|names| names.into_iter().map(Listed::bare).collect())
            .map_err(|e| ListFailure::Request(e.to_string()))
    }

    /// Catalog authentication uses the same credential owner as inference.
    fn list_login(
        &self,
        account: &Account,
        cell: &oauth::CredentialHandle,
        admission: Option<&Admission>,
    ) -> Result<Vec<Listed>, ListFailure> {
        let runtime = blocking_runtime("subscription model-list").map_err(ListFailure::Runtime)?;
        runtime.block_on(async {
            cell.prepare(admission)
                .await
                .map_err(|cause| ListFailure::Refresh(cause.describe()))?;
            let token = cell.snapshot();
            match token.login() {
                Login::Chatgpt => {
                    plan_models(
                        crate::provider::tls::client()
                            .get(PLAN_MODELS_URL)
                            .bearer_auth(&token.access_token),
                        admission,
                    )
                    .await
                }
                Login::Codex => {
                    let request = token.request_headers("application/json").into_iter().fold(
                        crate::provider::tls::client().get(oauth::codex::models_url()),
                        |request, (key, value)| request.header(key, value),
                    );
                    plan_models(request, admission).await
                }
                Login::Grok => {
                    self.list_genai(account, &token.access_token, admission)
                        .await
                }
            }
        })
    }
}

async fn plan_models(
    request: reqwest::RequestBuilder,
    admission: Option<&Admission>,
) -> Result<Vec<Listed>, ListFailure> {
    admit(admission, Submission::Catalog).map_err(|why| ListFailure::Request(why.describe()))?;
    let response = request
        .send()
        .await
        .map_err(|e| ListFailure::Request(e.to_string()))?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(ListFailure::Http {
            status,
            detail: body_detail(&body),
        });
    }
    let body: PlanModels = response
        .json()
        .await
        .map_err(|e| ListFailure::Parse(e.to_string()))?;
    Ok(body.listed())
}

#[derive(Deserialize)]
struct PlanModels {
    models: Vec<PlanModel>,
}

#[derive(Deserialize)]
struct PlanModel {
    slug: String,
    /// `"list"` is what the picker may show; absent reads as listed.
    #[serde(default = "listed")]
    visibility: String,
    #[serde(default)]
    context_window: Option<u64>,
}

fn listed() -> String {
    "list".to_string()
}

impl PlanModels {
    /// The pickable models, in server order.
    fn listed(self) -> Vec<Listed> {
        self.models
            .into_iter()
            .filter(|model| model.visibility == "list")
            .map(|model| Listed {
                id: model.slug,
                context_window: model.context_window.filter(|&n| n > 0),
            })
            .collect()
    }
}

/// `OpenRouter`'s `/endpoints` envelope; only the fields the picker shows are
/// read, and the rest of each entry (pricing, uptime, latency) ignored.
#[derive(Deserialize)]
struct EndpointsResponse {
    data: EndpointsData,
}

#[derive(Deserialize)]
struct EndpointsData {
    #[serde(default)]
    endpoints: Vec<EndpointWire>,
}

#[derive(Deserialize)]
struct EndpointWire {
    #[serde(default)]
    provider_name: String,
    /// `provider/variant`, e.g. `"deepinfra/fp4"`.
    #[serde(default)]
    tag: String,
    context_length: Option<u64>,
    quantization: Option<String>,
}

impl ProviderEndpoint {
    /// `None` for an endpoint without a tag: `provider.order` cannot name it,
    /// so it is no upstream.
    fn from_wire(wire: EndpointWire) -> Option<Self> {
        (!wire.tag.is_empty()).then_some(Self {
            provider_name: wire.provider_name,
            tag: wire.tag,
            context_length: wire.context_length,
            quantization: wire.quantization,
        })
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct CacheEntry {
    /// Unix seconds at fetch time, checked against [`TTL`].
    fetched_at: u64,
    models: Vec<Listed>,
}

/// The on-disk cache, JSON under the XDG cache dir.
#[derive(Serialize, Deserialize, Default)]
struct CacheFile {
    /// Keyed by [`AccountId::as_str`], so the file stays readable and outlives
    /// any change to how an account is displayed. For every account but a
    /// `ChatGPT` login the id *is* the account's own name, so an existing
    /// entry keeps resolving unchanged.
    providers: BTreeMap<String, CacheEntry>,
}

/// A [`ModelSource`] in front of the XDG-cached, TTL'd lists, plus a
/// per-process memo so an account's list is fetched at most once a session.
pub struct ModelCatalog<S: ModelSource> {
    source: S,
    /// `None` disables the disk cache; `Some` is the app's XDG cache
    /// directory, which holds [`CACHE_FILE`].
    cache: Option<OwnDir>,
    memo: BTreeMap<AccountId, Vec<Listed>>,
    /// Keyed by `OpenRouter` model id. Memo-only: serving-provider availability
    /// is volatile and the fetch cheap, so it is refetched, never persisted.
    endpoints_memo: BTreeMap<String, Vec<ProviderEndpoint>>,
}

impl<S: ModelSource> ModelCatalog<S> {
    /// A catalog persisting to `app`'s XDG cache directory, when one resolves.
    pub fn new(source: S, app: crate::app::App) -> Self {
        Self {
            source,
            cache: cache_dir(app),
            memo: BTreeMap::new(),
            endpoints_memo: BTreeMap::new(),
        }
    }

    /// A catalog with the memo alone — for tests, and any caller that must
    /// never touch a user's cache dir.
    pub fn memo_only(source: S) -> Self {
        Self {
            source,
            cache: None,
            memo: BTreeMap::new(),
            endpoints_memo: BTreeMap::new(),
        }
    }

    /// `model`'s serving providers if already fetched this session. The picker
    /// seeds from this and spawns a background fetch only on a miss.
    pub fn cached_endpoints(&self, model: &str) -> Option<Vec<ProviderEndpoint>> {
        self.endpoints_memo.get(model).cloned()
    }

    /// Fold a background fetch's result into the memo, on the main thread —
    /// [`Self::record`]'s counterpart for serving providers.
    pub fn record_endpoints(&mut self, model: &str, endpoints: Vec<ProviderEndpoint>) {
        self.endpoints_memo.insert(model.to_string(), endpoints);
    }

    /// `account`'s model names if already cached, never fetching.
    /// `Listing::open` fills from this on open and spawns a fetch only where
    /// it returns `None`.
    pub fn cached(&mut self, account: &AccountId) -> Option<Vec<String>> {
        self.cached_listing(account).map(|listed| names(&listed))
    }

    /// `account`'s full listing, windows included, if already cached: the
    /// memo, then a fresh disk entry. Never fetches.
    pub fn cached_listing(&mut self, account: &AccountId) -> Option<Vec<Listed>> {
        if let Some(listed) = self.memo.get(account) {
            return Some(listed.clone());
        }
        let listed = self.fresh_from_disk(account)?;
        self.memo.insert(account.clone(), listed.clone());
        Some(listed)
    }

    /// Fold a freshly-fetched list into both caches. Fetches run on background
    /// threads and land here, on the main thread, so the disk write is serial.
    pub fn record(&mut self, account: &AccountId, listed: Vec<Listed>) {
        self.write_disk(account, &listed);
        self.memo.insert(account.clone(), listed);
    }

    /// The seam, for a background thread to clone; it reports back through
    /// [`Self::record`] rather than touching the caches itself.
    pub fn source(&self) -> &S {
        &self.source
    }

    /// `None` when the cache is absent, unreadable, missing `account`, or stale.
    fn fresh_from_disk(&self, account: &AccountId) -> Option<Vec<Listed>> {
        let file = read_cache(self.cache.as_ref()?)?;
        let entry = file.providers.get(account.as_str())?;
        let age = crate::app::now_secs().saturating_sub(entry.fetched_at);
        (age < TTL.as_secs()).then(|| entry.models.clone())
    }

    /// Best-effort: a cache the process cannot write is not fatal, since the
    /// memo still serves the session.
    fn write_disk(&self, account: &AccountId, models: &[Listed]) {
        let Some(cache) = self.cache.as_ref() else {
            return;
        };
        let mut file = read_cache(cache).unwrap_or_default();
        file.providers.insert(
            account.as_str().to_string(),
            CacheEntry {
                fetched_at: crate::app::now_secs(),
                models: models.to_vec(),
            },
        );
        let _ = cache.store(CACHE_FILE, &Structural(&file), Visibility::Public);
    }
}

impl ModelCatalog<LiveSource> {
    /// List with `roster`'s credentials from now on.
    pub fn set_roster(&mut self, roster: Roster) {
        self.source.roster = roster;
    }
}

pub fn names(listed: &[Listed]) -> Vec<String> {
    listed.iter().map(|m| m.id.clone()).collect()
}

/// `account`'s listing: the catalog's cache, else one fetch made with the
/// catalog unlocked and folded back in.
///
/// # Errors
/// The fetch's own reason, when nothing is cached and the fetch fails.
pub fn listing_of<S: ModelSource + Clone>(
    catalog: &Mutex<ModelCatalog<S>>,
    account: &AccountId,
) -> Result<Vec<Listed>, ListFailure> {
    listing_with(catalog, account, ModelSource::list)
}

/// [`listing_of`] with the fetch given.
pub(super) fn listing_with<S: ModelSource + Clone>(
    catalog: &Mutex<ModelCatalog<S>>,
    account: &AccountId,
    fetch: impl FnOnce(&S, &AccountId) -> Result<Vec<Listed>, ListFailure>,
) -> Result<Vec<Listed>, ListFailure> {
    let source = {
        let mut catalog = catalog.lock_ignore_poison();
        if let Some(listed) = catalog.cached_listing(account) {
            return Ok(listed);
        }
        catalog.source().clone()
    };
    let listed = fetch(&source, account)?;
    catalog.lock_ignore_poison().record(account, listed.clone());
    Ok(listed)
}

/// `None` when no cache directory can be had (no base resolves, or the walk
/// to it fails) — the catalog then runs memo-only.
fn cache_dir(app: crate::app::App) -> Option<OwnDir> {
    app.own(XdgKind::Cache).ok()
}

fn read_cache(cache: &OwnDir) -> Option<CacheFile> {
    // A cache: an unreadable or corrupt file reads as empty, and the next
    // listing writes it afresh.
    cache
        .load(CACHE_FILE)
        .ok()
        .flatten()
        .map(|Structural(file)| file)
}

fn no_provider_error() -> String {
    "no provider available: set a provider API key (e.g. ANTHROPIC_API_KEY)".into()
}

/// Resolve a stored `AccountId` rendering against the accounts present.
///
/// `state.json`'s `provider`, or a wire selection. No name arm, ever: a
/// rendering is compared only against other renderings, never parsed, so a
/// stale selection is lost rather than landing on a same-named stranger.
pub fn resolve_account(id: &str, available: &[Account]) -> Option<Account> {
    available
        .iter()
        .find(|account| account.id.as_str() == id)
        .cloned()
}

/// Resolve a `--model` name to the one available account whose listing
/// names it.
///
/// # Errors
/// Returns `Err` if no account is available, if none lists `name` — naming
/// those whose listing could not be had — or if several do, since a choice
/// among credentials is the user's to make, as `remedy` says how.
pub fn resolve_model_provider(
    name: &str,
    available: &[Account],
    mut listing: impl FnMut(&Account) -> Result<Vec<Listed>, ListFailure>,
    remedy: &str,
) -> Result<Account, String> {
    if available.is_empty() {
        return Err(no_provider_error());
    }
    let label = |account: &Account| identity::label(account, available);
    let listings: Vec<_> = available
        .iter()
        .map(|account| (account, listing(account)))
        .collect();
    let serving: Vec<&Account> = listings
        .iter()
        .filter(|(_, listed)| {
            listed
                .as_ref()
                .is_ok_and(|models| models.iter().any(|m| m.id == name))
        })
        .map(|(account, _)| *account)
        .collect();
    match serving.as_slice() {
        [one] => Ok((*one).clone()),
        [] => {
            let unlisted: Vec<String> = listings
                .iter()
                .filter_map(|(account, listed)| {
                    let why = listed.as_ref().err()?;
                    Some(format!("{} ({why})", label(account)))
                })
                .collect();
            let unlisted = if unlisted.is_empty() {
                String::new()
            } else {
                format!("; could not list the models of {}", unlisted.join(", "))
            };
            Err(format!(
                "model '{name}' is not listed by any available account ({}){unlisted}",
                identity::roster(available)
            ))
        }
        many => Err(format!(
            "model '{name}' is listed by more than one available account ({}): {remedy}",
            many.iter()
                .map(|account| label(account))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// Resolve an explicit `--provider` name: an account id, then a label as
/// `exarch accounts` prints it, then a service name, then a handle.
///
/// That is the order a human is likely to type, and the order that lets a bare
/// service name still mean something once it names several `ChatGPT` accounts.
///
/// # Errors
/// Returns `Err` if no account is available, if `name` answers to none, or
/// if it answers to more than one — naming the candidates rather than
/// guessing among them.
pub fn resolve_pinned_provider(name: &str, available: &[Account]) -> Result<Account, String> {
    if available.is_empty() {
        return Err(no_provider_error());
    }
    if let Some(account) = available.iter().find(|account| account.id.as_str() == name) {
        return Ok(account.clone());
    }
    if let Some(account) = available
        .iter()
        .find(|account| identity::label(account, available) == name)
    {
        return Ok(account.clone());
    }
    let by_service: Vec<&Account> = available
        .iter()
        .filter(|account| account.service.name.as_str() == name)
        .collect();
    let candidates = if by_service.is_empty() {
        available
            .iter()
            .filter(|account| account.handle == name)
            .collect::<Vec<_>>()
    } else {
        by_service
    };
    match candidates.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(format!(
            "provider '{name}' is not available; pass one of these exactly as shown: {}; \
             or set its API key",
            identity::roster(available)
        )),
        many => Err(format!(
            "'{name}' names {} signed-in accounts ({}): pass the account id instead \
             (`--provider <id>`) to say which",
            many.len(),
            many.iter()
                .map(|account| identity::label(account, available))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::fixture::{self, Peer, client, token};
    use serde_json::json;
    use std::cell::RefCell;

    /// Lists one model, named for the account, and logs who asked.
    struct Naming(RefCell<Vec<AccountId>>);

    impl ModelSource for &Naming {
        fn list(&self, account: &AccountId) -> Result<Vec<Listed>, ListFailure> {
            self.0.borrow_mut().push(account.clone());
            if account == &Account::built_in("deepseek").id {
                return Err(ListFailure::NoCredential);
            }
            Ok(vec![Listed::bare(account.as_str())])
        }

        fn endpoints(&self, _: &str) -> Result<Vec<ProviderEndpoint>, String> {
            unreachable!("only listings are asked for")
        }
    }

    #[test]
    fn a_listing_is_fetched_once_per_account_and_a_failure_is_not_kept() {
        let source = Naming(RefCell::default());
        let catalog = Mutex::new(ModelCatalog::memo_only(&source));
        let accounts = [
            Account::login(Login::Chatgpt, "a", "same@work").id,
            Account::login(Login::Chatgpt, "b", "same@work").id,
            Account::login(Login::Codex, "a", "same@work").id,
        ];
        for _ in 0..2 {
            for id in &accounts {
                assert_eq!(
                    listing_of(&catalog, id),
                    Ok(vec![Listed::bare(id.as_str())])
                );
            }
        }
        assert_eq!(*source.0.borrow(), accounts);
        let refused = Account::built_in("deepseek").id;
        assert_eq!(
            listing_of(&catalog, &refused),
            Err(ListFailure::NoCredential)
        );
        assert_eq!(catalog.lock_ignore_poison().cached_listing(&refused), None);
    }

    /// An endpoint without a tag is no upstream: no via could name it.
    #[test]
    fn a_tagless_endpoint_is_not_listed() {
        for (wire, tag) in [
            (json!({"provider_name": "p"}), None),
            (json!({"provider_name": "p", "tag": ""}), None),
            (json!({"provider_name": "p", "tag": "p/fp8"}), Some("p/fp8")),
        ] {
            let endpoint = ProviderEndpoint::from_wire(serde_json::from_value(wire).unwrap());
            assert_eq!(endpoint.map(|e| e.tag).as_deref(), tag);
        }
    }

    #[test]
    fn a_model_resolves_to_the_one_account_that_lists_it() {
        let accounts = [
            Account::built_in("anthropic"),
            Account::built_in("deepseek"),
            Account::login(Login::Chatgpt, "a", "alex@home"),
            Account::login(Login::Chatgpt, "b", "alex@work"),
        ];
        let resolve = |model: &str, available: &[Account]| {
            let lists = |account: &Account| match &*account.handle {
                "anthropic" => Ok(vec![Listed::bare("model-a")]),
                "deepseek" => Err(ListFailure::Request("network down".into())),
                _ => Ok(vec![Listed::bare("model-b")]),
            };
            resolve_model_provider(model, available, lists, "say which")
        };
        assert_eq!(resolve("model-a", &accounts), Ok(accounts[0].clone()));
        let shared = resolve("model-b", &accounts).unwrap_err();
        for part in ["alex@home", "alex@work", "say which"] {
            assert!(shared.contains(part), "{shared}");
        }
        // Neither the name's shape nor a sole account stands in for a listing.
        let unlisted = resolve("anthropic/model-c", &accounts[..1]).unwrap_err();
        assert!(unlisted.contains("not listed"), "{unlisted}");
        let unheard = resolve("model-c", &accounts[..2]).unwrap_err();
        assert!(unheard.contains("deepseek (network down)"), "{unheard}");
    }

    #[test]
    fn a_pin_names_exactly_one_available_account() {
        let twins = ["a", "b"].map(|id| Account::login(Login::Chatgpt, id, "same@work"));
        let label = identity::label(&twins[1], &twins);
        assert_eq!(
            resolve_pinned_provider(&label, &twins),
            Ok(twins[1].clone())
        );
        for (name, refusal) in [
            ("same@work", "names 2 signed-in accounts"),
            ("openai-chatgpt", "account id"),
            ("anthropic", "not available"),
            // The service's former name.
            ("chatgpt:a", "not available"),
        ] {
            let error = resolve_pinned_provider(name, &twins).unwrap_err();
            assert!(error.contains(refusal), "{error}");
            assert!(error.contains("same@work"), "{error}");
        }
    }

    #[tokio::test]
    async fn an_openai_catalogue_reads_visible_models_and_positive_windows() {
        let catalogue = json!({"models": [
            {"slug": "shown", "visibility": "list", "context_window": 128_000},
            {"slug": "default"},
            {"slug": "zero", "context_window": 0},
            {"slug": "secret", "visibility": "hidden"},
            {"slug": "secret too", "visibility": "hide", "context_window": 400_000},
        ]});
        let peer = Peer::replying([(200, catalogue)]).await;
        let listed = plan_models(client().get(&peer.url), None).await;
        let mut expected = ["shown", "default", "zero"].map(Listed::bare);
        expected[0].context_window = Some(128_000);
        assert_eq!(listed.unwrap(), expected);
    }

    #[tokio::test]
    async fn an_openai_catalogues_failure_says_whether_it_was_http_or_parsing() {
        let peer = Peer::start().await;
        peer.reply(403, r#"{"error":{"message":"catalog refused"}}"#);
        peer.reply(200, "not-json");
        let list = || plan_models(client().get(&peer.url), None);
        assert!(matches!(
            list().await.unwrap_err(),
            ListFailure::Http { status, detail }
                if status == reqwest::StatusCode::FORBIDDEN && detail.contains("catalog refused")
        ));
        assert!(matches!(list().await.unwrap_err(), ListFailure::Parse(_)));
    }

    #[tokio::test]
    async fn a_grok_sign_in_lists_from_its_service_with_its_own_token() {
        let peer = Peer::replying([
            (200, json!({"data": [{"id": "grok-model"}]})),
            (401, json!({"error": {"message": "refused"}})),
        ]);
        let mut peer = peer.await;
        let endpoint = format!("{}/v1/", peer.url);
        let listings = tokio::task::spawn_blocking(move || {
            let token = oauth::OAuthToken {
                expires_at: u64::MAX,
                ..token(Login::Grok, "subject", None)
            };
            let state = ral_core::own::OwnDir::for_test("catalog").unwrap();
            let cell = oauth::commit_for_test(&state, &token);
            let mut account = oauth::to_account(&token);
            account.service.endpoint = Some(endpoint);
            let source = LiveSource {
                roster: Roster::default(),
                client: Client::builder()
                    .with_reqwest(fixture::client())
                    .build()
                    .unwrap(),
            };
            [(); 2].map(|()| source.list_login(&account, &cell, None))
        });
        let [listed, refused] = listings.await.unwrap();
        assert_eq!(listed.unwrap(), [Listed::bare("grok-model")]);
        assert!(matches!(refused, Err(ListFailure::Request(_))));
        let head = peer.request().await.head;
        assert!(head.starts_with("get /v1/models http/1.1\r\n"));
        assert!(head.contains("authorization: bearer at"));
    }
}
