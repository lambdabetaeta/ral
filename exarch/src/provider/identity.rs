//! Services and accounts: where bytes go, and who is asking.
//!
//! A service is an endpoint, a protocol adapter, a billing flavour and a model
//! list. An account is an identity, a credential, and a name for itself. One
//! service may own many accounts, each keyed by the identity its sign-in
//! returns rather than by its human-readable handle.

use super::credential::AccountCredentials;
use genai::adapter::AdapterKind;
use reqwest::Url;
use std::sync::Arc;

/// A service's identity, and what a human types after `--provider`.
///
/// Two constructors, because the two sources differ in trust: the built-in table is
/// known good, a declaration is input. A colon is refused because it separates
/// the halves of an [`AccountId`] below, and a name that could contain one
/// would make that rendering ambiguous.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ServiceName(String);

impl ServiceName {
    /// For the built-in table only.
    pub(crate) fn built_in(name: &'static str) -> Self {
        debug_assert!(
            Self::declared(name).is_ok(),
            "a built-in service name must satisfy what `declared` refuses: \
             the colon rule is what keeps AccountId renderings injective"
        );
        Self(name.to_string())
    }

    /// # Errors
    /// Empty, colon-bearing, or control-bearing names are refused, each with
    /// its own sentence — this is the message a mistyped `config.ral` gets.
    pub fn declared(name: &str) -> Result<Self, String> {
        if name.is_empty() {
            return Err("A provider name cannot be empty. What is this service called?".into());
        }
        if name.contains(':') {
            return Err(format!(
                "A provider name cannot contain a colon, and `{name}` does. \
                 A colon separates a service from one of its accounts, so a name \
                 carrying one could not be told from a pair."
            ));
        }
        if name.contains(char::is_control) {
            return Err(format!(
                "A provider name cannot contain control characters, and `{}` does. \
                 Did a newline or a tab slip into the declaration?",
                name.escape_debug()
            ));
        }
        Ok(Self(name.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ServiceName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// An account's identity, unique across every service and every product.
///
/// A key-bearing service renders as its own name; a login as
/// `"{service}:{issued}"`, where `issued` is the id the issuer gave it.
/// Service names carry no colon, so the first colon separates the halves and
/// the rendering is injective.
///
/// **Nothing ever parses one.** Every use — `state.json`, the model cache, the
/// record log, synod's page messages, `--provider` — compares a rendering against the
/// renderings of the accounts actually present. There is no `from_str`, and
/// adding one would reintroduce the ambiguity this type exists to prevent.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AccountId(String);

impl AccountId {
    pub fn of_service(name: &ServiceName) -> Self {
        Self(name.0.clone())
    }

    pub fn of_login(service: &ServiceName, issued: &str) -> Self {
        Self(format!("{}:{issued}", service.0))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for AccountId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where requests go and how they are spoken. Plain data: a built-in service is
/// a row of a static table, a declared one is the same struct parsed from a
/// declarations file. Provenance is not a type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Service {
    pub name: ServiceName,
    /// The base every request path is joined onto; it ends in a slash.
    pub endpoint: String,
    pub model_protocol: ModelProtocol,
    pub hosted_search: HostedSearch,
    pub auth: Auth,
    /// Asked without a key when it has none, rather than not offered: true of
    /// declared endpoints.
    pub key_optional: bool,
    /// The sole authority on whether this service's turns cost money.
    pub billing: Billing,
    /// Whether this service takes `vendor/model` slugs and admits a
    /// [`UpstreamList`](super::UpstreamList) and the other fields of `OpenRouter`'s own — true for
    /// it alone, and the reason no code below compares a service name against
    /// the string "openrouter".
    pub routes: bool,
    pub meter: Meter,
}

/// How a service selects its request encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelProtocol {
    Fixed(AdapterKind),
    OpenAI,
}

impl ModelProtocol {
    /// Only a fixed protocol can round-trip through a declaration.
    pub fn declaration_protocol(self) -> Option<&'static str> {
        match self {
            Self::Fixed(adapter) => PROTOCOL_ADAPTERS
                .iter()
                .find(|(_, known)| *known == adapter)
                .map(|(name, _)| *name),
            Self::OpenAI => None,
        }
    }

    /// The adapter used by default and for model listings.
    pub fn default_adapter(self) -> AdapterKind {
        match self {
            Self::Fixed(adapter) => adapter,
            Self::OpenAI => AdapterKind::OpenAIResp,
        }
    }

    /// Vendor-name guesses outside `OpenAI`'s two encodings are discarded.
    pub fn adapter_for_model(self, model: &str) -> AdapterKind {
        match self {
            Self::Fixed(adapter) => adapter,
            Self::OpenAI => match AdapterKind::from_model(model) {
                Ok(adapter @ (AdapterKind::OpenAI | AdapterKind::OpenAIResp)) => adapter,
                _ => AdapterKind::OpenAIResp,
            },
        }
    }
}

/// Whether `model` is a Claude, whoever serves it: each route spells the id in
/// its own way (`anthropic/claude-opus-5.6`, `us.anthropic.claude-…-v1:0`), and
/// all keep the name.
pub(super) fn is_claude(model: &str) -> bool {
    model
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word.eq_ignore_ascii_case("claude"))
}

/// The version of `model` if it is a GPT: `(5, 6)` for `openai/gpt-5.6-codex`.
pub(super) fn gpt_version(model: &str) -> Option<(u32, u32)> {
    let (_, name) = model.rsplit_once('/').unwrap_or(("", model));
    let version = name.strip_prefix("gpt-")?.split('-').next()?;
    let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// Whether `model` is a Claude that refuses to have its thinking turned off
/// (<https://platform.claude.com/docs/en/build-with-claude/thinking/reference/configuration>).
pub(super) fn always_thinks(model: &str) -> bool {
    let mut words = model
        .split(|c: char| !c.is_ascii_alphanumeric())
        .skip_while(|word| !word.eq_ignore_ascii_case("claude"))
        .skip(1);
    let family = words.next().unwrap_or_default().to_ascii_lowercase();
    // A date may stand where the minor version would.
    let mut version = || {
        let word = words.next().filter(|word| word.len() <= 2)?;
        word.parse::<u32>().ok()
    };
    match &*family {
        "fable" | "mythos" => true,
        "opus" | "sonnet" => (version(), version()) >= (Some(5), Some(5)),
        _ => false,
    }
}

/// Hosted search capability, independent of request encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostedSearch {
    None,
    Native,
    ExternalAccess,
}

/// Where this service publishes what is left of its allowance, or that it
/// does not. Every row names one: an absence is an answer a row gives, never
/// a default it forgot.
///
/// Plain data, so a declared service carries one exactly as a built-in row
/// does, and the one `match` that turns it into a request lives in
/// `allowance`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Meter {
    /// `GET /api/v1/key`: the effective spending budget, in dollars.
    OpenRouterBudget,
    /// Codex's server-defined usage windows and reset times.
    Codex,
    /// A service that publishes no allowance readout.
    Unpublished,
}

/// How a service's requests authenticate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Auth {
    /// A key: this environment variable's at launch, else the vault's.
    Key(String),
    /// An account authenticated through this sign-in route.
    OAuth(Login),
}

/// Explicit sign-in routes, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Login {
    Chatgpt,
    Codex,
    Grok,
}

impl Login {
    pub const ALL: [Self; 3] = [Self::Chatgpt, Self::Codex, Self::Grok];

    /// The name a person reads; [`Service::name`] is the one configuration and logs use.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Chatgpt => "ChatGPT",
            Self::Codex => "OpenAI Codex",
            Self::Grok => "xAI Grok",
        }
    }

    pub fn service(self) -> Service {
        let (name, endpoint, adapter, meter, hosted_search) = match self {
            Self::Chatgpt => (
                "openai-chatgpt",
                "https://api.openai.com/v1/",
                AdapterKind::OpenAIResp,
                Meter::Unpublished,
                HostedSearch::Native,
            ),
            Self::Codex => (
                "openai-codex",
                "https://chatgpt.com/backend-api/codex/",
                AdapterKind::OpenAIResp,
                Meter::Codex,
                HostedSearch::ExternalAccess,
            ),
            Self::Grok => (
                "xai-grok",
                "https://api.x.ai/v1/",
                AdapterKind::Xai,
                Meter::Unpublished,
                HostedSearch::None,
            ),
        };
        Service {
            name: ServiceName::built_in(name),
            endpoint: endpoint.to_string(),
            model_protocol: ModelProtocol::Fixed(adapter),
            hosted_search,
            auth: Auth::OAuth(self),
            key_optional: false,
            billing: Billing::FlatRate,
            routes: false,
            meter,
        }
    }

    /// # Errors
    /// Unknown names are refused without aliases.
    pub fn named(name: &str) -> Result<Self, String> {
        let logins = Self::ALL.map(|login| (login.service().name, login));
        let found = logins.iter().find(|(known, _)| known.as_str() == name);
        found.map(|&(_, login)| login).ok_or_else(|| {
            let names = logins.map(|(known, _)| known.0).join(", ");
            format!("unknown service '{name}'; sign in to one of: {names}")
        })
    }
}

/// The variable a declared service's key is read from: `{NAME}_API_KEY`, as a
/// built-in's is, with what a shell cannot export folded to `_`.
pub fn key_var(name: &ServiceName) -> String {
    let stem: String = name
        .as_str()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("{stem}_API_KEY")
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Billing {
    /// Turns cost money, at these prices.
    Metered(Prices),
    /// A subscription: turns report tokens but never a cost.
    FlatRate,
}

impl Billing {
    /// Whether turns cost money.
    pub fn metered(self) -> bool {
        self != Self::FlatRate
    }
}

/// Where a metered service's prices are stated.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Prices {
    /// `OpenRouter`'s catalog, which states the makers' own.
    Catalog,
    /// `DeepSeek`'s table and clock, and the catalog for what it leaves out.
    DeepSeek,
    /// Nowhere we know of: an address the user declared.
    Unknown,
}

impl Service {
    /// Whether requests ride a `ChatGPT` plan over `OpenAI`'s token-sharing
    /// route, which refuses sampling controls and an output cap.
    pub fn shares_a_plan(&self) -> bool {
        matches!(self.auth, Auth::OAuth(Login::Chatgpt))
    }

    /// An endpoint the user declared: metered, unrouted, and unmetered by any
    /// readout. Its address is spelled as it is dialled, so that no look-alike
    /// is shown.
    ///
    /// # Errors
    /// A name that is a built-in service's, or whose key would be; an address with
    /// no `http` scheme, or with a user name. Neither is quoted.
    pub fn declared(
        name: ServiceName,
        endpoint: &str,
        adapter: AdapterKind,
    ) -> Result<Self, String> {
        let auth = Auth::Key(key_var(&name));
        if let Some(owner) = (built_in_services().into_iter())
            .find(|service| service.name == name || service.auth == auth)
        {
            return Err(if owner.name == name {
                "this is a built-in service, whose name no other can have".into()
            } else {
                format!(
                    "a key for this name is read from {}, which is that of the built-in service \
                     {}: choose another name",
                    key_var(&name),
                    owner.name
                )
            });
        }
        let endpoint = (Url::parse(endpoint).ok())
            .filter(|url| {
                matches!(url.scheme(), "http" | "https")
                    && url.username().is_empty()
                    && url.password().is_none()
            })
            .ok_or(
                "'endpoint' must be an address that begins with http:// or https:// and holds no \
                 user name. What was written is not shown, in case it is a key",
            )?;
        // Paths are joined onto it as text.
        let slash = if endpoint.as_str().ends_with('/') {
            ""
        } else {
            "/"
        };
        Ok(Self {
            name,
            endpoint: format!("{endpoint}{slash}"),
            model_protocol: ModelProtocol::Fixed(adapter),
            hosted_search: HostedSearch::None,
            auth,
            key_optional: true,
            billing: Billing::Metered(Prices::Unknown),
            routes: false,
            meter: Meter::Unpublished,
        })
    }
}

/// Who is asking, and what they ask with. Several accounts may belong to one
/// [`Service`]; every clone of one shares its credential.
#[derive(Clone, Debug)]
pub struct Account {
    pub id: AccountId,
    pub service: Service,
    /// What this account calls itself, from its own credential alone: a login
    /// email, or the service's name for a key. A local fact — never unique, never a display
    /// string on its own, and therefore never needing reconciliation when a
    /// sibling account arrives or leaves.
    pub handle: String,
    pub(super) access: Arc<AccountCredentials>,
}

/// Identity alone: what an account holds changes under it.
impl PartialEq for Account {
    fn eq(&self, other: &Self) -> bool {
        (&self.id, &self.service, &self.handle) == (&other.id, &other.service, &other.handle)
    }
}

impl Eq for Account {}

impl Account {
    /// The sole account of a key-bearing service, whose id and handle are both
    /// the service's name.
    pub fn of_service(service: Service) -> Self {
        Self {
            id: AccountId::of_service(&service.name),
            handle: service.name.as_str().to_string(),
            access: AccountCredentials::of(&service),
            service,
        }
    }

    /// A login, keyed by its route and opaque issuer-local identity.
    pub fn login(login: Login, issued: &str, handle: impl Into<String>) -> Self {
        let service = login.service();
        Self {
            id: AccountId::of_login(&service.name, issued),
            handle: handle.into(),
            access: Arc::default(),
            service,
        }
    }
}

#[cfg(test)]
impl Account {
    /// A built-in service's sole account.
    pub(crate) fn built_in(name: &str) -> Self {
        Self::of_service(built_in(&ServiceName::declared(name).unwrap()).unwrap())
    }

    /// A declared endpoint's sole account, keyed by `{NAME}_API_KEY`.
    pub(crate) fn declared(name: &str) -> Self {
        let name = ServiceName::declared(name).unwrap();
        let service = Service::declared(
            name.clone(),
            &format!("https://{name}.example/v1/"),
            AdapterKind::OpenAI,
        );
        Self::of_service(service.unwrap())
    }
}

/// Separates a service from the handle of one of its accounts.
const HANDLE_SEPARATOR: &str = " · ";

/// Name one account among the accounts present.
///
/// The service alone when its handle is the service's name — every key-bearing
/// service. Otherwise the service and handle both, so a lone login keeps its
/// handle and never reads as a bare service name beside another login. Equal
/// handles are separated by their ids, which are unique by construction — and
/// an account whose handle merely *reads* as another's id-qualified form is
/// qualified too, so a handle cannot impersonate a sibling's label. Nothing is
/// decorated: how an account bills is [`Billing`]'s business, not its name's.
///
/// This is the one place anything in either product names an account, and it
/// takes the set because the answer depends on it. That is precisely why the
/// answer is not a field on [`Account`].
///
/// ```text
/// anthropic
/// opencode-go
/// openai-chatgpt · alex@bristol.ac.uk
/// openai-codex · alex@work · openai-codex:acct-2
/// ```
pub fn label(account: &Account, among: &[Account]) -> String {
    let service = account.service.name.as_str();
    tail(account, among).map_or_else(
        || service.to_string(),
        |tail| format!("{service}{HANDLE_SEPARATOR}{tail}"),
    )
}

/// [`label`] where the context already names the service.
pub fn label_in_service(account: &Account, among: &[Account]) -> String {
    tail(account, among).unwrap_or_else(|| account.service.name.as_str().to_string())
}

/// The accounts that a typed `name` answers to: the one whose id it is, else all
/// whose label, as `exarch accounts` prints it, or service or handle it is.
pub(crate) fn matching<'a>(name: &str, among: &'a [Account]) -> Vec<&'a Account> {
    if let Some(exact) = among.iter().find(|account| account.id.as_str() == name) {
        return vec![exact];
    }
    let answers = |account: &&Account| {
        let names = [account.service.name.as_str(), &account.handle];
        names.contains(&name) || label(account, among) == name
    };
    among.iter().filter(answers).collect()
}

/// Every account's label, comma-joined — the roster an error that must name
/// the choices prints.
pub fn roster(among: &[Account]) -> String {
    among
        .iter()
        .map(|account| label(account, among))
        .collect::<Vec<_>>()
        .join(", ")
}

/// What a label says after its service: the handle, then the id on a tie.
fn tail(account: &Account, among: &[Account]) -> Option<String> {
    let parts: Vec<&str> = handle(account)
        .into_iter()
        .chain(collides(account, among).then_some(account.id.as_str()))
        .collect();
    (!parts.is_empty()).then(|| parts.join(HANDLE_SEPARATOR))
}

fn collides(account: &Account, among: &[Account]) -> bool {
    let named = unqualified(account);
    among.iter().any(|other| {
        other.id != account.id && (unqualified(other) == named || qualified(other) == named)
    })
}

/// The tiebreak form, with the id appended.
fn qualified(account: &Account) -> String {
    format!("{}{HANDLE_SEPARATOR}{}", unqualified(account), account.id)
}

/// The label before the id is called on to separate a tie.
fn unqualified(account: &Account) -> String {
    let service = account.service.name.as_str();
    handle(account).map_or_else(
        || service.to_string(),
        |handle| format!("{service}{HANDLE_SEPARATOR}{handle}"),
    )
}

/// The handle, unless it only repeats the service's name.
fn handle(account: &Account) -> Option<&str> {
    (account.handle != account.service.name.as_str()).then_some(account.handle.as_str())
}

/// The built-in table: ten key-bearing services followed by sign-in routes.
pub fn built_in_services() -> Vec<Service> {
    let keyed =
        |name, endpoint: &str, model_protocol, env, billing, meter, hosted_search| Service {
            name: ServiceName::built_in(name),
            endpoint: endpoint.to_string(),
            model_protocol,
            hosted_search,
            auth: Auth::Key(String::from(env)),
            key_optional: false,
            billing,
            routes: false,
            meter,
        };
    let mut services = vec![
        keyed(
            "anthropic",
            "https://api.anthropic.com/v1/",
            ModelProtocol::Fixed(AdapterKind::Anthropic),
            "ANTHROPIC_API_KEY",
            Billing::Metered(Prices::Catalog),
            Meter::Unpublished,
            HostedSearch::Native,
        ),
        keyed(
            "openai",
            "https://api.openai.com/v1/",
            ModelProtocol::OpenAI,
            "OPENAI_API_KEY",
            Billing::Metered(Prices::Catalog),
            Meter::Unpublished,
            HostedSearch::Native,
        ),
        Service {
            routes: true,
            ..keyed(
                "openrouter",
                "https://openrouter.ai/api/v1/",
                ModelProtocol::Fixed(AdapterKind::OpenAI),
                "OPENROUTER_API_KEY",
                Billing::Metered(Prices::Catalog),
                Meter::OpenRouterBudget,
                HostedSearch::None,
            )
        },
        keyed(
            "deepseek",
            "https://api.deepseek.com/v1/",
            ModelProtocol::Fixed(AdapterKind::DeepSeek),
            "DEEPSEEK_API_KEY",
            Billing::Metered(Prices::DeepSeek),
            Meter::Unpublished,
            HostedSearch::None,
        ),
        keyed(
            "gemini",
            "https://generativelanguage.googleapis.com/v1beta/",
            ModelProtocol::Fixed(AdapterKind::Gemini),
            "GEMINI_API_KEY",
            Billing::Metered(Prices::Catalog),
            Meter::Unpublished,
            HostedSearch::Native,
        ),
        // opencode issues one key per account; the endpoint alone tells Zen from Go.
        keyed(
            "opencode-zen",
            "https://opencode.ai/zen/v1/",
            ModelProtocol::Fixed(AdapterKind::OpenAI),
            "OPENCODE_API_KEY",
            Billing::Metered(Prices::Catalog),
            Meter::Unpublished,
            HostedSearch::None,
        ),
        keyed(
            "opencode-go",
            "https://opencode.ai/zen/go/v1/",
            ModelProtocol::Fixed(AdapterKind::OpenAI),
            "OPENCODE_API_KEY",
            Billing::FlatRate,
            Meter::Unpublished,
            HostedSearch::None,
        ),
        keyed(
            "xai",
            "https://api.x.ai/v1/",
            ModelProtocol::Fixed(AdapterKind::Xai),
            "XAI_API_KEY",
            Billing::Metered(Prices::Catalog),
            Meter::Unpublished,
            HostedSearch::None,
        ),
        keyed(
            "qwen",
            "https://dashscope-intl.aliyuncs.com/compatible-mode/v1/",
            ModelProtocol::Fixed(AdapterKind::OpenAI),
            "DASHSCOPE_API_KEY",
            Billing::Metered(Prices::Catalog),
            Meter::Unpublished,
            HostedSearch::None,
        ),
        keyed(
            "meta",
            "https://api.meta.ai/v1/",
            ModelProtocol::Fixed(AdapterKind::OpenAIResp),
            "META_API_KEY",
            Billing::Metered(Prices::Catalog),
            Meter::Unpublished,
            HostedSearch::None,
        ),
    ];
    services.extend(Login::ALL.map(Login::service));
    services
}

/// The built-in services that take a key.
pub(crate) fn key_services() -> impl Iterator<Item = Service> {
    (built_in_services().into_iter()).filter(|service| matches!(service.auth, Auth::Key(_)))
}

pub fn built_in(name: &ServiceName) -> Option<Service> {
    built_in_services().into_iter().find(|s| &s.name == name)
}

/// The service a scripted test backend answers to. Not a row of the table: it
/// must never appear in a picker.
pub fn scripted_service() -> Service {
    Service {
        name: ServiceName::built_in("scripted"),
        endpoint: "http://scripted.invalid/".to_string(),
        model_protocol: ModelProtocol::Fixed(AdapterKind::OpenAIResp),
        hosted_search: HostedSearch::None,
        auth: Auth::Key(String::from("SCRIPTED_API_KEY")),
        key_optional: true,
        billing: Billing::Metered(Prices::Catalog),
        routes: false,
        meter: Meter::Unpublished,
    }
}

/// The protocols a declaration may name, and the adapter each means:
/// `completions` is `OpenAI` v1, `responses` is `OpenAI` v2, `anthropic` the
/// Anthropic native protocol.
///
/// One table read in both directions, so a protocol written out is the one
/// that was read in and neither direction can drift from the other. It is
/// also the list a window offers, in the order it should offer them — most
/// familiar first.
const PROTOCOL_ADAPTERS: &[(&str, AdapterKind)] = &[
    ("completions", AdapterKind::OpenAI),
    ("responses", AdapterKind::OpenAIResp),
    ("anthropic", AdapterKind::Anthropic),
];

/// The adapter `protocol` names.
///
/// # Errors
/// Returns a sentence naming the admissible protocols, so a window can hand a
/// typed-in one straight here rather than keeping a second list of its own.
pub fn adapter_for_protocol(protocol: &str, where_: &str) -> Result<AdapterKind, String> {
    PROTOCOL_ADAPTERS
        .iter()
        .find(|(name, _)| *name == protocol)
        .map(|(_, adapter)| *adapter)
        .ok_or_else(|| {
            format!(
                "{where_}: unknown protocol; expected {}",
                protocols().join(", ")
            )
        })
}

/// The protocol keywords a window offers, most familiar first — the one table
/// above, read as a list.
pub fn protocols() -> Vec<&'static str> {
    PROTOCOL_ADAPTERS.iter().map(|(name, _)| *name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_row_states_the_address_genai_would_have_chosen() {
        let bare = genai::Client::builder()
            .with_reqwest(crate::provider::fixture::client())
            .build()
            .unwrap();
        for name in [
            "anthropic",
            "openai",
            "openai-chatgpt",
            "deepseek",
            "gemini",
            "xai",
            "xai-grok",
        ] {
            let service = Account::built_in(name).service;
            let adapter = service.model_protocol.default_adapter();
            let model = genai::ModelIden::new(adapter, "m");
            let target = bare.resolve_service_target(model).await.unwrap();
            assert_eq!(service.endpoint, target.endpoint.base_url(), "{name}");
        }
    }

    #[test]
    fn a_protocol_not_a_name_picks_the_adapter_for_a_model() {
        let renamed = |name, new| Service {
            name: ServiceName::declared(new).unwrap(),
            ..Account::built_in(name).service
        };
        let openai = renamed("openai", "renamed").model_protocol;
        assert_eq!(openai.default_adapter(), AdapterKind::OpenAIResp);
        assert_eq!(openai.adapter_for_model("gpt-4.1"), AdapterKind::OpenAI);
        for model in ["gpt-5.5", "claude-opus-4", "unknown-model"] {
            assert_eq!(openai.adapter_for_model(model), AdapterKind::OpenAIResp);
        }
        let fixed = renamed("deepseek", "openai").model_protocol;
        assert_eq!(fixed.adapter_for_model("gpt-4.1"), AdapterKind::DeepSeek);
    }

    #[test]
    fn a_claude_is_known_by_name_on_every_route() {
        for (model, claude) in [
            ("claude-opus-5-6", true),
            ("anthropic/claude-sonnet-5.6:thinking", true),
            ("us.anthropic.claude-haiku-5-5-v1:0", true),
            ("deepseek/deepseek-v4-pro", false),
            ("claudette-7b", false),
        ] {
            assert_eq!(is_claude(model), claude, "{model}");
        }
    }

    #[test]
    fn a_claude_that_always_thinks_is_told_by_family_and_version() {
        for (model, always) in [
            ("claude-opus-5-6", true),
            ("anthropic/claude-sonnet-5.5", true),
            ("claude-opus-6", true),
            ("claude-fable-5", true),
            ("claude-opus-5", false),
            ("claude-sonnet-5-20260601", false),
            ("claude-haiku-5-5", false),
            ("claude-3-7-sonnet", false),
            ("gpt-5.6", false),
        ] {
            assert_eq!(always_thinks(model), always, "{model}");
        }
    }

    #[test]
    fn only_a_fixed_protocol_a_declaration_can_spell_has_a_declared_name() {
        for (name, adapter) in PROTOCOL_ADAPTERS {
            let named = ModelProtocol::Fixed(*adapter).declaration_protocol();
            assert_eq!(named, Some(*name));
        }
        for protocol in [
            ModelProtocol::OpenAI,
            ModelProtocol::Fixed(AdapterKind::Gemini),
        ] {
            assert_eq!(protocol.declaration_protocol(), None);
        }
    }

    #[test]
    fn a_declared_name_is_refused_where_an_account_id_could_not_carry_it() {
        for name in ["chatgpt:abc", "", "local\nllama"] {
            assert!(ServiceName::declared(name).is_err(), "{name:?}");
        }
        let name = ServiceName::declared("house-llm.v2").unwrap();
        assert_eq!(name.as_str(), "house-llm.v2");
        assert_eq!(key_var(&name), "HOUSE_LLM_V2_API_KEY");
    }

    /// Two handles alike force their labels onto the ids, which the third
    /// handle, supplied by its issuer, spells out.
    #[test]
    fn accounts_with_like_handles_read_apart() {
        let login = |issued, handle| Account::login(Login::Chatgpt, issued, handle);
        let among = [
            login("acct-1", "alex@work"),
            login("acct-2", "alex@work"),
            login("acct-3", "alex@work · openai-chatgpt:acct-1"),
        ];
        let labels = among.each_ref().map(|account| label(account, &among));
        assert!(labels[1].ends_with("openai-chatgpt:acct-2"), "{labels:?}");
        let distinct: std::collections::BTreeSet<_> = labels.iter().collect();
        assert_eq!(distinct.len(), 3, "{labels:?}");
    }
}
