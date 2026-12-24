use super::*;
use crate::provider::error::ProviderError;
use crate::provider::fixture::{Peer, client};
use crate::record::Forensic;
use genai::adapter::AdapterKind;
use reqwest::header::HeaderValue;
use serde_json::json;
use std::{fmt, time::Duration};

type Foreign = Box<dyn Error + Send + Sync>;

fn iden() -> ModelIden {
    ModelIden::new(AdapterKind::Anthropic, "m")
}

/// An error this crate has no arm for.
#[derive(Debug)]
struct Wrapper(&'static str, Foreign);

impl fmt::Display for Wrapper {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl Error for Wrapper {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.1.as_ref())
    }
}

fn stream(source: impl Into<Foreign>) -> genai::Error {
    genai::Error::WebStream {
        model_iden: iden(),
        cause: "DERIVED_WRAPPER_DISPLAY".into(),
        error: source.into(),
    }
}

fn generation() -> genai::Error {
    genai::Error::ChatResponseGeneration {
        model_iden: iden(),
        request_payload: Box::new(json!({"authorization": "THE_REQUEST"})),
        response_body: Box::new(json!({"error": {"message": "reply"}})),
        cause: "intrinsic".into(),
    }
}

#[test]
fn a_request_payload_reaches_neither_the_message_the_body_nor_the_log() {
    for error in [
        generation(),
        stream(generation()),
        stream(Wrapper("outer", Box::new(stream(generation())))),
        stream(io::Error::other(generation())),
    ] {
        let failure = ProviderError::from_genai(&error, "service", "m", &"unsent".into());
        let cause = failure.service_failure().unwrap();
        assert!(
            cause.message.ends_with("intrinsic; reply"),
            "{}",
            cause.message
        );
        assert_eq!(
            cause.body.as_deref(),
            Some(r#"{"error":{"message":"reply"}}"#)
        );
        let line = serde_json::to_string(&Forensic::ProviderError { error: failure }).unwrap();
        assert!(!line.contains("THE_REQUEST"), "{line}");
    }
}

#[test]
fn the_context_runs_outermost_first_without_derived_wrapper_text() {
    let inner = genai::Error::WebModelCall {
        model_iden: ModelIden::new(AdapterKind::OpenAI, "inner"),
        webc_error: webc::Error::ResponseFailedNotJson {
            content_type: "text/html".into(),
            body: "reply".into(),
        },
    };
    let failure = chat_failure(
        &stream(Wrapper("outer foreign", Box::new(stream(inner)))),
        "service",
        &[],
    );
    assert_eq!(
        failure.message,
        "service \"service\" could not complete the chat request: \
         streaming from Anthropic model \"m\": outer foreign: \
         streaming from Anthropic model \"m\": calling OpenAI model \"inner\": \
         expected a JSON response, got content type \"text/html\": reply"
    );
    assert_eq!(
        (failure.status, failure.body.as_deref()),
        (None, Some("reply"))
    );
}

#[test]
fn a_stream_without_events_tells_what_came_instead() {
    let page = genai::Error::StreamResponseNotSse {
        status: StatusCode::OK,
        content_type: "text/html".into(),
        body: "reply".into(),
    };
    let failure = chat_failure(&stream(page), "service", &[]);
    assert_eq!(
        failure.message,
        "service \"service\" could not complete the chat request: \
         streaming from Anthropic model \"m\": \
         HTTP 200: expected an event stream, got content type \"text/html\": reply"
    );
    assert_eq!(
        (failure.status, failure.body.as_deref()),
        (Some(200), Some("reply"))
    );
}

#[test]
fn a_status_reply_is_told_with_its_headers_sorted_and_escaped() {
    let mut headers = HeaderMap::new();
    headers.append("z-last", HeaderValue::from_static("last"));
    headers.append(SET_COOKIE, HeaderValue::from_static("session=secret"));
    headers.append("a-repeat", HeaderValue::from_static("first"));
    headers.append("a-repeat", HeaderValue::from_bytes(b"\xffx").unwrap());
    let error = genai::Error::WebAdapterCall {
        adapter_kind: AdapterKind::Anthropic,
        webc_error: webc::Error::ResponseFailedStatus {
            status: StatusCode::BAD_REQUEST,
            body: "bad".into(),
            headers: Box::new(headers),
        },
    };
    let failure = chat_failure(&error, "s", &[]);
    assert_eq!(
        failure.message,
        r#"service "s" could not complete the chat request: calling the Anthropic adapter: HTTP 400: bad; response headers: a-repeat: "first", a-repeat: "\xffx", z-last: "last""#
    );
    assert_eq!(failure.status, Some(400));
}

#[test]
fn a_reply_that_quotes_the_key_tells_none_of_it() {
    let key = Secret::from("sk-live-0123456789");
    // The key lies across the 200th character of each message.
    let quoted = format!("{}{}", "a".repeat(194), key.expose());
    let body = format!(
        r#"{{ "error": {{"message": "{quoted}", "code": "context_length_exceeded", "provider": "{}"}} }}"#,
        key.expose()
    );
    let value: serde_json::Value = serde_json::from_str(&body).unwrap();
    let status = |status, body: &str| {
        let mut headers = HeaderMap::new();
        headers.append("x-echo", HeaderValue::from_str(&quoted).unwrap());
        genai::Error::HttpError {
            status,
            canonical_reason: String::new(),
            body: body.to_owned(),
            headers: Box::new(headers),
        }
    };
    let webc = |webc_error| genai::Error::WebModelCall {
        model_iden: iden(),
        webc_error,
    };
    for error in [
        status(StatusCode::UNAUTHORIZED, &body),
        status(StatusCode::BAD_REQUEST, &body),
        genai::Error::ChatResponse {
            model_iden: iden(),
            body: value.clone(),
        },
        genai::Error::ChatResponseGeneration {
            model_iden: iden(),
            request_payload: Box::default(),
            response_body: Box::new(value),
            cause: quoted.clone(),
        },
        webc(webc::Error::ResponseFailedNotJson {
            content_type: quoted.clone(),
            body: quoted.clone(),
        }),
        stream(Wrapper("outer", quoted.clone().into())),
        genai::Error::Internal(quoted.clone()),
    ] {
        let error = ProviderError::from_genai(&error, "s", "m", &key);
        let line = serde_json::to_string(&error).unwrap();
        for told in [line, error.summary()] {
            assert!(!told.contains("sk-li"), "{told}");
        }
    }
    let refused = status(StatusCode::UNAUTHORIZED, &body);
    let refused = ProviderError::from_genai(&refused, "s", "m", &key);
    assert_eq!(
        refused.service_failure().unwrap().body,
        Some(body.replace(key.expose(), "[redacted]"))
    );
}

fn from_reqwest(error: reqwest::Error) -> ProviderError {
    let error = genai::Error::WebModelCall {
        model_iden: iden(),
        webc_error: webc::Error::Reqwest(error),
    };
    ProviderError::from_genai(&error, "service", "m", &"unsent".into())
}

fn told(error: &ProviderError) -> &str {
    let message = &error.service_failure().unwrap().message;
    let opening =
        "service \"service\" could not complete the chat request: calling Anthropic model \"m\": ";
    message.strip_prefix(opening).expect("the call is named")
}

/// A status reqwest itself raised is not a received response, so it is final.
#[tokio::test]
async fn a_status_reqwest_raised_is_not_a_reply() {
    let peer = Peer::start().await;
    peer.reply(429, "");
    let reply = client().get(&peer.url).send().await.unwrap();
    let error = from_reqwest(reply.error_for_status().unwrap_err());
    assert!(matches!(error, ProviderError::Terminal(_)));
    assert_eq!(error.status(), None);
}

struct FailingDns;

impl reqwest::dns::Resolve for FailingDns {
    fn resolve(&self, _: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async { Err(io::Error::other("no such host").into()) })
    }
}

/// reqwest and its sources say what failed and where.
#[tokio::test]
async fn a_transport_failure_is_transient_and_says_what_failed() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let unbound = listener.local_addr().unwrap();
    drop(listener);
    let refusal = std::net::TcpStream::connect(unbound)
        .unwrap_err()
        .to_string();
    let refused = format!("http://{unbound}/endpoint");
    let connection = client().get(&refused).send().await.unwrap_err();

    let lost = reqwest::Client::builder()
        .no_proxy()
        .dns_resolver(std::sync::Arc::new(FailingDns));
    let url = "http://fixture.invalid/endpoint";
    let lookup = lost.build().unwrap().get(url).send().await.unwrap_err();

    // The body never ends.
    let peer = Peer::start().await;
    peer.say("HTTP/1.1 200 OK\r\nContent-Length: 99\r\n\r\nx");
    let patience = Duration::from_millis(50);
    let impatient = reqwest::Client::builder().no_proxy().read_timeout(patience);
    let reply = impatient.build().unwrap().get(&peer.url).send().await;
    let timeout = reply.unwrap().bytes().await.unwrap_err();

    for (error, url, what) in [
        (connection, refused.as_str(), refusal.as_str()),
        (lookup, url, "dns error"),
        (timeout, peer.url.as_str(), "timed out"),
    ] {
        let error = from_reqwest(error);
        assert!(matches!(
            error,
            ProviderError::Transient { attempts: 1, .. }
        ));
        let told = told(&error);
        assert!(told.contains(url) && told.contains(what), "{told}");
    }
}
