use super::*;
use crate::failure::{ServiceCause, StreamTimeoutKind};
use crate::provider::retry::Wait;
use genai::{ModelIden, adapter::AdapterKind};
use ral_core::data::datum::Datum;
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::json;
use std::time::Duration;

fn iden() -> ModelIden {
    ModelIden::new(AdapterKind::Anthropic, "m")
}

fn http(status: StatusCode, body: &str, headers: HeaderMap) -> genai::Error {
    genai::Error::HttpError {
        status,
        canonical_reason: status.canonical_reason().unwrap_or("").to_owned(),
        body: body.to_owned(),
        headers: Box::new(headers),
    }
}

fn classify(error: &genai::Error) -> ProviderError {
    ProviderError::from_genai(error, "configured service", "m")
}

fn stream(error: impl std::error::Error + Send + Sync + 'static) -> genai::Error {
    genai::Error::WebStream {
        model_iden: iden(),
        cause: "derived wrapper".into(),
        error: Box::new(error),
    }
}

#[test]
fn a_stream_timeout_is_transient() {
    let error = classify(&stream(genai::webc::StreamTimeout::Read));
    let ProviderError::Transient {
        cause: RetryableProviderCause::Service(cause),
        attempts: 1,
    } = error
    else {
        panic!("{error:?} is not transient")
    };
    let read = ServiceCause::StreamTimeout(StreamTimeoutKind::Read);
    assert_eq!(*cause.cause, read);
}

#[test]
fn from_genai_unknown_boxed_error_and_non_json_response_stay_terminal() {
    for error in [
        genai::Error::WebStream {
            model_iden: iden(),
            cause: "error sending request for url".into(),
            error: Box::<dyn std::error::Error + Send + Sync>::from("body timeout"),
        },
        genai::Error::WebModelCall {
            model_iden: iden(),
            webc_error: genai::webc::Error::ResponseFailedNotJson {
                content_type: "text/html".into(),
                body: "<html>200 but not JSON</html>".into(),
            },
        },
        genai::Error::ChatReqHasNoMessages { model_iden: iden() },
    ] {
        assert!(matches!(classify(&error), ProviderError::Terminal(_)));
    }
}

#[test]
fn a_status_routes_the_same_through_every_wrapper() {
    let status_of = |status, retry_after| {
        let mut headers = HeaderMap::new();
        let after = HeaderValue::from_static(retry_after);
        headers.insert(reqwest::header::RETRY_AFTER, after);
        let webc_error = || genai::webc::Error::ResponseFailedStatus {
            status,
            body: String::new(),
            headers: Box::new(headers.clone()),
        };
        [
            http(status, "", headers.clone()),
            stream(http(status, "", headers.clone())),
            genai::Error::WebModelCall {
                model_iden: iden(),
                webc_error: webc_error(),
            },
            genai::Error::WebAdapterCall {
                adapter_kind: AdapterKind::Anthropic,
                webc_error: webc_error(),
            },
        ]
        .map(|error| classify(&error))
    };
    for (after, waits) in [("7", Some(7)), ("600", None)] {
        for error in status_of(StatusCode::TOO_MANY_REQUESTS, after) {
            assert_eq!(error.status(), Some(429));
            let ProviderError::Refused(refusal) = &error else {
                panic!("{error:?} is not a refusal")
            };
            assert_eq!(refusal.limit, Limit::Rate);
            match (refusal.recovery(), waits) {
                (Recovery::InPlace(wait), Some(secs)) => {
                    assert_eq!(wait, Wait::patient(Duration::from_secs(secs)));
                }
                (Recovery::Deferred(_), None) => {
                    assert!(error.summary().starts_with("rate limited until "));
                }
                (recovery, _) => panic!("{after}: {recovery:?}"),
            }
        }
    }
    for error in status_of(StatusCode::SERVICE_UNAVAILABLE, "7") {
        assert_eq!(error.status(), Some(503));
        assert!(matches!(
            error,
            ProviderError::Transient { attempts: 1, .. }
        ));
    }
    for error in status_of(StatusCode::BAD_REQUEST, "7") {
        assert_eq!(error.status(), Some(400));
        assert!(matches!(error, ProviderError::Api { .. }));
    }
}

#[test]
fn a_refusals_reset_is_read_from_its_replys_text_through_nested_wrappers() {
    let body = r#"{"error":{"message":"slow down","detail":"retry-after: 600"}}"#;
    let reply = http(StatusCode::TOO_MANY_REQUESTS, body, HeaderMap::new());
    let error = classify(&stream(stream(reply)));
    let ProviderError::Refused(refusal) = &error else {
        panic!("{error:?} is not a refusal")
    };
    let resets_at = refusal.received + Duration::from_secs(600);
    assert_eq!(refusal.resets_at, Some(resets_at));
    assert_eq!(error.service_failure().unwrap().body(), Some(body));
    assert_eq!(
        error.summary(),
        format!("{}: slow down", refusal.headline())
    );
}

#[test]
fn from_genai_usage_limit_named_reset_and_unwaitable_quota_keep_policy() {
    let resets_at = Timestamp::now().as_second() + 5 * 3600;
    let error = classify(&http(
        StatusCode::TOO_MANY_REQUESTS,
        &json!({
            "error": { "type": "usage_limit_reached", "resets_at": resets_at, "plan_type": "plus" }
        })
        .to_string(),
        HeaderMap::new(),
    ));
    let ProviderError::Refused(refusal) = error else {
        panic!("expected refusal")
    };
    assert_eq!(refusal.limit, Limit::Allowance);
    assert_eq!(refusal.resets_at.map(Timestamp::as_second), Some(resets_at));
    assert!(matches!(refusal.recovery(), Recovery::Deferred(_)));
    for body in [
        json!({"error": {"code": "subscription_sharing_usage_limit_exceeded", "message": "You have hit your usage limit."}}),
        json!({"error": {"type": "insufficient_quota", "message": "You exceeded your quota"}}),
    ] {
        let error = classify(&http(
            StatusCode::TOO_MANY_REQUESTS,
            &body.to_string(),
            HeaderMap::new(),
        ));
        assert!(matches!(error, ProviderError::Api { .. }));
        assert_eq!(error.status(), Some(429));
    }
}

#[test]
fn a_json_reply_is_judged_by_the_status_its_body_names() {
    for (body, status, kind) in [
        (json!({"error": {"code": 429}}), Some(429), "rate limited"),
        (json!({"code": 503}), Some(503), "server error"),
        (json!({"error": {"code": 400}}), Some(400), "api error"),
        (json!({"code": 999}), Some(999), "api error"),
        (json!({"error": {"code": 99}}), None, "api error"),
        (json!({"code": 1000}), None, "api error"),
        (json!({"message": "no code"}), None, "api error"),
    ] {
        let reply = || genai::Error::ChatResponse {
            model_iden: iden(),
            body: body.clone(),
        };
        for source in [reply(), stream(reply())] {
            let error = classify(&source);
            assert_eq!(error.kind(), kind, "{body}");
            assert_eq!(error.status(), status, "{body}");
            assert_eq!(error.body().as_deref(), Some(&body));
        }
    }
    let body = json!({"type": "error", "error": {
        "type": "invalid_request_error", "code": "subscription_sharing_usage_limit_exceeded",
        "message": "try after the limit resets", "param": null
    }});
    let error = classify(&stream(genai::Error::ChatResponse {
        model_iden: iden(),
        body,
    }));
    assert!(matches!(error, ProviderError::Api { .. }));
    assert_eq!(error.summary(), "api error: try after the limit resets");
}

#[test]
fn from_genai_relay_view_preserves_original_service_reply() {
    let raw = json!({"error":{"message":"unsupported schema keyword","param":"tools","type":"invalid_request_error"}});
    let body = json!({"error":{"code":"400","message":"Provider returned error", "metadata":{"raw":raw.to_string(),"provider_name":"ModelRun"}}});
    let text = body.to_string();
    let error = classify(&http(StatusCode::BAD_REQUEST, &text, HeaderMap::new()));
    assert_eq!(error.summary(), "api error 400: unsupported schema keyword");
    assert_eq!(error.service_failure().unwrap().body(), Some(text.as_str()));
    let view = error.body().unwrap();
    let obj = error_object(&view).unwrap();
    assert_eq!(obj["param"], "tools");
    assert_eq!(obj["provider"], "ModelRun");
}

#[test]
fn an_overflow_is_read_from_every_providers_wording() {
    let raw = json!({"message": "The input (250015 tokens) is longer than the model's context length (250000 tokens)."});
    let relayed = json!({"error": {"code": "400", "message": "Provider returned error", "metadata": {
        "raw": raw.to_string(), "provider_name": "InferenceNet"
    }}});
    let error = classify(&http(
        StatusCode::BAD_REQUEST,
        &relayed.to_string(),
        HeaderMap::new(),
    ));
    assert_eq!(
        error.summary(),
        "context too long for InferenceNet: 250015 tokens sent, 250000 allowed"
    );
    for (body, counts) in [
        (
            r#"{"error":{"message":"prompt is too long: 210000 tokens > 200000 maximum"}}"#,
            Some((Some(210_000), Some(200_000))),
        ),
        (
            r#"{"error":{"type":"context_length_exceeded"}}"#,
            Some((None, None)),
        ),
        (
            r#"{"message":"input token count (31) exceeds the maximum number of tokens allowed (30)"}"#,
            Some((Some(31), Some(30))),
        ),
        (
            r#"{"message":"maximum context length is 40 tokens; requested about 41 tokens"}"#,
            Some((Some(41), Some(40))),
        ),
        (
            "prompt is too long: 21 tokens > 20 maximum",
            Some((Some(21), Some(20))),
        ),
        (
            r#"{"error":{"message":"unsupported schema keyword"}}"#,
            None,
        ),
    ] {
        let error = classify(&http(StatusCode::BAD_REQUEST, body, HeaderMap::new()));
        let read = match &error {
            ProviderError::Overflow { sent, limit, .. } => Some((*sent, *limit)),
            _ => None,
        };
        assert_eq!(read, counts, "{body}");
        assert_eq!(error.service_failure().unwrap().body(), Some(body));
    }
}

#[test]
fn refusal_held_is_unsent_and_instants_preserve_signed_subseconds() {
    let received = Timestamp::from_nanosecond(-1).unwrap();
    let resets_at = Timestamp::from_nanosecond(1_000_000_001).unwrap();
    for (limit, expected_limit) in [
        (Limit::Rate, ProviderLimit::Rate),
        (Limit::Allowance, ProviderLimit::Allowance),
    ] {
        let refusal = Refusal::held(limit, Some(resets_at), received, "service", "model");
        let projected = refusal.failure();
        assert_eq!(projected.limit, expected_limit);
        assert_eq!(
            projected.received,
            ProviderInstant {
                seconds: received.as_second(),
                subsec_nanoseconds: received.subsec_nanosecond()
            }
        );
        assert_eq!(
            projected.resets_at,
            Some(ProviderInstant {
                seconds: resets_at.as_second(),
                subsec_nanoseconds: resets_at.subsec_nanosecond()
            })
        );
        assert_eq!(
            projected.cause,
            ProviderRefusalCause::Held {
                service: "service".into(),
                model: "model".into(),
            }
        );
        assert_eq!(
            ProviderRefusal::decode(&projected.clone().encode()).unwrap(),
            projected
        );
    }
}

#[test]
fn provider_truncation_spine_has_no_depth_cap() {
    let mut error = ProviderError::stream_ended_without_end("service", "model");
    for _ in 0..256 {
        error = ProviderError::Truncated {
            cause: Box::new(CutShort::Stalled(error)),
        };
    }
    assert!(error.stall_cause().is_some());
    let projected = error.failure();
    assert_eq!(projected.context, vec![ProviderContext::Truncated; 256]);
    assert!(matches!(projected.leaf, ProviderLeaf::Transient { .. }));
    assert_eq!(
        ProviderFailure::decode(&projected.clone().encode()).unwrap(),
        projected
    );
}

#[test]
fn body_detail_preserves_ui_only_snippet_behavior() {
    for (body, expected) in [
        (
            r#"{"error":{"message":"invalid api key"}}"#,
            "invalid api key",
        ),
        (r#"{"message":"model not found"}"#, "model not found"),
        (
            "<!DOCTYPE html><html>reply</html>",
            "the endpoint returned a web page, not an error message",
        ),
        (
            "\nupstream connect error\nmore detail",
            "upstream connect error",
        ),
        ("", "the endpoint sent no detail"),
        ("  \n  ", "the endpoint sent no detail"),
    ] {
        assert_eq!(body_detail(body), expected);
    }
    let long = "x".repeat(ServiceFailure::BODY_DETAIL_CAP + 50);
    let expected = format!("{}…", "x".repeat(ServiceFailure::BODY_DETAIL_CAP));
    assert_eq!(body_detail(&long), expected);
    assert_eq!(
        body_detail(&json!({"error":{"message":long}}).to_string()),
        expected
    );
}
