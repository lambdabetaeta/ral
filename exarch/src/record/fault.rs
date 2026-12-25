//! A provider failure as an [`Event`]: its kind, its fields, and what can be done.

use super::{Event, Sign};
use crate::card::{Field, FieldVal, Mark, Span};
use crate::clock;
use crate::failure::response;
use crate::provider::{self, CutShort, ProviderError, Recovery};
use serde_json::Value;
use std::borrow::Cow;

/// What the reader can do about a failure.  Each surface spells it its own
/// way — a slash command in the TUI, a flag headless — or not at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remedy {
    Reroute,
    RaiseMaxTokens,
    SignIn,
    AskAgain,
}

/// A failure that ended its exchange reads `error <kind>`.
///
/// A stall, which kept its partial reply, `error stream stalled` under the fields of its cause.
/// Without a parsed `body` the free-text `cause`/`message` is shown honestly
/// rather than dressed as structure.
pub fn event(error: &ProviderError) -> Event {
    let (kind, fields, remedy) = match error.stall_cause() {
        Some(cause) => {
            let mut fields = error_fields(cause);
            fields.push(field("kept", "partial reply"));
            ("stream stalled".to_string(), fields, None)
        }
        None => (error.kind().to_string(), error_fields(error), remedy(error)),
    };
    let mut event = Event::new(Sign::Fault, "error", None, &kind);
    if !fields.is_empty() {
        event.beneath.push(Mark::Fields { rows: fields });
    }
    event.remedy = remedy;
    event
}

fn field(label: impl Into<String>, value: impl Into<String>) -> Field {
    Field {
        label: label.into(),
        value: FieldVal::Inline(vec![Span::plain(value)]),
    }
}

/// What can be done about `e`, derived from it and never stored.
fn remedy(e: &ProviderError) -> Option<Remedy> {
    match e {
        ProviderError::Overflow { .. } => Some(Remedy::Reroute),
        ProviderError::Truncated { cause } => match **cause {
            CutShort::OutputCap { .. } => Some(Remedy::RaiseMaxTokens),
            CutShort::Stalled(_) => None,
        },
        ProviderError::Api { .. } if matches!(e.status(), Some(401 | 403)) => Some(Remedy::SignIn),
        ProviderError::Credential(cause) if cause.requires_sign_in() => Some(Remedy::SignIn),
        ProviderError::Transient { .. } | ProviderError::Refused(_) => Some(Remedy::AskAgain),
        ProviderError::Cancelled
        | ProviderError::Api { .. }
        | ProviderError::TooLarge { .. }
        | ProviderError::Terminal(_)
        | ProviderError::Credential(_)
        | ProviderError::Unavailable(_) => None,
    }
}

/// The ordered field list under either headline.
fn error_fields(e: &ProviderError) -> Vec<Field> {
    match e {
        ProviderError::Cancelled => Vec::new(),
        ProviderError::Refused(r) => match r.recovery() {
            Recovery::InPlace(Some(wait)) => {
                Some(field("retry-after", clock::hms(wait.get().as_secs())))
            }
            Recovery::InPlace(None) => None,
            Recovery::Deferred(at) => Some(field("resets", clock::local(at))),
        }
        .into_iter()
        .chain(body_or_cause(
            e.body().as_deref(),
            provider::reset::BODY_KEYS,
            &r.cause.message,
        ))
        .collect(),
        ProviderError::Transient { cause, attempts } => {
            std::iter::once(field("attempts", attempts.to_string()))
                .chain(e.status().map(status_field))
                .chain(body_or_cause(e.body().as_deref(), &[], &cause.message))
                .collect()
        }
        ProviderError::Api { model, cause } | ProviderError::TooLarge { model, cause } => {
            let mut fs: Vec<Field> = e.status().map(status_field).into_iter().collect();
            fs.push(field("model", model.clone()));
            match e.body() {
                Some(body) => fs.extend(body_fields(&body, &[])),
                None => fs.push(field(
                    "message",
                    cause
                        .body
                        .as_deref()
                        .map_or_else(|| cause.message.clone(), response::detail),
                )),
            }
            fs
        }
        ProviderError::Overflow {
            provider,
            model,
            sent,
            limit,
            listed,
            ..
        } => {
            let tokens = |n: u64| format!("{n} tokens");
            [
                provider.clone().map(|p| field("provider", p)),
                Some(field("model", model.clone())),
                sent.map(|n| field("sent", tokens(n))),
                limit.map(|n| field("limit", tokens(n))),
                listed
                    .filter(|l| Some(*l) != *limit)
                    .map(|n| field("listed", tokens(n))),
                e.body()
                    .as_deref()
                    .filter(|_| limit.is_none())
                    .and_then(response::error_object)
                    .and_then(|o| o.get("message"))
                    .and_then(value_display)
                    .map(|m| field("message", m)),
            ]
            .into_iter()
            .flatten()
            .collect()
        }
        // [`event`] unwraps a stall's cause, so the delegation here only keeps
        // this match total.
        ProviderError::Truncated { cause } => match cause.as_ref() {
            CutShort::OutputCap { stop_reason } => {
                vec![field("stop_reason", stop_reason.clone())]
            }
            CutShort::Stalled(error) => error_fields(error),
        },
        ProviderError::Terminal(cause) => vec![field("cause", prettify(&cause.message))],
        ProviderError::Credential(cause) => std::iter::once(field("cause", cause.describe()))
            .chain(
                cause
                    .advice()
                    .into_iter()
                    .map(|advice| field("advice", advice)),
            )
            .collect(),
        ProviderError::Unavailable(cause) => vec![field("cause", cause.describe())],
    }
}

fn status_field(status: u16) -> Field {
    field("status", status.to_string())
}

/// A failure's body fields, the `consumed` keys its dedicated fields already
/// carry suppressed; the free-text `cause` when there is no body.
fn body_or_cause(body: Option<&Value>, consumed: &[&str], cause: &str) -> Vec<Field> {
    match body {
        Some(b) => body_fields(b, consumed),
        None => vec![field("cause", prettify(cause))],
    }
}

/// One JSON value as the text a field row shows, syntax stripped.  `Null`
/// carries no action, so it renders as nothing and the field is dropped.
fn value_display(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Bool(_) | Value::Number(_) => Some(v.to_string()),
        Value::Array(_) | Value::Object(_) => Some(serde_json::to_string(v).unwrap_or_default()),
    }
}

/// Flatten a parsed error `body` into ordered fields: `type` and `code` lead as
/// the machine-readable class, then the rest in the `Map`'s sorted order,
/// skipping nulls and anything already `consumed` by a dedicated field, with
/// `message` last because it is the one that wraps.
fn body_fields(body: &Value, consumed: &[&str]) -> Vec<Field> {
    let Some(obj) = response::error_object(body) else {
        return vec![];
    };
    let mut fs = Vec::new();
    for key in ["type", "code"] {
        if let Some(v) = obj.get(key).and_then(value_display) {
            fs.push(field(key, v));
        }
    }
    for (k, v) in obj {
        if matches!(k.as_str(), "type" | "code" | "message") || consumed.contains(&k.as_str()) {
            continue;
        }
        if let Some(v) = value_display(v) {
            fs.push(field(k.clone(), v));
        }
    }
    if let Some(v) = obj.get("message").and_then(value_display) {
        fs.push(field("message", v));
    }
    fs
}

/// Owned-`String` form of [`prettify_embedded_json`].
fn prettify(s: &str) -> String {
    prettify_embedded_json(s).into_owned()
}

/// Re-indent the first embedded JSON object or array in `s`, leaving the
/// surrounding text intact: providers splice a single-line body into a
/// free-text `cause`, and pretty-printing turns that wall into a nested block
/// whose newlines the wrapper honours as hard breaks.
fn prettify_embedded_json(s: &str) -> Cow<'_, str> {
    let Some(start) = s.find(['{', '[']) else {
        return Cow::Borrowed(s);
    };
    let mut stream =
        serde_json::Deserializer::from_str(&s[start..]).into_iter::<serde_json::Value>();
    let Some(Ok(value)) = stream.next() else {
        return Cow::Borrowed(s);
    };
    let Ok(pretty) = serde_json::to_string_pretty(&value) else {
        return Cow::Borrowed(s);
    };
    let end = start + stream.byte_offset();
    Cow::Owned(format!("{}{}{}", &s[..start], pretty, &s[end..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::failure::ServiceFailure;

    #[test]
    fn typed_service_evidence_renders_ordered_fields_and_derived_remedies() {
        let error = ProviderError::Api {
            model: "model-a".into(),
            cause: ServiceFailure {
                message: "HTTP 401".into(),
                status: Some(401),
                body: Some(
                    r#"{"error":{"type":"auth","code":"expired","message":"sign in"}}"#.into(),
                ),
            },
        };
        let event = event(&error);
        assert_eq!(event.head.last().expect("a head").text, "api error");
        let [Mark::Fields { rows }] = &event.beneath[..] else {
            panic!("{event:?}");
        };
        let labels: Vec<_> = rows.iter().map(|field| field.label.as_str()).collect();
        assert_eq!(labels, ["status", "model", "type", "code", "message"]);
        assert_eq!(rows[4].value.plain(), "sign in");
        assert_eq!(event.remedy, Some(Remedy::SignIn));
    }
}
