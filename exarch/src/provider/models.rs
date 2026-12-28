//! Live model lists fetched through [`ModelSource`] and cached with a TTL.
//!
//! An account's model list is that account's to know: a key and a Grok sign-in
//! list from their service's address ([`native`]), the `ChatGPT` and Codex
//! sign-ins from their plan's catalog. A listing carries each model's context
//! window when the response reports one. The listing is the authority on which
//! models an account serves: a model it does not name is never run on that
//! account. It is kept on the credential that was told it.
//!
//! All network I/O sits behind [`ModelSource`], so tests drive the resolution
//! logic against a fake; the unit tests here take [`ModelCatalog::memo_only`],
//! and `tests/model_cache.rs` drives the disk cache and its staleness path
//! against a real `XDG_STATE_HOME`.

use crate::provider::credential::{Credential, Kind, NO_AUTH_PLACEHOLDER, Secret};
use crate::provider::identity::{self, Account, Login};
use crate::provider::{Admission, Pool, fetch_json, oauth};
use native::Native;
use ral_core::own::OwnDir;
use ral_core::path::{Visibility, XdgKind};
use ral_core::sync::LockExt;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod native;

/// How long a cached model list stays fresh.
const TTL: Duration = Duration::from_hours(6);

/// The cache's file in the app's state directory, which no confined agent may
/// write.
const CACHE_FILE: &str = "models.json";

/// A model a listing names, with the context window its provider reports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedModel {
    pub id: String,
    pub context_window: Option<u64>,
}

impl ListedModel {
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderEndpoint {
    pub provider_name: String,
    /// The full endpoint tag `provider.order` takes, variant included, e.g.
    /// `deepinfra/fp4`.
    pub tag: String,
    pub context_length: Option<u64>,
    pub quantization: Option<String>,
}

/// Which kept listing will do.
#[derive(Clone, Copy)]
pub enum ListingNeed<'a> {
    /// Any, while it is fresh.
    AnyFresh,
    /// One that names this model: a service, or a plan, may have gained it since.
    Containing(&'a str),
}

impl ListingNeed<'_> {
    fn accepts(self, listed: &[ListedModel]) -> bool {
        match self {
            Self::AnyFresh => true,
            Self::Containing(model) => names_model(listed, model),
        }
    }
}

fn names_model(listed: &[ListedModel], model: &str) -> bool {
    listed.iter().any(|m| m.id == model)
}

/// Fetches an account's model list: from REST APIs in production, from
/// memory in tests.
pub trait ModelSource {
    /// `account`'s full model list.
    ///
    /// # Errors
    /// Returns `Err` saying why the fetch failed, never which account.
    fn list(
        &self,
        account: &Account,
        credential: &Credential,
        admit: &Admission,
    ) -> Result<Vec<ListedModel>, String>;

    /// The upstream serving providers `account`'s service lists for `model`.
    /// Only a routing service reaches this, so the picker calls it for nothing
    /// else.
    ///
    /// # Errors
    /// Returns `Err` with a message describing why the fetch failed.
    fn endpoints(
        &self,
        account: &Account,
        model: &str,
        admit: &Admission,
    ) -> Result<Vec<ProviderEndpoint>, String>;
}

/// The live source: each account is asked under its own credential, on the
/// process's engine. Never ask it from within a runtime.
pub struct LiveSource(pub(super) Arc<Pool>);

impl ModelSource for LiveSource {
    fn list(
        &self,
        account: &Account,
        credential: &Credential,
        admit: &Admission,
    ) -> Result<Vec<ListedModel>, String> {
        let http = self.0.http();
        self.0.block_on(async {
            match &credential.kind {
                Kind::Key(key) => list_keyed(http, account, key, admit).await,
                Kind::Keyless => list_keyed(http, account, &NO_AUTH_PLACEHOLDER.into(), admit)
                    .await
                    .map_err(|why| format!("{why} (sent without a key)")),
                Kind::SignIn(cell) => list_login(http, account, cell, admit).await,
            }
        })
    }

    fn endpoints(
        &self,
        account: &Account,
        model: &str,
        admit: &Admission,
    ) -> Result<Vec<ProviderEndpoint>, String> {
        let url = format!("{}models/{model}/endpoints", account.service.endpoint);
        let credential = account.credential();
        let key = (credential.as_ref().and_then(|held| held.key()))
            .ok_or("the account has no key now")?;
        let request = self.0.http().get(&url).bearer_auth(key.expose());
        let body: EndpointsResponse = self
            .0
            .block_on(fetch_json(request, &[key], admit))
            .map_err(|e| format!("list providers for {model}: {e}"))?;
        Ok(body
            .data
            .endpoints
            .into_iter()
            .filter_map(ProviderEndpoint::from_raw)
            .collect())
    }
}

async fn list_keyed(
    http: &reqwest::Client,
    account: &Account,
    key: &Secret,
    admit: &Admission,
) -> Result<Vec<ListedModel>, String> {
    Native::of(account.service.model_protocol.default_adapter())
        .list(http, account, key, admit)
        .await
}

/// Catalog authentication uses the same credential owner as inference.
async fn list_login(
    http: &reqwest::Client,
    account: &Account,
    cell: &oauth::CredentialHandle,
    admit: &Admission,
) -> Result<Vec<ListedModel>, String> {
    cell.prepare(admit)
        .await
        .map_err(|why| format!("could not refresh the login: {}", why.describe()))?;
    let token = cell.snapshot();
    let endpoint = &account.service.endpoint;
    let request = match token.login() {
        Login::Chatgpt => http
            .get(format!("{endpoint}models"))
            .bearer_auth(token.access_token.expose()),
        Login::Codex => token.request_headers("application/json").into_iter().fold(
            http.get(oauth::codex::models_url(endpoint)),
            |request, (key, value)| request.header(key, value),
        ),
        Login::Grok => return list_keyed(http, account, &token.access_token, admit).await,
    };
    plan_models(request, &token.access_token, admit).await
}

async fn plan_models(
    request: reqwest::RequestBuilder,
    secret: &Secret,
    admit: &Admission,
) -> Result<Vec<ListedModel>, String> {
    let body: PlanModels = fetch_json(request, &[secret], admit).await?;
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
    fn listed(self) -> Vec<ListedModel> {
        self.models
            .into_iter()
            .filter(|model| model.visibility == "list")
            .map(|model| ListedModel {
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
    endpoints: Vec<RawEndpoint>,
}

#[derive(Deserialize)]
struct RawEndpoint {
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
    fn from_raw(raw: RawEndpoint) -> Option<Self> {
        (!raw.tag.is_empty()).then_some(Self {
            provider_name: raw.provider_name,
            tag: raw.tag,
            context_length: raw.context_length,
            quantization: raw.quantization,
        })
    }
}

/// Models as fetched, a listing or the catalog: from where, and when.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct CacheEntry<T = ListedModel> {
    pub(super) endpoint: String,
    /// Unix seconds at fetch time.
    pub(super) fetched_at: u64,
    pub(super) models: Vec<T>,
}

impl<T> CacheEntry<T> {
    pub(super) fn now(endpoint: &str, models: Vec<T>) -> Self {
        Self {
            endpoint: endpoint.to_owned(),
            fetched_at: crate::app::now_secs(),
            models,
        }
    }

    pub(super) fn is_fresh(&self, ttl: Duration) -> bool {
        crate::app::now_secs().saturating_sub(self.fetched_at) < ttl.as_secs()
    }
}

/// The on-disk cache, JSON in the app's state directory.
#[derive(Serialize, Deserialize, Default)]
struct CacheFile {
    /// Keyed by [`AccountId::as_str`](identity::AccountId::as_str).
    providers: BTreeMap<String, CacheEntry>,
}

impl Account {
    /// Return the cached model list at any age without fetching.
    pub fn listing(&self) -> Option<Vec<ListedModel>> {
        self.kept().map(|entry| entry.models)
    }

    fn kept(&self) -> Option<CacheEntry> {
        self.credential()?
            .account_reading(|said| said.listing.clone())
    }
}

/// A [`ModelSource`] behind what each credential has already been told, kept on
/// disk between launches.
pub struct ModelCatalog<S: ModelSource> {
    source: S,
    /// The directory of [`CACHE_FILE`], written only under this lock; `None`
    /// keeps nothing on disk.
    cache: Mutex<Option<OwnDir>>,
    /// Keyed by `OpenRouter` model id. Memo-only: serving-provider availability
    /// is volatile and the fetch cheap, so it is refetched, never persisted.
    endpoints: Mutex<BTreeMap<String, Vec<ProviderEndpoint>>>,
}

impl<S: ModelSource> ModelCatalog<S> {
    /// A catalog cached in `app`'s XDG state directory, when one resolves. What
    /// that holds is given to the credentials `accounts` have now, and to none
    /// that comes later.
    pub fn new(source: S, app: crate::app::App, accounts: &[Account]) -> Self {
        let cache = app.own(XdgKind::State).ok();
        let mut file = cache.as_ref().and_then(read_cache).unwrap_or_default();
        for account in accounts {
            if let Some(entry) = file.providers.remove(account.id.as_str())
                && entry.endpoint == account.service.endpoint
                && let Some(credential) = account.credential()
            {
                credential.account_reading(|said| said.listing = Some(entry));
            }
        }
        Self {
            cache: Mutex::new(cache),
            ..Self::memo_only(source)
        }
    }

    /// A catalog that keeps nothing on disk — for tests, and any caller that
    /// must never touch a user's directories.
    pub fn memo_only(source: S) -> Self {
        Self {
            source,
            cache: Mutex::default(),
            endpoints: Mutex::default(),
        }
    }

    /// `account`'s listing: as its credential was told if that is fresh and will
    /// do for `need`, else [`Self::fetch`]ed. A model that it was told of before
    /// is not lost because the service cannot be asked now.
    ///
    /// # Errors
    /// Why there is none to be had: no credential, or the fetch's own reason.
    pub fn listing(
        &self,
        account: &Account,
        need: ListingNeed<'_>,
        admit: &Admission,
    ) -> Result<Vec<ListedModel>, String> {
        let kept = account.kept().filter(|kept| need.accepts(&kept.models));
        match kept {
            Some(kept) if kept.is_fresh(TTL) => Ok(kept.models),
            Some(kept) if matches!(need, ListingNeed::Containing(_)) => {
                Ok(self.fetch(account, admit).unwrap_or(kept.models))
            }
            _ => self.fetch(account, admit),
        }
    }

    /// `account`'s listing as its service tells it now, kept.
    ///
    /// # Errors
    /// As [`Self::listing`].
    pub fn fetch(&self, account: &Account, admit: &Admission) -> Result<Vec<ListedModel>, String> {
        // Taken before the fetch: an answer is never kept on a later credential.
        let credential = account.credential().ok_or("no resolved credential")?;
        let models = self.source.list(account, &credential, admit)?;
        let entry = CacheEntry::now(&account.service.endpoint, models.clone());
        credential.account_reading(|said| said.listing = Some(entry.clone()));
        // Best-effort: a cache the process cannot write is not fatal.
        if let Some(cache) = &*self.cache.lock_ignore_poison()
            // Under the lock, lest a late answer replace a newer credential's.
            && account
                .credential()
                .is_some_and(|held| Arc::ptr_eq(&held, &credential))
        {
            let mut file = read_cache(cache).unwrap_or_default();
            file.providers
                .insert(account.id.as_str().to_string(), entry);
            let _ = cache.store(CACHE_FILE, &file, Visibility::Public);
        }
        Ok(models)
    }

    /// `model`'s serving providers if already fetched this session.
    pub(super) fn cached_endpoints(&self, model: &str) -> Option<Vec<ProviderEndpoint>> {
        self.endpoints.lock_ignore_poison().get(model).cloned()
    }

    /// `model`'s serving providers as `account`'s service lists them: as
    /// fetched, else fetched and kept.
    ///
    /// # Errors
    /// The fetch's own reason.
    pub fn endpoints(
        &self,
        account: &Account,
        model: &str,
        admit: &Admission,
    ) -> Result<Vec<ProviderEndpoint>, String> {
        if let Some(cached) = self.cached_endpoints(model) {
            return Ok(cached);
        }
        let fetched = self.source.endpoints(account, model, admit)?;
        self.endpoints
            .lock_ignore_poison()
            .insert(model.to_string(), fetched.clone());
        Ok(fetched)
    }
}

pub fn names(listed: &[ListedModel]) -> Vec<String> {
    listed.iter().map(|m| m.id.clone()).collect()
}

fn read_cache(cache: &OwnDir) -> Option<CacheFile> {
    // A cache: an unreadable or corrupt file reads as empty, and the next
    // listing writes it afresh.
    cache.load(CACHE_FILE).ok().flatten()
}

fn no_provider_error() -> String {
    "no provider available: set a provider API key (e.g. ANTHROPIC_API_KEY), or sign in to a plan \
     with `exarch login`"
        .into()
}

/// Resolve a stored `AccountId` rendering against the accounts present.
///
/// `state.json`'s `provider`, or a page selection. No name arm, ever: a
/// rendering is compared only against other renderings, never parsed, so a
/// stale selection is lost rather than landing on a same-named stranger.
pub fn resolve_account(id: &str, available: &[Account]) -> Option<Account> {
    available
        .iter()
        .find(|account| account.id.as_str() == id)
        .cloned()
}

/// Resolve a `--model` name to the one available account whose listing
/// names it. If none does, each is asked past what was kept, before the name
/// is refused.
///
/// # Errors
/// Returns `Err` if no account is available, if none lists `name` — naming
/// those whose listing could not be had — or if several do, since a choice
/// among credentials is the user's to make, as `remedy` says how.
pub fn resolve_model_provider(
    name: &str,
    available: &[Account],
    mut listing: impl FnMut(&Account, ListingNeed<'_>) -> Result<Vec<ListedModel>, String>,
    remedy: &str,
) -> Result<Account, String> {
    if available.is_empty() {
        return Err(no_provider_error());
    }
    let label = |account: &Account| identity::label(account, available);
    let mut listings: Vec<_> = available
        .iter()
        .map(|account| (account, listing(account, ListingNeed::AnyFresh)))
        .collect();
    let names_it = |listed: &Result<Vec<ListedModel>, String>| {
        listed.as_ref().is_ok_and(|l| names_model(l, name))
    };
    if !listings.iter().any(|(_, listed)| names_it(listed)) {
        for (account, listed) in listings.iter_mut().filter(|(_, listed)| listed.is_ok()) {
            *listed = listing(account, ListingNeed::Containing(name));
        }
    }
    let serving: Vec<&Account> = listings
        .iter()
        .filter(|(_, listed)| names_it(listed))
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
    use crate::provider::credential::AccountCredentials;
    use crate::provider::fixture::{Peer, client, token};
    use crate::provider::identity::AccountId;
    use crate::provider::unrecorded;
    use serde_json::json;
    use std::cell::{Cell, RefCell};

    /// Lists one model, named for the account, and logs who asked.
    struct Naming(RefCell<Vec<AccountId>>);

    impl ModelSource for &Naming {
        fn list(
            &self,
            account: &Account,
            _: &Credential,
            _: &Admission,
        ) -> Result<Vec<ListedModel>, String> {
            self.0.borrow_mut().push(account.id.clone());
            if account == &Account::built_in("deepseek") {
                return Err("no resolved credential".into());
            }
            Ok(vec![ListedModel::bare(account.id.as_str())])
        }

        fn endpoints(
            &self,
            _: &Account,
            _: &str,
            _: &Admission,
        ) -> Result<Vec<ProviderEndpoint>, String> {
            unreachable!("only listings are asked for")
        }
    }

    #[test]
    fn a_listing_is_fetched_once_per_account_and_a_failure_is_not_kept() {
        let source = Naming(RefCell::default());
        let catalog = ModelCatalog::memo_only(&source);
        let accounts = [
            Account::login(Login::Chatgpt, "a", "same@work"),
            Account::login(Login::Chatgpt, "b", "same@work"),
            Account::login(Login::Codex, "a", "same@work"),
        ]
        .map(|mut account| {
            account.access = AccountCredentials::of(&Account::declared("local").service);
            account
        });
        for _ in 0..2 {
            for account in &accounts {
                assert_eq!(
                    catalog.listing(account, ListingNeed::AnyFresh, &unrecorded()),
                    Ok(vec![ListedModel::bare(account.id.as_str())])
                );
            }
        }
        assert_eq!(*source.0.borrow(), accounts.map(|account| account.id));
        let refused = Account::built_in("deepseek");
        refused.save("sk-test".into());
        assert_eq!(
            catalog.listing(&refused, ListingNeed::AnyFresh, &unrecorded()),
            Err("no resolved credential".into())
        );
        assert_eq!(refused.listing(), None);
    }

    /// Counts its answers, saving a new key first when told to.
    #[derive(Default)]
    struct Rekeying {
        asked: Cell<u32>,
        key: Cell<Option<&'static str>>,
    }

    impl ModelSource for &Rekeying {
        fn list(
            &self,
            account: &Account,
            _: &Credential,
            _: &Admission,
        ) -> Result<Vec<ListedModel>, String> {
            if let Some(key) = self.key.take() {
                account.save(key.into());
            }
            self.asked.set(self.asked.get() + 1);
            Ok(vec![ListedModel::bare(self.asked.get().to_string())])
        }

        fn endpoints(
            &self,
            _: &Account,
            _: &str,
            _: &Admission,
        ) -> Result<Vec<ProviderEndpoint>, String> {
            unreachable!("only listings are asked for")
        }
    }

    #[test]
    fn a_listing_goes_with_the_key_it_was_asked_under() {
        let source = Rekeying::default();
        let dir = OwnDir::for_test("listing").unwrap();
        let mut catalog = ModelCatalog::memo_only(&source);
        catalog.cache = Mutex::new(Some((*dir).clone()));
        let account = Account::built_in("openrouter");
        account.save("sk-old".into());
        let list = || {
            let listed = catalog.listing(&account, ListingNeed::AnyFresh, &unrecorded());
            listed.unwrap()
        };

        // The key changes while the old one's answer is on its way.
        source.key.set(Some("sk-new"));
        assert_eq!(list(), [ListedModel::bare("1")]);
        assert_eq!(account.listing(), None);
        assert!(read_cache(&dir).is_none());

        assert_eq!(list(), [ListedModel::bare("2")]);
        assert_eq!(account.listing(), Some(vec![ListedModel::bare("2")]));
        assert!(read_cache(&dir).is_some());

        account.save("sk-third".into());
        assert_eq!(account.listing(), None);
        assert_eq!(list(), [ListedModel::bare("3")]);
    }

    /// The source names each listing for its turn, so `2` is a model added
    /// since the first was kept.
    #[test]
    fn a_model_is_not_refused_from_a_kept_listing() {
        let source = Rekeying::default();
        let catalog = ModelCatalog::memo_only(&source);
        let accounts = [Account::declared("local")];
        accounts[0].save("sk-test".into());
        let need = |need| catalog.listing(&accounts[0], need, &unrecorded());
        need(ListingNeed::AnyFresh).unwrap();
        assert_eq!(
            need(ListingNeed::Containing("1")),
            Ok(vec![ListedModel::bare("1")])
        );
        let resolve = |model| {
            let lists = |account: &Account, need: ListingNeed<'_>| {
                catalog.listing(account, need, &unrecorded())
            };
            resolve_model_provider(model, &accounts, lists, "say which")
        };
        assert_eq!(resolve("2"), Ok(accounts[0].clone()));
        assert_eq!(resolve("2"), Ok(accounts[0].clone()));
        assert_eq!(source.asked.get(), 2);
        assert!(resolve("no such model").is_err());
        assert_eq!(source.asked.get(), 3);
    }

    /// An endpoint without a tag is no upstream: no via could name it.
    #[test]
    fn a_tagless_endpoint_is_not_listed() {
        for (json, tag) in [
            (json!({"provider_name": "p"}), None),
            (json!({"provider_name": "p", "tag": ""}), None),
            (json!({"provider_name": "p", "tag": "p/fp8"}), Some("p/fp8")),
        ] {
            let endpoint = ProviderEndpoint::from_raw(serde_json::from_value(json).unwrap());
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
            let lists = |account: &Account, _: ListingNeed<'_>| match &*account.handle {
                "anthropic" => Ok(vec![ListedModel::bare("model-a")]),
                "deepseek" => Err("network down".into()),
                _ => Ok(vec![ListedModel::bare("model-b")]),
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
        let listed = plan_models(client().get(&peer.url), &"at".into(), &unrecorded()).await;
        let mut expected = ["shown", "default", "zero"].map(ListedModel::bare);
        expected[0].context_window = Some(128_000);
        assert_eq!(listed.unwrap(), expected);
    }

    #[tokio::test]
    async fn an_openai_catalogues_failure_says_whether_it_was_http_or_parsing() {
        let peer = Peer::start().await;
        peer.reply(403, r#"{"error":{"message":"catalog refused"}}"#);
        peer.reply(200, "not-json");
        let admit = unrecorded();
        let at = Secret::from("at");
        let list = || plan_models(client().get(&peer.url), &at, &admit);
        let refused = list().await.unwrap_err();
        for part in ["403", "catalog refused"] {
            assert!(refused.contains(part), "{refused}");
        }
        let garbled = list().await.unwrap_err();
        assert!(garbled.starts_with("unreadable response"), "{garbled}");
    }

    #[tokio::test]
    async fn a_grok_sign_in_lists_from_its_service_with_its_own_token() {
        let peer = Peer::replying([
            (200, json!({"data": [{"id": "grok-model"}]})),
            (401, json!({"error": {"message": "refused"}})),
        ]);
        let mut peer = peer.await;
        let endpoint = format!("{}/v1/", peer.url);
        let token = oauth::OAuthToken {
            expires_at: u64::MAX,
            ..token(Login::Grok, "subject", None)
        };
        let mut account = oauth::to_account(&token);
        account.service.endpoint = endpoint;
        let state = ral_core::own::OwnDir::for_test("catalog").unwrap();
        let store = (*state).clone();
        let commit = move || oauth::commit_for_test(&store, &token);
        let cell = tokio::task::spawn_blocking(commit).await.unwrap();
        let http = client();
        let admit = unrecorded();
        let list = || list_login(&http, &account, &cell, &admit);
        assert_eq!(list().await.unwrap(), [ListedModel::bare("grok-model")]);
        assert!(list().await.is_err());
        let head = peer.request().await.head;
        assert!(head.starts_with("get /v1/models http/1.1\r\n"));
        assert!(head.contains("authorization: bearer at"));
    }

    #[test]
    fn a_withdrawn_account_asks_for_no_upstreams() {
        use crate::provider::fixture::Peer;
        let engine = Pool::direct_for_test();
        let peer = engine.block_on(Peer::start());
        let mut account = Account::built_in("openrouter");
        account.service.endpoint = format!("{}/v1/", peer.url);
        account.save("sk-test".into());
        let mut store = crate::provider::credential::CredentialStore::default();
        store.declare(account.clone());
        store.suspend("openrouter");
        let asked = LiveSource(engine).endpoints(&account, "m", &unrecorded());
        assert!(asked.unwrap_err().contains("no key"));
        assert_eq!(peer.waiting(), 0);
    }
}
