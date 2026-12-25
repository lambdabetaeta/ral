//! What a provider call failed with, and what to do about it.

#[cfg(test)]
mod tests;
mod wording;

use super::credential::{Secret, redacted};
use super::reset;
use crate::clock;
use crate::failure::{Cause, CredentialFailure, RecordingFailure, ServiceFailure, response};
use jiff::Timestamp;
use regex::Regex;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use std::{fmt, sync::LazyLock};
pub(super) use wording::{worded, worded_struck};

type Body = Box<serde_json::Value>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderError {
    Unavailable(#[serde(with = "ral_core::data::datum::as_datum")] RecordingFailure),
    Cancelled,
    Transient {
        cause: ServiceFailure,
        attempts: u32,
    },
    Refused(Refusal),
    Api {
        model: String,
        cause: ServiceFailure,
    },
    Overflow {
        model: String,
        provider: Option<String>,
        sent: Option<u64>,
        limit: Option<u64>,
        listed: Option<u64>,
        cause: Box<ServiceFailure>,
    },
    /// The request has more bytes than the service takes.
    TooLarge {
        model: String,
        cause: ServiceFailure,
    },
    Truncated {
        cause: Box<CutShort>,
    },
    Terminal(ServiceFailure),
    Credential(CredentialFailure),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Limit {
    Rate,
    Allowance,
}

impl Limit {
    pub fn label(self) -> &'static str {
        match self {
            Self::Rate => "rate limited",
            Self::Allowance => "usage limit reached",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Refusal {
    pub limit: Limit,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<Timestamp>,
    pub received: Timestamp,
    pub cause: ServiceFailure,
}

impl Refusal {
    pub fn headline(&self) -> String {
        match self.resets_at {
            Some(at) => format!("{} until {}", self.limit.label(), clock::local(at)),
            None => self.limit.label().to_string(),
        }
    }

    /// An unsent request gated by an earlier observed reset.
    pub fn held(
        limit: Limit,
        resets_at: Option<Timestamp>,
        received: Timestamp,
        service: &str,
        model: &str,
    ) -> Self {
        Self {
            limit,
            resets_at,
            received,
            cause: ServiceFailure::new(format!(
                "request to service {service:?} for model {model:?} was not sent because of an earlier limit"
            )),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(limit: Limit, resets_in: Option<std::time::Duration>) -> Self {
        let received = Timestamp::now();
        Self::held(
            limit,
            resets_in.map(|wait| received + wait),
            received,
            "fixture",
            "m",
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum CutShort {
    OutputCap { stop_reason: String },
    Stalled(ProviderError),
}

impl ProviderError {
    pub fn stall_cause(&self) -> Option<&Self> {
        match self {
            Self::Truncated { cause } => match cause.as_ref() {
                CutShort::Stalled(error) => Some(error),
                CutShort::OutputCap { .. } => None,
            },
            _ => None,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::Transient { .. } => transient_label(self.status()),
            Self::Refused(r) => r.limit.label(),
            Self::Api { .. } => "api error",
            Self::Overflow { .. } => "context too long",
            Self::TooLarge { .. } => "request too large",
            Self::Truncated { .. } => "truncated",
            Self::Terminal(_) | Self::Credential(_) => "provider error",
            Self::Unavailable(_) => "recording unavailable",
        }
    }

    pub fn stream_ended_without_end(service: &str, model: &str) -> Self {
        Self::Transient {
            cause: ServiceFailure::new(format!(
                "service {service:?} ended the stream for model {model:?} without a completion event"
            )),
            attempts: 1,
        }
    }

    /// `service` is the selected account's configured name, never inferred from
    /// an error; `secret` is what the failed request went out with.
    pub fn from_genai(error: &genai::Error, service: &str, model: &str, secret: &Secret) -> Self {
        let cause = wording::chat_failure(error, service, &[secret]);
        match Fault::of(error) {
            Fault::Response {
                status,
                headers,
                body,
            } => {
                let body = body.as_deref();
                if status == Some(StatusCode::TOO_MANY_REQUESTS) {
                    if body.is_some_and(reset::unwaitable) {
                        return Self::Api {
                            model: model.to_owned(),
                            cause,
                        };
                    }
                    let received = Timestamp::now();
                    return Self::Refused(Refusal {
                        limit: body.map_or(Limit::Rate, reset::limit),
                        resets_at: reset::at(
                            headers,
                            body,
                            cause.body.as_deref().unwrap_or_default(),
                            received,
                        ),
                        received,
                        cause,
                    });
                }
                if status.is_some_and(|status| status.is_server_error()) {
                    return Self::Transient { cause, attempts: 1 };
                }
                let text = cause.body.as_deref().unwrap_or_default();
                if status == Some(StatusCode::PAYLOAD_TOO_LARGE) || too_large(body, text) {
                    return Self::TooLarge {
                        model: model.to_owned(),
                        cause,
                    };
                }
                match overflow(body, text) {
                    Some((sent, limit)) => Self::Overflow {
                        model: model.to_owned(),
                        provider: body
                            .and_then(response::error_object)
                            .and_then(|o| o.get("provider"))
                            .and_then(serde_json::Value::as_str)
                            .map(|name| redacted(name, &[secret])),
                        sent,
                        limit,
                        listed: None,
                        cause: Box::new(cause),
                    },
                    None => Self::Api {
                        model: model.to_owned(),
                        cause,
                    },
                }
            }
            Fault::Transport => Self::Transient { cause, attempts: 1 },
            Fault::Terminal => Self::Terminal(cause),
        }
    }

    /// A refusal of a request sent without a key, saying that the key is what
    /// is missing; `var` is where one is read from.
    pub(super) fn unkeyed(self, service: &str, var: &str) -> Self {
        let Some(cause) = self
            .service_failure()
            .filter(|cause| matches!(cause.status, Some(401 | 403)))
        else {
            return self;
        };
        let message = format!(
            "service {service:?} has no key, and refused a request sent without one (HTTP {}: {}). \
             Add its key in the accounts screen, or set {var} before starting",
            cause.status.unwrap_or_default(),
            detail(cause),
        );
        Self::Terminal(ServiceFailure {
            message,
            ..cause.clone()
        })
    }

    /// The cause an agent that failed on this error reports.
    pub(crate) fn to_cause(&self) -> Cause {
        Cause::Provider {
            message: self.summary(),
            advice: self.advice(),
        }
    }

    /// What the reader can do, beyond what [`Self::summary`] says.
    fn advice(&self) -> Vec<String> {
        match self {
            Self::Credential(cause) => cause.advice(),
            Self::Unavailable(cause) => cause.advice(),
            Self::Truncated { cause } => match cause.as_ref() {
                CutShort::Stalled(inner) => inner.advice(),
                CutShort::OutputCap { .. } => Vec::new(),
            },
            Self::Transient { .. } | Self::Refused(_) => {
                vec!["a message sets the agent to work again".into()]
            }
            Self::Cancelled
            | Self::Api { .. }
            | Self::Overflow { .. }
            | Self::TooLarge { .. }
            | Self::Terminal(_) => Vec::new(),
        }
    }

    pub fn service_failure(&self) -> Option<&ServiceFailure> {
        match self {
            Self::Transient { cause, .. }
            | Self::Api { cause, .. }
            | Self::TooLarge { cause, .. }
            | Self::Terminal(cause)
            | Self::Refused(Refusal { cause, .. }) => Some(cause),
            Self::Overflow { cause, .. } => Some(cause.as_ref()),
            _ => None,
        }
    }

    /// Response status only; a reqwest transport error is not a received response.
    pub fn status(&self) -> Option<u16> {
        self.service_failure()?.status
    }

    /// The response body, any gateway envelope removed.
    pub fn body(&self) -> Option<Box<serde_json::Value>> {
        serde_json::from_str(self.service_failure()?.body.as_deref()?)
            .ok()
            .map(response::unwrap_relay)
            .map(Box::new)
    }

    pub fn summary(&self) -> String {
        let summary = match self {
            Self::Cancelled => "cancelled".into(),
            Self::Transient { cause, .. } => match cause.status {
                Some(status) => format!("server error {status}: {}", detail(cause)),
                None => format!("connection failed: {}", first_line(&cause.message)),
            },
            Self::Refused(r) => with_body_message(&r.headline(), self.body().as_deref()),
            Self::Api { model, cause } => {
                let status = cause.status.map_or_else(String::new, |s| format!(" {s}"));
                format!("api error{status} for model {model:?}: {}", detail(cause))
            }
            Self::Overflow {
                model,
                provider,
                sent,
                limit,
                ..
            } => {
                let host = provider
                    .as_deref()
                    .map_or(String::new(), |p| format!(" on {p}"));
                let counts = match (sent, limit) {
                    (Some(s), Some(l)) => format!(": {s} tokens sent, {l} allowed"),
                    (Some(s), None) => format!(": {s} tokens sent"),
                    (None, Some(l)) => format!(": {l} tokens allowed"),
                    (None, None) => String::new(),
                };
                format!("context too long for model {model:?}{host}{counts}")
            }
            Self::TooLarge { model, cause } => {
                format!("request too large for model {model:?}: {}", detail(cause))
            }
            Self::Truncated { cause } => format!("reply cut off: {}", cause.summary()),
            Self::Terminal(cause) => first_line(&cause.message).to_owned(),
            Self::Credential(cause) => first_line(&cause.describe()).to_owned(),
            Self::Unavailable(cause) => first_line(&cause.describe()).to_owned(),
        };
        summary
            .split(['\r', '\n'])
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("; ")
    }
}

impl CutShort {
    pub fn summary(&self) -> String {
        match self {
            Self::OutputCap { stop_reason } => {
                format!("output cap ({})", response::summary(stop_reason))
            }
            Self::Stalled(cause) => format!("stream stalled ({})", cause.summary()),
        }
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.summary())
    }
}
impl std::error::Error for ProviderError {}

/// What recovery policy reads of a live error.
enum Fault<'a> {
    Response {
        status: Option<StatusCode>,
        headers: Option<&'a reqwest::header::HeaderMap>,
        body: Option<Body>,
    },
    Transport,
    Terminal,
}

impl<'a> Fault<'a> {
    fn of(error: &'a genai::Error) -> Self {
        match error {
            genai::Error::HttpError {
                status,
                headers,
                body,
                ..
            } => Self::http(*status, Some(headers), body),
            genai::Error::WebModelCall { webc_error, .. }
            | genai::Error::WebAdapterCall { webc_error, .. } => Self::of_webc(webc_error),
            genai::Error::WebStream { error, .. } => Self::of_boxed(error.as_ref()),
            genai::Error::ChatResponse { body, .. } => Self::Response {
                status: body_status(body),
                headers: None,
                body: Some(Box::new(response::unwrap_relay(body.clone()))),
            },
            genai::Error::ChatReqHasNoMessages { .. }
            | genai::Error::LastChatMessageIsNotUser { .. }
            | genai::Error::MessageRoleNotSupported { .. }
            | genai::Error::MessageContentTypeNotSupported { .. }
            | genai::Error::JsonModeWithoutInstruction
            | genai::Error::VerbosityParsing { .. }
            | genai::Error::ReasoningParsingError { .. }
            | genai::Error::ServiceTierParsing { .. }
            | genai::Error::PromptCacheRetentionParsing { .. }
            | genai::Error::NoChatResponse { .. }
            | genai::Error::InvalidJsonResponseElement { .. }
            | genai::Error::RequiresApiKey { .. }
            | genai::Error::NoAuthResolver { .. }
            | genai::Error::NoAuthData { .. }
            | genai::Error::ModelMapperFailed { .. }
            | genai::Error::ChatResponseGeneration { .. }
            | genai::Error::StreamParse { .. }
            | genai::Error::StreamResponseNotSse { .. }
            | genai::Error::Resolver { .. }
            | genai::Error::AdapterNotSupported { .. }
            | genai::Error::CacheBreakpointNoEligibleContent { .. }
            | genai::Error::AdapterKindMismatch { .. }
            | genai::Error::Internal(_)
            | genai::Error::ClientBuildFail { .. }
            | genai::Error::JsonValueExt(_)
            | genai::Error::SerdeJson(_) => Self::Terminal,
        }
    }

    fn of_webc(error: &'a genai::webc::Error) -> Self {
        match error {
            genai::webc::Error::ResponseFailedStatus {
                status,
                headers,
                body,
            } => Self::http(*status, Some(headers), body),
            genai::webc::Error::Reqwest(error) => Self::of_reqwest(error),
            genai::webc::Error::ResponseFailedNotJson { .. }
            | genai::webc::Error::ResponseFailedInvalidJson { .. }
            | genai::webc::Error::JsonValueExt(_) => Self::Terminal,
        }
    }

    fn of_boxed(error: &'a (dyn std::error::Error + 'static)) -> Self {
        if let Some(error) = error.downcast_ref::<genai::Error>() {
            return Self::of(error);
        }
        if error.is::<genai::webc::StreamTimeout>() {
            return Self::Transport;
        }
        if let Some(error) = error.downcast_ref::<reqwest::Error>() {
            return Self::of_reqwest(error);
        }
        Self::Terminal
    }

    fn of_reqwest(error: &reqwest::Error) -> Self {
        if error.is_connect()
            || error.is_timeout()
            || error.is_request()
            || error.is_body()
            || error.is_decode()
        {
            Self::Transport
        } else {
            Self::Terminal
        }
    }

    fn http(
        status: StatusCode,
        headers: Option<&'a reqwest::header::HeaderMap>,
        body: &str,
    ) -> Self {
        Self::Response {
            status: Some(status),
            headers,
            body: serde_json::from_str(body)
                .ok()
                .map(response::unwrap_relay)
                .map(Box::new),
        }
    }
}
/// `OpenAI`'s name for a context overflow, and `llama.cpp`'s, which comes with
/// the counts as fields.
const OVERFLOW_NAMES: [&str; 2] = ["context_length_exceeded", "exceed_context_size_error"];

/// Each provider's phrasing of a context overflow, naming `sent` and `limit`.
static OVERFLOW_PHRASINGS: LazyLock<[Regex; 6]> = LazyLock::new(|| {
    [
        r"input \((?<sent>\d+) tokens\) is longer than the model's context length \((?<limit>\d+) tokens\)",
        r"maximum context length is (?<limit>\d+) tokens.*?(?:resulted in|requested(?: about)?) (?<sent>\d+) tokens",
        r"maximum prompt length is (?<limit>\d+) but the request contains (?<sent>\d+) tokens",
        r"prompt is too long: (?<sent>\d+) tokens > (?<limit>\d+) maximum",
        r"Range of input length should be \[1, (?<limit>\d+)\]",
        r"input token count \((?<sent>\d+)\) exceeds the maximum number of tokens allowed \((?<limit>\d+)\)",
    ]
    .map(|p| Regex::new(&format!("(?is){p}")).expect("a phrasing is a regex"))
});

/// Gemini and `OpenCode` Go say in words what others say by status 413.
fn too_large(body: Option<&serde_json::Value>, msg: &str) -> bool {
    let text = body.and_then(response::message).unwrap_or(msg);
    text.contains("payload size exceeds the limit") || text.contains("decoded body exceeds")
}

/// `(sent, limit)` when an error body is a context overflow: a known phrasing
/// matched, or the body's own `type`/`code` says so.
fn overflow(body: Option<&serde_json::Value>, msg: &str) -> Option<(Option<u64>, Option<u64>)> {
    let text = body.and_then(response::message).unwrap_or(msg);
    let count = |c: &regex::Captures, name| c.name(name).and_then(|m| m.as_str().parse().ok());
    OVERFLOW_PHRASINGS
        .iter()
        .find_map(|re| re.captures(text))
        .map(|c| (count(&c, "sent"), count(&c, "limit")))
        .or_else(|| {
            let o = response::error_object(body?)?;
            let tokens = |key| o.get(key).and_then(serde_json::Value::as_u64);
            ["type", "code"]
                .iter()
                .filter_map(|key| o.get(*key)?.as_str())
                .any(|name| OVERFLOW_NAMES.contains(&name))
                .then(|| (tokens("n_prompt_tokens"), tokens("n_ctx")))
        })
}

/// The status an error body names, nested or flat: an error that comes within a
/// stream has no other.
fn body_status(body: &serde_json::Value) -> Option<StatusCode> {
    let object = response::error_object(body)?;
    ["code", "type"].iter().find_map(|key| {
        let code = match object.get(*key)? {
            serde_json::Value::Number(code) => u16::try_from(code.as_u64()?).ok()?,
            serde_json::Value::String(name) => {
                name.parse().ok().or_else(|| documented_status(name))?
            }
            _ => return None,
        };
        StatusCode::from_u16(code).ok()
    })
}

/// The status that Anthropic's and `OpenAI`'s documents give an error's name.
fn documented_status(name: &str) -> Option<u16> {
    Some(match name {
        "invalid_request_error" | "invalid_prompt" | "context_length_exceeded" => 400,
        "authentication_error" | "invalid_api_key" => 401,
        "billing_error" => 402,
        "permission_error" => 403,
        "not_found_error" | "model_not_found" => 404,
        "request_too_large" => 413,
        "rate_limit_error"
        | "rate_limit_exceeded"
        | "usage_limit_reached"
        | "insufficient_quota" => 429,
        "api_error" | "server_error" => 500,
        "server_is_overloaded" | "slow_down" => 503,
        "timeout_error" => 504,
        "overloaded_error" => 529,
        _ => return None,
    })
}

/// `Transient`'s kind label, shared with the TUI's structured renderer: a 5xx
/// response is a server failure, anything without a status never got one — a
/// dropped connection, a timeout, a silent stream.
pub(crate) fn transient_label(status: Option<u16>) -> &'static str {
    if status.is_some() {
        "server error"
    } else {
        "connection failed"
    }
}

fn detail(cause: &ServiceFailure) -> String {
    cause
        .body
        .as_deref()
        .map_or_else(|| response::summary(&cause.message), response::detail)
}

/// The kind label, suffixed with the provider's own JSON message when the body
/// carries one: `rate limited: Weekly usage limit reached…`.
fn with_body_message(kind: &str, body: Option<&serde_json::Value>) -> String {
    match body
        .and_then(response::message)
        .map(response::summary)
        .filter(|message| !message.is_empty())
    {
        Some(message) => format!("{kind}: {message}"),
        None => kind.to_string(),
    }
}

fn first_line(s: &str) -> &str {
    s.lines().next().unwrap_or(s).trim_end()
}
