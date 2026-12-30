//! A service's failure, and what its response body says.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// What a service did wrong, and the response it did it with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceFailure {
    /// The whole sentence; a request payload or token never reaches it.
    pub message: String,
    pub status: Option<u16>,
    pub body: Option<String>,
}

impl ServiceFailure {
    /// A sentence with no response behind it.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status: None,
            body: None,
        }
    }
}

pub(crate) const BODY_DETAIL_CAP: usize = 200;

/// The error-detail object inside a provider JSON body.  `OpenAI` nests it
/// under `error`, Anthropic sends `{"type":"error","error":{…}}`, others are
/// flat: this is the single home of that convention.
pub(crate) fn error_object(body: &Value) -> Option<&Map<String, Value>> {
    body.get("error")
        .and_then(Value::as_object)
        .or_else(|| body.as_object())
}

/// The provider's own error message: `error_description` is OAuth's, `detail` that of `FastAPI`, and
/// xAI and most issuers write `error` as text.
pub(crate) fn message(body: &Value) -> Option<&str> {
    let told = error_object(body)?;
    ["message", "error_description", "detail", "error"]
        .iter()
        .filter_map(|field| told.get(*field)?.as_str())
        .find(|text| !text.trim().is_empty())
}

/// A gateway's relay envelope, replaced by the upstream body it carries.
/// `OpenRouter` answers an upstream provider's failure with a frame of its own
/// — `{"error":{"message":"Provider returned error","metadata":{"raw":"…"}}}` —
/// whose `raw` is that provider's own body, verbatim, as a JSON string.  The
/// result names the upstream as `provider` and keeps the gateway's `headers`,
/// which may say when a limit resets. A bare string is a message.
pub(crate) fn unwrap_relay(body: Value) -> Value {
    if body.is_string() {
        return json!({ "message": body });
    }
    let Some(metadata) = error_object(&body).and_then(|o| o.get("metadata")) else {
        return body;
    };
    let Some(inner) = metadata
        .get("raw")
        .and_then(Value::as_str)
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .filter(Value::is_object)
    else {
        return body;
    };
    let provider = metadata.get("provider_name").cloned();
    let headers = metadata.get("headers").cloned();
    let mut inner = unwrap_relay(inner);
    let object = if inner.get("error").is_some_and(Value::is_object) {
        inner.get_mut("error").and_then(Value::as_object_mut)
    } else {
        inner.as_object_mut()
    };
    if let Some(object) = object {
        object.extend(provider.map(|name| ("provider".into(), name)));
        object.extend(headers.map(|h| ("metadata".into(), json!({ "headers": h }))));
    }
    inner
}

/// `text` on one line, capped.
pub(crate) fn summary(text: &str) -> String {
    let mut chars = text
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .enumerate()
        .flat_map(|(index, line)| {
            let separator = if index == 0 { "" } else { "; " };
            separator.chars().chain(line.chars())
        });
    let prefix: String = chars.by_ref().take(BODY_DETAIL_CAP).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

/// The readable detail inside a raw response body: the provider's own JSON
/// error message when there is one, else the body's first line.  A web page
/// says so rather than spilling.  Every shape is capped, the parsed message
/// included: a proxy or WAF page can reflect request context, and this reaches
/// the screen and the log.
pub(crate) fn detail(body: &str) -> String {
    let trimmed = body.trim();
    let parsed = serde_json::from_str::<Value>(body).ok().map(unwrap_relay);
    let detail = match parsed.as_ref().and_then(message) {
        Some(message) => message,
        _ if trimmed.starts_with('<') => "the endpoint returned a web page, not an error message",
        _ if trimmed.is_empty() => "the endpoint sent no detail",
        _ if parsed.is_some() => "the endpoint returned JSON without an error message",
        _ => trimmed
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or_default()
            .trim(),
    };
    summary(detail)
}
