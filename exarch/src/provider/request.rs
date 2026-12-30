//! Provider-independent request shaping.

use super::pricing::{ModelCaps, Param};
use super::tls::{STREAM_HEADER_TIMEOUT, STREAM_READ_TIMEOUT};
use super::{ModelSelection, Reader, Toolset};
use genai::adapter::AdapterKind;
use genai::chat::{CacheControl, ChatMessage, ChatOptions, ReasoningEffort};
use serde::{Deserialize, Serialize};

/// What one turn asks of the model, apart from who answers it.
#[derive(Clone, Copy)]
pub(crate) struct Request<'a> {
    pub system: &'a str,
    /// The messages, as they are sent to this reader.
    pub transcript: &'a dyn Fn(&Reader) -> Vec<ChatMessage>,
    pub tools: Toolset,
    pub search: bool,
    /// Whether a Claude's cache is asked to keep this for an hour, not five minutes.
    pub lasting: bool,
    /// Requests under one key are sent to where their common beginning is cached,
    /// by a service that asks for such a key.
    pub cache_key: &'a str,
}

/// Per-selection reasoning and sampling controls. A `None` field sends no
/// option at all, unlike `ReasoningEffort::Zero` — an explicit "no reasoning".
#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tuning {
    pub effort: Option<ReasoningEffort>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
}

impl Tuning {
    /// The thinking-on tuning a fresh selection starts with.
    pub fn initial() -> Self {
        Self {
            effort: Some(ReasoningEffort::Medium),
            temperature: None,
            top_p: None,
        }
    }

    /// Masked to what `caps` admits; an empty `ModelCaps` admits everything.
    pub(super) fn masked(self, caps: &ModelCaps) -> Self {
        Self {
            effort: self.effort.filter(|_| caps.supports(Param::Reasoning)),
            temperature: self
                .temperature
                .filter(|_| caps.supports(Param::Temperature)),
            top_p: self.top_p.filter(|_| caps.supports(Param::TopP)),
        }
    }

    /// [`Self::initial`], at the rung `effort` names if it names one.
    ///
    /// # Errors
    /// Returns `Err` if `effort` names no rung on [`EFFORT_LADDER`].
    pub fn at(effort: Option<&str>) -> Result<Self, String> {
        let mut tuning = Self::initial();
        if let Some(label) = effort {
            tuning.effort = effort_by_label(label)?;
        }
        Ok(tuning)
    }
}

/// The effort ladder, ascending: `auto` sends no option, then genai's keyword
/// rungs from `zero` (explicit opt-out) up to `max`.
///
/// Exarch's `/model` picker indexes into it and draws a glyph per rung, so
/// the order is load-bearing; synod serves the same labels flat. `Budget` (a
/// raw token count, unorderable) and `Minimal` (legacy pre-gpt-5) stay off
/// it.
pub const EFFORT_LADDER: &[(&str, Option<ReasoningEffort>)] = &[
    ("auto", None),
    ("zero", Some(ReasoningEffort::Zero)),
    ("low", Some(ReasoningEffort::Low)),
    ("med", Some(ReasoningEffort::Medium)),
    ("high", Some(ReasoningEffort::High)),
    ("xhigh", Some(ReasoningEffort::XHigh)),
    ("max", Some(ReasoningEffort::Max)),
];

/// Resolve a ladder label to its effort, strictly — an unrecognised label is a
/// caller error (a stale menu choice reaching [`Tuning::at`]), never
/// a silent fallback to `auto`.
///
/// # Errors
/// Returns `Err` naming `label` and the valid rungs.
pub fn effort_by_label(label: &str) -> Result<Option<ReasoningEffort>, String> {
    EFFORT_LADDER
        .iter()
        .find(|(candidate, _)| *candidate == label)
        .map(|(_, effort)| effort.clone())
        .ok_or_else(|| {
            let valid = EFFORT_LADDER
                .iter()
                .map(|(candidate, _)| *candidate)
                .collect::<Vec<_>>()
                .join(", ");
            format!("invalid effort '{label}': expected one of: {valid}")
        })
}

/// The ladder label naming `effort`, the inverse of [`effort_by_label`], for a
/// front-end reporting which rung is in force. `None` off the ladder.
pub fn effort_label(effort: &Option<ReasoningEffort>) -> Option<&'static str> {
    EFFORT_LADDER
        .iter()
        .find(|(_, rung)| match (rung, effort) {
            (None, None) => true,
            (Some(a), Some(b)) => a.variant_name() == b.variant_name(),
            _ => false,
        })
        .map(|(label, _)| *label)
}

/// The rung a freshly-opened control lands on, read off the ladder rather than
/// restated as a literal that could drift out of step with it.
///
/// # Panics
/// Panics if [`Tuning::initial`]'s effort names no rung — this module's own
/// invariant, not a condition a caller can trigger.
pub fn default_effort_label() -> &'static str {
    effort_label(&Tuning::initial().effort)
        .expect("Tuning::initial()'s effort must appear on the effort ladder")
}

/// genai's `ReasoningEffort` has no `PartialEq`, so efforts compare by
/// [`ReasoningEffort::variant_name`] — coarser than structural equality only
/// for `Budget(u32)`, which [`EFFORT_LADDER`] never produces.
impl PartialEq for Tuning {
    fn eq(&self, other: &Self) -> bool {
        let key =
            |effort: &Option<ReasoningEffort>| effort.as_ref().map(ReasoningEffort::variant_name);
        key(&self.effort) == key(&other.effort)
            && self.temperature == other.temperature
            && self.top_p == other.top_p
    }
}

/// `OpenRouter`'s own fields: `via`'s upstreams in order and no others, and for
/// a Claude the cache mark, which genai can't put on a message there.
fn router_body(selected: &ModelSelection, mark: Option<&CacheControl>) -> serde_json::Value {
    let mut body = serde_json::json!({});
    if let Some(via) = &selected.via {
        body["provider"] = serde_json::json!({ "order": via.tags(), "allow_fallbacks": false });
    }
    if let Some(mark) = mark {
        body["cache_control"] = serde_json::json!({ "type": "ephemeral" });
        if *mark == CacheControl::Ephemeral1h {
            body["cache_control"]["ttl"] = "1h".into();
        }
    }
    body
}

/// Assemble the per-request `ChatOptions`. The four `capture_*` flags are on
/// regardless of `tuning`: `step_out_from_end` in `stream.rs` reads usage,
/// content, tool calls, and reasoning back off every `StreamEnd`. The stream's
/// liveness bounds are set on every request.
pub(super) fn complete_options(
    cache_key: &str,
    adapter: AdapterKind,
    routes: bool,
    selected: &ModelSelection,
    mark: Option<&CacheControl>,
) -> ChatOptions {
    let mut options = ChatOptions::default()
        .with_capture_usage(true)
        .with_capture_content(true)
        .with_capture_tool_calls(true)
        .with_capture_reasoning_content(true)
        .with_stream_header_timeout(STREAM_HEADER_TIMEOUT)
        .with_stream_read_timeout(STREAM_READ_TIMEOUT)
        .with_prompt_cache_key(cache_key);
    if let Some(max_tokens) = selected.max_tokens {
        options = options.with_max_tokens(max_tokens);
    }
    // Without an effort genai reads one off a name such as `qwen3-max`, and cuts it
    // from the name. These protocols can't say a budget, so genai sends nothing for one.
    let unsaid = !matches!(adapter, AdapterKind::Anthropic | AdapterKind::Gemini);
    let effort =
        (selected.tuning.effort.clone()).or_else(|| unsaid.then_some(ReasoningEffort::Budget(0)));
    if let Some(effort) = effort {
        options = options.with_reasoning_effort(effort);
    }
    if let Some(temperature) = selected.tuning.temperature {
        options = options.with_temperature(temperature);
    }
    if let Some(top_p) = selected.tuning.top_p {
        options = options.with_top_p(top_p);
    }
    if routes {
        options = options.with_extra_body(router_body(selected, mark));
    }
    options
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::fixture::{Peer, greet};
    use crate::provider::{Account, Pool, UpstreamList};
    use serde_json::json;

    #[test]
    fn at_auto_is_a_deliberate_none_not_an_absence() {
        let tuning = Tuning::at(Some("auto")).unwrap();
        assert!(tuning.effort.is_none());
        assert_ne!(tuning, Tuning::initial());
    }

    #[test]
    fn masked_keeps_only_admitted_controls() {
        let tuning = Tuning {
            effort: Some(ReasoningEffort::Medium),
            temperature: Some(0.5),
            top_p: Some(0.9),
        };
        let temperature = Tuning {
            temperature: tuning.temperature,
            ..Tuning::default()
        };
        let top_p = Tuning {
            top_p: tuning.top_p,
            ..Tuning::default()
        };
        let reasoning = Tuning {
            effort: tuning.effort.clone(),
            ..Tuning::default()
        };
        for (parameters, expected) in [
            (vec![], tuning.clone()),
            (vec!["reasoning"], reasoning),
            (vec!["temperature"], temperature),
            (vec!["top_p"], top_p),
            (vec!["tools"], Tuning::default()),
        ] {
            let caps = ModelCaps {
                supported_parameters: parameters.into_iter().map(String::from).collect(),
                ..ModelCaps::default()
            };
            assert_eq!(tuning.clone().masked(&caps), expected, "caps: {caps:?}");
        }
    }

    #[test]
    fn a_request_carries_its_cap_and_orders_its_upstreams_without_fallback() {
        let selected = ModelSelection {
            via: Some(UpstreamList::parse("deepinfra/fp8,novita").unwrap()),
            max_tokens: Some(731),
            ..ModelSelection::for_test("m")
        };
        let options = complete_options("cache", AdapterKind::OpenAI, true, &selected, None);
        assert_eq!(options.max_tokens, Some(731));
        assert_eq!(
            options.extra_body,
            Some(serde_json::json!({
                "provider": { "order": ["deepinfra/fp8", "novita"], "allow_fallbacks": false }
            }))
        );
    }

    #[test]
    fn a_router_is_sent_the_whole_name_and_a_claudes_cache_mark() {
        let engine = Pool::direct_for_test();
        let mut peer = engine.block_on(Peer::start());
        let mut account = Account::built_in("openrouter");
        account.service.endpoint = format!("{}/v1/", peer.url);
        for (model, mark) in [
            (
                "anthropic/claude-opus-5.6",
                json!({"type": "ephemeral", "ttl": "1h"}),
            ),
            ("qwen/qwen3-max", json!(null)),
        ] {
            peer.reply(400, "{}");
            greet(&engine.keyed_for_test(&account, "key", model), &|| {});
            let sent = engine.block_on(peer.request()).body;
            let sent: serde_json::Value = serde_json::from_str(&sent).unwrap();
            assert_eq!(sent["model"], model);
            assert_eq!(sent.get("reasoning_effort"), None, "{model}");
            assert_eq!(sent["cache_control"], mark, "{model}");
            assert_eq!(sent["messages"][1]["role"], "user");
        }
    }
}
