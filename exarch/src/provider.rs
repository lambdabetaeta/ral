//! The LLM boundary: one resolved model selection and the account it asks as.
//!
//! History lives in the transcript the caller renders, not here; transport,
//! request shaping, retry, streaming, usage, and what a service has said to a
//! credential ([`rations`]) each keep their own sibling module.

pub mod accounts;
pub mod allowance;
pub mod bureau;
pub mod credential;
mod error;
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(crate) mod fixture;
pub mod identity;
pub mod keychain;
pub mod listing;
pub mod models;
pub mod oauth;
pub mod pricing;
mod rations;
mod request;
pub(crate) mod reset;
mod retry;
pub mod roles;
pub mod scripted;
pub mod state;
mod stream;
mod thinking;
pub mod tls;
pub mod tools;
mod transport;
mod usage;
pub mod via;
mod wire;

pub(crate) use bureau::Named;
pub use bureau::{Bureau, Choice, Holdings, Pick};
pub use error::{CutShort, Limit, ProviderError, Refusal};
pub use identity::{
    Account, AccountId, Auth, Billing, HostedSearch, Login, Meter, ModelProtocol, Prices, Service,
    ServiceName,
};
pub use identity::{built_in, built_in_services, scripted_service};
pub(crate) use request::Request;
pub use request::{EFFORT_LADDER, Tuning, default_effort_label, effort_by_label, effort_label};
pub use retry::{PATIENCE, Recovery};
pub use stream::{Delta, Served, StepOut};
pub(crate) use thinking::keep_thoughts;
pub use tools::Toolset;
pub use transport::Pool;
pub use usage::{Usage, UsageParts, humanize_tokens};
pub use via::Via;

pub use genai::chat::{ReasoningEffort, StopReason, ToolCall};

use crate::failure::{RecordingFailure, response};
use allowance::Allowance;
use credential::{Secret, redacted};
use genai::adapter::AdapterKind;
use genai::chat::CacheControl;
use ral_core::data::json;
use ral_core::sync::LockExt;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

/// What is about to be sent: the model's own request, or an errand beside it.
#[derive(Clone, Copy)]
pub enum Submission {
    Model,
    Errand,
}

/// Asked immediately before each send: may it leave?
pub type Admission = Arc<dyn Fn(Submission) -> Result<(), RecordingFailure> + Send + Sync>;

/// The admission of a request made for no agent.
pub fn unrecorded() -> Admission {
    Arc::new(|_| Ok(()))
}

/// Admit, send and decode one request for JSON, `secrets` being what it carries.
///
/// # Errors
/// A sentence saying what went wrong; the caller says what was asked, and for whom.
async fn fetch_json<T: DeserializeOwned>(
    request: reqwest::RequestBuilder,
    secrets: &[&Secret],
    admit: &Admission,
) -> Result<T, String> {
    admit(Submission::Errand).map_err(|why| why.describe())?;
    let response = request
        .send()
        .await
        .map_err(|e| error::worded_struck(&e, secrets).message)?;
    json_body(response, secrets).await
}

/// The decoded body of a successful `response`.
///
/// # Errors
/// The refusing status and what its body says, or why the body is unreadable.
async fn json_body<T: DeserializeOwned>(
    response: reqwest::Response,
    secrets: &[&Secret],
) -> Result<T, String> {
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        let detail = response::detail(&redacted(&body, secrets));
        return Err(format!("HTTP {status}: {detail}"));
    }
    let unreadable = |why: String| format!("unreadable response: {why}");
    let bytes = response
        .bytes()
        .await
        .map_err(|e| unreadable(error::worded_struck(&e, secrets).message))?;
    // Not serde_json's words: they can quote a token.
    json::from_slice(&bytes).map_err(|e| unreadable(redacted(&e.to_string(), secrets)))
}

/// Whether a reply that stopped for `reason` owes the human a word: a routine
/// end does not, nor does exarch's own `replied`.
pub fn notable_stop(reason: &StopReason) -> bool {
    !matches!(
        reason,
        StopReason::Completed(_) | StopReason::ToolCall(_) | StopReason::MaxTokens(_)
    ) && reason.raw() != "replied"
}

/// Whether the service broke the answer off: a filter, or as `OpenRouter` names
/// an upstream that failed. The output limit is a [`CutShort`].
pub fn broken_off(reason: &StopReason) -> bool {
    matches!(reason, StopReason::ContentFilter(_)) || reason.raw() == "error"
}

/// Every path on this computer that lets its reader act as the user, as
/// spellings: each product's keychain fallback ([`keychain`]), the
/// sign-in tokens ([`oauth`]) and the folder of the runs' sockets, all in a
/// state directory; none where the host names no state base.
///
/// [`crate::policy::for_invocation`] denies these to every session whose grant
/// attenuates the filesystem at all.  They need saying because the profiles
/// read `xdg:config` and `xdg:state` wholesale so tools find their configs,
/// and these sit in exactly that reach — the key that pays for the turn is not
/// a thing the agent may read back.  Environment-borne keys need no entry:
/// [`credential`] sweeps them out of the process before any session runs.
pub(crate) fn credential_files() -> Vec<std::path::PathBuf> {
    let files = (crate::app::APPS.iter())
        .filter_map(|app| keychain::Keychain::for_app(*app).fallback_path())
        .chain(oauth::token_path());
    #[cfg(unix)]
    let files = files.chain(crate::app::EXARCH.windows_dir());
    files.collect()
}

/// A model as chosen, recorded: what requests go out under.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selected {
    pub model: String,
    /// The catalog's window at the choice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// Whether the model sees pictures, as the catalog had it at the choice.
    pub sees: bool,
    /// The account's label at the choice.
    pub label: String,
    pub service: String,
    pub account: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<Via>,
    pub tuning: Tuning,
    /// Shared plans carry no output cap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
}

impl Selected {
    #[doc(hidden)]
    pub fn for_test(model: &str) -> Self {
        let account = Account::of_service(scripted_service());
        Self {
            model: model.to_string(),
            context_window: None,
            sees: true,
            label: identity::label(&account, &[]),
            service: account.service.name.as_str().to_string(),
            account: account.id.as_str().to_string(),
            via: None,
            tuning: Tuning::default(),
            max_tokens: None,
        }
    }
}

/// Who wrote a reply, and so can read the signed thoughts in it, and the
/// tools it was offered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Thinker {
    /// The credential it was written under.
    pub signer: String,
    pub model: String,
    /// [`wire::digest`] of the request's tools.
    pub tools: String,
}

/// An immutable client minted from a choice.
pub struct Provider {
    backend: Backend,
    account: Account,
    selected: Selected,
}

/// The shared [`Pool`], or a scripted replay so agent-loop tests never touch
/// the network.
pub(in crate::provider) enum Backend {
    Live(Arc<Pool>),
    Scripted(scripted::Script),
}

impl Provider {
    /// Build a provider that replays scripted outcomes instead of dialling out.
    pub fn scripted(model: &str, script: scripted::Script) -> Self {
        Self {
            backend: Backend::Scripted(script),
            account: Account::of_service(scripted_service()),
            selected: Selected::for_test(model),
        }
    }

    /// The same script behind the built-in `service`.
    #[cfg(test)]
    pub(crate) fn served_by(self, service: &str) -> Self {
        Self {
            account: Account::built_in(service),
            ..self
        }
    }

    pub fn selected(&self) -> &Selected {
        &self.selected
    }

    /// The request tuning bound to this selection.
    pub fn tuning(&self) -> &Tuning {
        &self.selected.tuning
    }

    /// The resolved model name.
    pub fn model(&self) -> &str {
        &self.selected.model
    }

    /// Whether the model takes a thought back only behind the prefix it was
    /// signed over ([`thinking`]).
    pub(crate) fn binds_thinking(&self) -> bool {
        identity::is_claude(self.model())
    }

    /// The digest of the tools a request under these choices would carry.
    pub(crate) fn tools_digest(&self, offered: Toolset, search: bool) -> String {
        let service = &self.account.service;
        let adapter = service.model_protocol.adapter_for_model(self.model());
        wire::digest(&wire::tool_defs(
            adapter,
            service.hosted_search,
            offered,
            search,
        ))
    }

    /// Whether this model would refuse a thought of `thinker` for a request
    /// whose tools have the digest `tools`.
    pub(crate) fn binds_other_tools(&self, thinker: &Thinker, tools: &str) -> bool {
        self.binds_thinking() && identity::is_claude(&thinker.model) && thinker.tools != tools
    }

    #[cfg(test)]
    pub(crate) fn of_model(&self, model: &str) -> Self {
        let Backend::Live(engine) = &self.backend else {
            panic!("a script answers for one model");
        };
        Self {
            backend: Backend::Live(Arc::clone(engine)),
            account: self.account.clone(),
            selected: Selected {
                model: model.into(),
                ..self.selected.clone()
            },
        }
    }

    /// The same provider, of a model that cannot see.
    #[cfg(test)]
    pub(crate) fn blind(mut self) -> Self {
        self.selected.sees = false;
        self
    }

    /// The same provider under a service that offers no search of its own.
    #[cfg(test)]
    pub(crate) fn without_hosted_search(&self) -> Self {
        let mut account = self.account.clone();
        account.service.hosted_search = identity::HostedSearch::None;
        let Backend::Live(engine) = &self.backend else {
            panic!("a script offers no search");
        };
        Self {
            backend: Backend::Live(Arc::clone(engine)),
            account,
            selected: self.selected.clone(),
        }
    }

    /// The account this selection authenticates as.
    pub fn account(&self) -> &Account {
        &self.account
    }

    /// What marks a request's beginning to be cached, where the service takes a
    /// mark: Anthropic's own protocol, and a router for a Claude. A `lasting`
    /// Claude asks for an hour
    /// (<https://platform.claude.com/docs/en/build-with-claude/prompt-caching>,
    /// <https://openrouter.ai/docs/features/prompt-caching>).
    fn cache_mark(&self, lasting: bool) -> Option<CacheControl> {
        let Service {
            model_protocol,
            routes,
            ..
        } = &self.account.service;
        let claude = identity::is_claude(self.model());
        let anthropic = model_protocol.adapter_for_model(self.model()) == AdapterKind::Anthropic;
        (anthropic || (*routes && claude)).then_some(if claude && lasting {
            CacheControl::Ephemeral1h
        } else {
            CacheControl::Ephemeral
        })
    }

    /// How long the service says it keeps the beginning of a request after its
    /// last use, where it does
    /// (<https://platform.openai.com/docs/guides/prompt-caching>).
    pub(crate) fn cache_life(&self, lasting: bool) -> Option<Duration> {
        let minutes = match self.cache_mark(lasting) {
            Some(CacheControl::Ephemeral1h) => 60,
            Some(_) if identity::is_claude(self.model()) => 5,
            _ if identity::gpt_version(self.model()) >= Some((5, 6)) => 30,
            _ => return None,
        };
        Some(Duration::from_mins(minutes))
    }

    /// Whether the account is held for longer than a request would wait out.
    pub(crate) fn on_hold(&self) -> bool {
        let service = self.account.service.name.as_str();
        let held = self.account.credential();
        held.is_some_and(|held| held.check(service, self.model()).is_err())
    }

    /// The upstreams this selection is served via; `None` leaves the choice
    /// to the service.
    pub fn via(&self) -> Option<&Via> {
        self.selected.via.as_ref()
    }

    /// The account, model and via this selection was minted for.
    pub fn choice(&self) -> Choice {
        Choice {
            account: self.account.clone(),
            model: self.selected.model.clone(),
            via: self.selected.via.clone(),
        }
    }

    /// The last reading under the account's credential; empty before one has
    /// landed.
    pub fn allowances(&self) -> Vec<Allowance> {
        self.account
            .credential()
            .map_or_default(|held| held.reading())
    }

    /// The windows of [`Self::allowances`] that newly reach a rung of
    /// `ladder`, told once per credential.
    pub(crate) fn climb_allowances(&self, ladder: &[u32]) -> Vec<Allowance> {
        self.account
            .credential()
            .map_or_default(|held| held.climb(ladder))
    }
}

/// Admit a freshly committed login to the live store.
///
/// Returns who it now is and what it is now called — the same order for every
/// front-end, since which store an account lands in and its label are provider
/// facts. The id comes back as well as the label because a label answers only
/// *which of the accounts on offer*, and a caller asking whether this is the
/// account it already holds is asking about identity, not about display.
///
/// # Errors
/// The committed account has since been signed out.
pub fn admit_login(
    holdings: &Holdings,
    login: &oauth::CredentialHandle,
) -> Result<(AccountId, String), String> {
    let mut store = holdings.store.lock_ignore_poison();
    let account = store.add_login(login)?;
    // The store's name for it, which says which account when two share an email.
    let label = identity::label(&account, &store.available());
    drop(store);
    Ok((account.id, label))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::fixture::{Peer, client};

    #[test]
    fn a_cache_lives_as_long_as_its_service_says() {
        for (service, model, lasting, minutes) in [
            ("anthropic", "claude-opus-5-6", true, Some(60)),
            ("anthropic", "claude-opus-5-6", false, Some(5)),
            ("openrouter", "anthropic/claude-opus-5.6", true, Some(60)),
            ("openrouter", "anthropic/claude-opus-5.6", false, Some(5)),
            ("openrouter", "openai/gpt-6.3-astra", false, Some(30)),
            ("openrouter", "qwen/qwen3-max", true, None),
            ("openai", "gpt-5.6", true, Some(30)),
            ("openai", "gpt-5.5-codex", true, None),
            ("openai", "gpt-oss-120b", true, None),
            ("opencode-zen", "claude-opus-5-6", true, None),
        ] {
            let provider = Provider::scripted(model, scripted::Script::new()).served_by(service);
            let life = provider.cache_life(lasting);
            assert_eq!(
                life,
                minutes.map(Duration::from_mins),
                "{model} at {service}"
            );
        }
    }

    #[tokio::test]
    async fn a_refused_connection_says_so() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let unbound = listener.local_addr().unwrap();
        drop(listener);
        let request = client().get(format!("http://{unbound}"));
        let why = fetch_json::<serde_json::Value>(request, &[], &unrecorded())
            .await
            .unwrap_err();
        let refusal = tokio::net::TcpStream::connect(unbound).await.unwrap_err();
        assert!(why.contains(&refusal.to_string()), "{why}");
    }

    #[tokio::test]
    async fn a_refusal_that_quotes_the_key_tells_none_of_it() {
        let key = Secret::from("sk-live-0123456789");
        // The key lies across the 200th character.
        let message = format!("{}{}", "a".repeat(194), key.expose());
        let peer = Peer::start().await;
        peer.reply(401, &format!(r#"{{"error":{{"message":"{message}"}}}}"#));
        let request = client().get(&peer.url);
        let why = fetch_json::<serde_json::Value>(request, &[&key], &unrecorded())
            .await
            .unwrap_err();
        assert!(why.contains("[redac") && !why.contains("sk-li"), "{why}");
    }

    #[tokio::test]
    async fn a_wrong_shaped_body_names_its_field_and_never_a_token() {
        #[derive(Debug, Deserialize)]
        #[allow(dead_code, reason = "only its refusal is read")]
        struct Reply {
            expires_in: u64,
        }
        let peer = Peer::start().await;
        peer.reply(200, r#"{"expires_in":"secret-token"}"#);
        let why = fetch_json::<Reply>(client().get(&peer.url), &[], &unrecorded())
            .await
            .unwrap_err();
        assert!(why.starts_with("unreadable response: "), "{why}");
        assert!(why.contains("expires_in"), "{why}");
        assert!(!why.contains("secret"), "{why}");
    }
}
