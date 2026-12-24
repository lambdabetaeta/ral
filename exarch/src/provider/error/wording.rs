//! The one wording of a provider failure, from the library's live error.

use crate::failure::{ServiceFailure, response};
use crate::provider::credential::{Secret, redacted};
use genai::{ModelIden, resolver, webc};
use reqwest::StatusCode;
use reqwest::header::{HeaderMap, SET_COOKIE};
use std::{error::Error, fmt, io};

/// A chat call's failure, under the selected account's configured name.
pub(super) fn chat_failure(
    error: &genai::Error,
    service: &str,
    secrets: &[&Secret],
) -> ServiceFailure {
    under(
        &format!("service {service:?} could not complete the chat request"),
        genai_error(error, secrets),
    )
}

/// [`worded_struck`] where no request carried a secret.
pub(in crate::provider) fn worded(error: &(dyn Error + 'static)) -> ServiceFailure {
    worded_struck(error, &[])
}

/// `error` and everything it wraps. A genai error at any depth is worded by
/// its own arm, never by its `Display`, which can carry the request. Every text
/// that is not ours has `secrets` struck from it before it is cut.
pub(in crate::provider) fn worded_struck(
    error: &(dyn Error + 'static),
    secrets: &[&Secret],
) -> ServiceFailure {
    if let Some(error) = error.downcast_ref::<genai::Error>() {
        return genai_error(error, secrets);
    }
    if let Some(error) = error.downcast_ref::<webc::Error>() {
        return webc_error(error, secrets);
    }
    // `io::Error` shows what it holds as its own, and omits it from `source`.
    if let Some(held) = error
        .downcast_ref::<io::Error>()
        .and_then(io::Error::get_ref)
    {
        return worded_struck(held, secrets);
    }
    let own = summary(&error.to_string(), secrets);
    match error.source() {
        Some(source) => under(&own, worded_struck(source, secrets)),
        None => ServiceFailure::new(own),
    }
}

fn under(context: &str, cause: ServiceFailure) -> ServiceFailure {
    ServiceFailure {
        message: format!("{context}: {}", cause.message),
        ..cause
    }
}

fn summary(text: &str, secrets: &[&Secret]) -> String {
    response::summary(&redacted(text, secrets))
}

/// Exhaustive: a new variant could carry a payload.
fn genai_error(error: &genai::Error, secrets: &[&Secret]) -> ServiceFailure {
    use genai::Error as E;
    let said = ServiceFailure::new;
    match error {
        E::JsonValueExt(cause) => unexpected_json(cause, secrets),
        E::WebAdapterCall {
            adapter_kind,
            webc_error: cause,
        } => under(
            &format!("calling the {adapter_kind} adapter"),
            webc_error(cause, secrets),
        ),
        E::WebModelCall {
            model_iden,
            webc_error: cause,
        } => under(
            &format!("calling {}", model(model_iden)),
            webc_error(cause, secrets),
        ),
        // genai's `cause` text is the source's derived `Display`.
        E::WebStream {
            model_iden,
            error: source,
            cause: _,
        } => under(
            &format!("streaming from {}", model(model_iden)),
            worded_struck(source.as_ref(), secrets),
        ),
        E::HttpError {
            status,
            body,
            headers,
            canonical_reason: _,
        } => http(*status, body, headers, secrets),
        E::StreamResponseNotSse {
            status,
            content_type,
            body,
        } => not_the_form(
            "an event stream",
            Some(*status),
            content_type,
            body,
            secrets,
        ),
        E::ChatResponse { model_iden, body } => {
            let status =
                super::json_status_code(body).filter(|code| StatusCode::from_u16(*code).is_ok());
            let body = redacted(&body.to_string(), secrets);
            ServiceFailure {
                message: format!(
                    "{} returned an error: {}",
                    model(model_iden),
                    response::detail(&body)
                ),
                status,
                body: Some(body),
            }
        }
        E::ChatResponseGeneration {
            model_iden,
            response_body,
            cause,
            request_payload: _,
        } => {
            let body = redacted(&response_body.to_string(), secrets);
            ServiceFailure {
                message: format!(
                    "could not generate a chat response for {}: {}; {}",
                    model(model_iden),
                    summary(cause, secrets),
                    response::detail(&body)
                ),
                status: None,
                body: Some(body),
            }
        }
        E::StreamParse {
            model_iden,
            serde_error,
        } => under(
            &format!("could not parse the stream from {}", model(model_iden)),
            worded_struck(serde_error, secrets),
        ),
        E::ModelMapperFailed { model_iden, cause } => said(format!(
            "could not map {}: {}",
            model(model_iden),
            redacted(&resolution(cause), secrets)
        )),
        E::Resolver {
            model_iden,
            resolver_error,
        } => said(format!(
            "could not resolve authentication for {}: {}",
            model(model_iden),
            redacted(&resolution(resolver_error), secrets)
        )),
        E::AdapterKindMismatch {
            bound,
            requested,
            model,
        } => said(format!(
            "the client is bound to {bound}, but model {model:?} resolved to {requested}; remove the model's adapter namespace or use a client without a fixed adapter"
        )),
        E::ChatReqHasNoMessages { model_iden } => said(format!(
            "the chat request for {} has no messages",
            model(model_iden)
        )),
        E::VerbosityParsing { actual } => said(format!(
            "invalid verbosity {actual:?}; expected low, medium, or high"
        )),
        E::ReasoningParsingError { actual } => said(format!(
            "invalid reasoning setting {actual:?}; expected zero, none, low, medium, high, xhigh, max, minimal, or a token budget from 0 to 4294967295"
        )),
        E::ServiceTierParsing { actual } => said(format!(
            "invalid service tier {actual:?}; expected flex, auto, or default"
        )),
        E::LastChatMessageIsNotUser { .. }
        | E::MessageRoleNotSupported { .. }
        | E::MessageContentTypeNotSupported { .. }
        | E::JsonModeWithoutInstruction
        | E::PromptCacheRetentionParsing { .. }
        | E::NoChatResponse { .. }
        | E::InvalidJsonResponseElement { .. }
        | E::RequiresApiKey { .. }
        | E::NoAuthResolver { .. }
        | E::NoAuthData { .. }
        | E::AdapterNotSupported { .. }
        | E::CacheBreakpointNoEligibleContent { .. }
        | E::Internal(_)
        | E::ClientBuildFail { .. }
        | E::SerdeJson(_) => said(
            redacted(&error.to_string(), secrets)
                .lines()
                .collect::<Vec<_>>()
                .join(" "),
        ),
    }
}

/// `value_ext`'s `Display` is its `Debug`.
fn unexpected_json(cause: &impl fmt::Display, secrets: &[&Secret]) -> ServiceFailure {
    ServiceFailure::new(format!(
        "the response JSON is not as expected: {}",
        summary(&cause.to_string(), secrets)
    ))
}

fn webc_error(error: &webc::Error, secrets: &[&Secret]) -> ServiceFailure {
    use webc::Error as E;
    match error {
        E::ResponseFailedStatus {
            status,
            body,
            headers,
        } => http(*status, body, headers, secrets),
        E::ResponseFailedNotJson { content_type, body } => {
            not_the_form("a JSON response", None, content_type, body, secrets)
        }
        E::ResponseFailedInvalidJson { body, cause } => {
            let body = redacted(body, secrets);
            ServiceFailure {
                message: format!(
                    "the response is not valid JSON: {}; {}",
                    summary(cause, secrets),
                    response::detail(&body)
                ),
                status: None,
                body: Some(body),
            }
        }
        E::JsonValueExt(cause) => unexpected_json(cause, secrets),
        E::Reqwest(cause) => worded_struck(cause, secrets),
    }
}

/// A success response whose body is not what the request asked for.
fn not_the_form(
    expected: &str,
    status: Option<StatusCode>,
    content_type: &str,
    body: &str,
    secrets: &[&Secret],
) -> ServiceFailure {
    let content_type = redacted(content_type, secrets);
    let body = redacted(body, secrets);
    let answered = status.map_or_else(String::new, |status| format!("HTTP {}: ", status.as_u16()));
    ServiceFailure {
        message: format!(
            "{answered}expected {expected}, got content type {content_type:?}: {}",
            response::detail(&body)
        ),
        status: status.map(|status| status.as_u16()),
        body: Some(body),
    }
}

/// A received status, its body's detail and its headers, sorted by name; a
/// cookie is a credential, so none is told.
fn http(
    status: StatusCode,
    body: &str,
    headers: &HeaderMap,
    secrets: &[&Secret],
) -> ServiceFailure {
    let told = |value: &[u8]| {
        let text = String::from_utf8_lossy(value);
        let struck = redacted(&text, secrets);
        let bytes = if struck == text {
            value
        } else {
            struck.as_bytes()
        };
        bytes.escape_ascii().to_string()
    };
    let mut names: Vec<_> = (headers.keys())
        .filter(|name| **name != SET_COOKIE)
        .collect();
    names.sort_unstable_by_key(|name| name.as_str());
    let headers: Vec<_> = names
        .into_iter()
        .flat_map(|name| {
            headers
                .get_all(name)
                .iter()
                .map(move |value| format!("{name}: \"{}\"", told(value.as_bytes())))
        })
        .collect();
    let headers = if headers.is_empty() {
        String::new()
    } else {
        format!("; response headers: {}", headers.join(", "))
    };
    let status = status.as_u16();
    let body = redacted(body, secrets);
    ServiceFailure {
        message: format!("HTTP {status}: {}{headers}", response::detail(&body)),
        status: Some(status),
        body: Some(body),
    }
}

fn model(iden: &ModelIden) -> String {
    format!("{} model {:?}", iden.adapter_kind, iden.model_name.as_str())
}

/// `resolver::Error`'s `Display` is its `Debug`.
fn resolution(error: &resolver::Error) -> String {
    match error {
        resolver::Error::ApiKeyEnvNotFound { env_name } => {
            format!("API key environment variable {env_name:?} is not set")
        }
        resolver::Error::ResolverAuthDataNotSingleValue => {
            "authentication data must be a single value".to_owned()
        }
        resolver::Error::Custom(detail) => detail.clone(),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
