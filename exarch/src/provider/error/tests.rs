use super::*;
use genai::{ModelIden, adapter::AdapterKind};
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
    ProviderError::from_genai(error, "configured service", "m", &"unsent".into())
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
    let ProviderError::Transient { cause, attempts: 1 } = error else {
        panic!("{error:?} is not transient")
    };
    assert_eq!(
        cause.message,
        "service \"configured service\" could not complete the chat request: \
         streaming from Anthropic model \"m\": model response body read timed out"
    );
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
    for (after, deferred) in [("7", false), ("601", true)] {
        for error in status_of(StatusCode::TOO_MANY_REQUESTS, after) {
            assert_eq!(error.status(), Some(429));
            let ProviderError::Refused(refusal) = &error else {
                panic!("{error:?} is not a refusal")
            };
            assert_eq!(refusal.limit, Limit::Rate);
            assert_eq!(refusal.deferred().is_some(), deferred);
            assert!(error.summary().starts_with("rate limited until "));
        }
    }
    for error in status_of(StatusCode::SERVICE_UNAVAILABLE, "7") {
        assert_eq!(error.status(), Some(503));
        assert!(matches!(
            error,
            ProviderError::Transient { attempts: 1, .. }
        ));
    }
    let unreadable = http(StatusCode::BAD_GATEWAY, "no upstream", HeaderMap::new());
    let told = classify(&unreadable).summary();
    assert_eq!(told, "server error 502: no upstream");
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
    assert_eq!(error.service_failure().unwrap().body.as_deref(), Some(body));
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
    assert_eq!(refusal.deferred(), refusal.resets_at);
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
    let anthropic = |name| json!({"type": "error", "error": {"type": name, "message": "m"}});
    let openai = |code| json!({"code": code, "message": "m"});
    for (body, status, kind) in [
        (anthropic("overloaded_error"), Some(529), "server error"),
        (anthropic("api_error"), Some(500), "server error"),
        (anthropic("rate_limit_error"), Some(429), "rate limited"),
        (anthropic("authentication_error"), Some(401), "api error"),
        (
            anthropic("request_too_large"),
            Some(413),
            "request too large",
        ),
        (openai("server_error"), Some(500), "server error"),
        (openai("rate_limit_exceeded"), Some(429), "rate limited"),
        (openai("insufficient_quota"), Some(429), "api error"),
        (
            openai("context_length_exceeded"),
            Some(400),
            "context too long",
        ),
        (openai("invalid_prompt"), Some(400), "api error"),
        (openai("of_no_document"), None, "api error"),
        (
            json!({"type": "tokens", "code": "rate_limit_exceeded"}),
            Some(429),
            "rate limited",
        ),
        (
            json!({"type": "server_error", "code": null}),
            Some(500),
            "server error",
        ),
        (json!({"error": {"code": "503"}}), Some(503), "server error"),
        (json!({"error": {"code": 429}}), Some(429), "rate limited"),
        (json!({"code": 503}), Some(503), "server error"),
        (json!({"code": 408}), Some(408), "server error"),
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
    assert_eq!(
        error.summary(),
        r#"api error 400 for model "m": try after the limit resets"#
    );
}

#[test]
fn a_bare_string_in_a_stream_frame_is_the_message() {
    let error = classify(&stream(genai::Error::ChatResponse {
        model_iden: iden(),
        body: json!("model requires more memory"),
    }));
    assert_eq!(
        error.summary(),
        r#"api error for model "m": model requires more memory"#
    );
    assert_eq!(
        error.body().as_deref(),
        Some(&json!({"message": "model requires more memory"}))
    );
}

#[test]
fn a_relayed_refusal_keeps_its_reset() {
    let body = json!({"error": {"message": "Provider returned error", "metadata": {
        "raw": json!({"error": {"message": "slow down"}}).to_string(),
        "headers": {"X-RateLimit-Reset": "4102444800000"}
    }}});
    let error = classify(&http(
        StatusCode::TOO_MANY_REQUESTS,
        &body.to_string(),
        HeaderMap::new(),
    ));
    let ProviderError::Refused(refusal) = error else {
        panic!("{error:?}");
    };
    assert_eq!(
        refusal.resets_at,
        Some(jiff::Timestamp::from_second(4_102_444_800).unwrap())
    );
}

#[test]
fn from_genai_relay_view_preserves_original_service_reply() {
    let raw = json!({"error":{"message":"unsupported schema keyword","param":"tools","type":"invalid_request_error"}});
    let body = json!({"error":{"code":"400","message":"Provider returned error", "metadata":{"raw":raw.to_string(),"provider_name":"ModelRun"}}});
    let text = body.to_string();
    let error = classify(&http(StatusCode::BAD_REQUEST, &text, HeaderMap::new()));
    assert_eq!(
        error.summary(),
        r#"api error 400 for model "m": unsupported schema keyword"#
    );
    assert_eq!(
        error.service_failure().unwrap().body.as_deref(),
        Some(text.as_str())
    );
    let view = error.body().unwrap();
    let obj = response::error_object(&view).unwrap();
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
        r#"context too long for model "m" on InferenceNet: 250015 tokens sent, 250000 allowed"#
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
            r#"{"code":"invalid","error":"This model's maximum prompt length is 50 but the request contains 51 tokens."}"#,
            Some((Some(51), Some(50))),
        ),
        (
            r#"{"error":{"code":400,"message":"the request exceeds the available context size","type":"exceed_context_size_error","n_prompt_tokens":61,"n_ctx":60}}"#,
            Some((Some(61), Some(60))),
        ),
        (
            r#"{"error":{"message":"Range of input length should be [1, 70]","type":"invalid_request_error"}}"#,
            Some((None, Some(70))),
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
            r#"{"error":"Bad Request","details":"maximum context length is 80 tokens, you requested 81 tokens"}"#,
            Some((Some(81), Some(80))),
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
        assert_eq!(error.service_failure().unwrap().body.as_deref(), Some(body));
    }
}

#[test]
fn a_request_too_heavy_is_told_from_a_context_too_long() {
    for (status, body) in [
        (StatusCode::PAYLOAD_TOO_LARGE, "{}"),
        (
            StatusCode::BAD_REQUEST,
            r#"{"error":{"message":"Request payload size exceeds the limit: 20971520 bytes."}}"#,
        ),
        (
            StatusCode::BAD_REQUEST,
            r#"{"error":{"message":"Upstream request failed: decoded body exceeds 50331648 bytes"}}"#,
        ),
    ] {
        let error = classify(&http(status, body, HeaderMap::new()));
        assert!(matches!(error, ProviderError::TooLarge { .. }), "{error:?}");
        assert_eq!(error.kind(), "request too large");
    }
}

#[test]
fn a_held_request_is_a_refusal_with_no_response() {
    let received = Timestamp::from_nanosecond(-1).unwrap();
    let held = Refusal::held(Limit::Rate, None, received, "service", "model");
    let error = ProviderError::Refused(held);
    assert_eq!((error.status(), error.body()), (None, None));
    assert_eq!(
        error.service_failure().unwrap().message,
        "request to service \"service\" for model \"model\" was not sent because of an earlier limit"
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
            r#"{"code":"not-found","error":"no such model"}"#,
            "no such model",
        ),
        (r#"{"error":"a_code","error_description":"why"}"#, "why"),
        (r#"{"error":{"message":" ","detail":"why"}}"#, "why"),
        (
            r#"{"detail":[{"msg":"why"}]}"#,
            "the endpoint returned JSON without an error message",
        ),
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
        assert_eq!(response::detail(body), expected);
    }
    let long = "x".repeat(response::BODY_DETAIL_CAP + 50);
    let expected = format!("{}…", "x".repeat(response::BODY_DETAIL_CAP));
    assert_eq!(response::detail(&long), expected);
    assert_eq!(
        response::detail(&json!({"error":{"message":long}}).to_string()),
        expected
    );
}
