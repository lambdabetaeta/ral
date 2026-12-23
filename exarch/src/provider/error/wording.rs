//! The one wording of a provider failure, from the library's live error.

use crate::failure::{ServiceFailure, response};
use genai::{ModelIden, resolver, webc};
use reqwest::StatusCode;
use reqwest::header::{HeaderMap, SET_COOKIE};
use std::{error::Error, fmt, io};

/// A chat call's failure, under the selected account's configured name.
pub(super) fn chat_failure(error: &genai::Error, service: &str) -> ServiceFailure {
    under(
        &format!("service {service:?} could not complete the chat request"),
        genai_error(error),
    )
}

/// `error` and everything it wraps. A genai error at any depth is worded by
/// its own arm, never by its `Display`, which can carry the request.
pub(in crate::provider) fn worded(error: &(dyn Error + 'static)) -> ServiceFailure {
    if let Some(error) = error.downcast_ref::<genai::Error>() {
        return genai_error(error);
    }
    if let Some(error) = error.downcast_ref::<webc::Error>() {
        return webc_error(error);
    }
    // `io::Error` shows what it holds as its own, and omits it from `source`.
    if let Some(held) = error
        .downcast_ref::<io::Error>()
        .and_then(io::Error::get_ref)
    {
        return worded(held);
    }
    let own = response::summary(&error.to_string());
    match error.source() {
        Some(source) => under(&own, worded(source)),
        None => ServiceFailure::new(own),
    }
}

fn under(context: &str, cause: ServiceFailure) -> ServiceFailure {
    ServiceFailure {
        message: format!("{context}: {}", cause.message),
        ..cause
    }
}

/// Exhaustive: a new variant could carry a payload.
fn genai_error(error: &genai::Error) -> ServiceFailure {
    use genai::Error as E;
    let said = ServiceFailure::new;
    match error {
        E::JsonValueExt(cause) => unexpected_json(cause),
        E::WebAdapterCall {
            adapter_kind,
            webc_error: cause,
        } => under(
            &format!("calling the {adapter_kind} adapter"),
            webc_error(cause),
        ),
        E::WebModelCall {
            model_iden,
            webc_error: cause,
        } => under(&format!("calling {}", model(model_iden)), webc_error(cause)),
        // genai's `cause` text is the source's derived `Display`.
        E::WebStream {
            model_iden,
            error: source,
            cause: _,
        } => under(
            &format!("streaming from {}", model(model_iden)),
            worded(source.as_ref()),
        ),
        E::HttpError {
            status,
            body,
            headers,
            canonical_reason: _,
        } => http(*status, body, headers),
        E::ChatResponse { model_iden, body } => {
            let status =
                super::json_status_code(body).filter(|code| StatusCode::from_u16(*code).is_ok());
            let body = body.to_string();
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
            let body = response_body.to_string();
            ServiceFailure {
                message: format!(
                    "could not generate a chat response for {}: {}; {}",
                    model(model_iden),
                    response::summary(cause),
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
            worded(serde_error),
        ),
        E::ModelMapperFailed { model_iden, cause } => said(format!(
            "could not map {}: {}",
            model(model_iden),
            resolution(cause)
        )),
        E::Resolver {
            model_iden,
            resolver_error,
        } => said(format!(
            "could not resolve authentication for {}: {}",
            model(model_iden),
            resolution(resolver_error)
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
        | E::SerdeJson(_) => said(error.to_string().lines().collect::<Vec<_>>().join(" ")),
    }
}

/// `value_ext`'s `Display` is its `Debug`.
fn unexpected_json(cause: &impl fmt::Display) -> ServiceFailure {
    ServiceFailure::new(format!(
        "the response JSON is not as expected: {}",
        response::summary(&cause.to_string())
    ))
}

fn webc_error(error: &webc::Error) -> ServiceFailure {
    use webc::Error as E;
    match error {
        E::ResponseFailedStatus {
            status,
            body,
            headers,
        } => http(*status, body, headers),
        E::ResponseFailedNotJson { content_type, body } => ServiceFailure {
            message: format!(
                "expected a JSON response, got content type {content_type:?}: {}",
                response::detail(body)
            ),
            status: None,
            body: Some(body.clone()),
        },
        E::ResponseFailedInvalidJson { body, cause } => ServiceFailure {
            message: format!(
                "the response is not valid JSON: {}; {}",
                response::summary(cause),
                response::detail(body)
            ),
            status: None,
            body: Some(body.clone()),
        },
        E::JsonValueExt(cause) => unexpected_json(cause),
        E::Reqwest(cause) => worded(cause),
    }
}

/// A received status, its body's detail and its headers, sorted by name; a
/// cookie is a credential, so none is told.
fn http(status: StatusCode, body: &str, headers: &HeaderMap) -> ServiceFailure {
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
                .map(move |value| format!("{name}: \"{}\"", value.as_bytes().escape_ascii()))
        })
        .collect();
    let headers = if headers.is_empty() {
        String::new()
    } else {
        format!("; response headers: {}", headers.join(", "))
    };
    let status = status.as_u16();
    ServiceFailure {
        message: format!("HTTP {status}: {}{headers}", response::detail(body)),
        status: Some(status),
        body: Some(body.to_owned()),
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
