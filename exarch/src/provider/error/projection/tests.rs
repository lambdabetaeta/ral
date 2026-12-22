use super::*;
use crate::provider::error::ProviderError;
use crate::provider::fixture::{Peer, client};
use ral_core::{data::datum::Datum, fact::*};
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::json;
use std::{fmt, io, time::Duration};

type Foreign = Box<dyn Error + Send + Sync>;

fn iden() -> genai::ModelIden {
    genai::ModelIden::new(AdapterKind::Custom(37), "model")
}

fn model_37() -> ProviderModel {
    ProviderModel {
        adapter: ProviderAdapter::Custom(37),
        name: "model".into(),
    }
}

fn json_error() -> serde_json::Error {
    serde_json::from_str::<serde_json::Value>("{]").unwrap_err()
}

#[derive(Debug)]
struct Wrapper(&'static str, Option<Foreign>);

impl fmt::Display for Wrapper {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl Error for Wrapper {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.1.as_deref().map(|e| e as _)
    }
}

fn wrapper(detail: &'static str, source: impl Error + Send + Sync + 'static) -> Wrapper {
    Wrapper(detail, Some(Box::new(source)))
}

fn stream(source: impl Into<Foreign>) -> genai::Error {
    genai::Error::WebStream {
        model_iden: iden(),
        cause: "DERIVED_WRAPPER_DISPLAY".into(),
        error: source.into(),
    }
}

#[test]
fn a_reply_keeps_its_body_and_headers_but_never_the_request() {
    let body = json!({"large": u64::MAX, "error": {"message": "reply"}});
    let generation = genai::Error::ChatResponseGeneration {
        model_iden: iden(),
        request_payload: Box::new(json!({"authorization": "THE_REQUEST"})),
        response_body: Box::new(body.clone()),
        cause: "intrinsic".into(),
    };
    let failure = genai_failure(&generation, "service");
    assert!(!format!("{failure:?}").contains("THE_REQUEST"));
    let expected = GenaiFailure::ChatResponseGeneration {
        model: model_37(),
        response_body: body.to_string(),
        detail: "intrinsic".into(),
    };
    assert_eq!(*failure.cause, ServiceCause::Genai(expected));
    let decoded = ServiceFailure::decode(&failure.clone().encode()).unwrap();
    assert_eq!(decoded, failure);

    let mut headers = HeaderMap::new();
    headers.append("z-last", HeaderValue::from_static("last"));
    headers.append("a-repeat", HeaderValue::from_static("first"));
    headers.append("a-repeat", HeaderValue::from_bytes(b"\xffx").unwrap());
    let kept: Vec<_> = (response_headers(&headers).into_iter())
        .map(|header| (header.name, header.value))
        .collect();
    let sorted = [
        ("a-repeat", b"first".as_slice()),
        ("a-repeat", b"\xffx"),
        ("z-last", b"last"),
    ];
    assert_eq!(
        kept,
        sorted.map(|(name, value)| (name.to_owned(), value.into()))
    );
}

#[test]
fn the_context_runs_outermost_first_without_derived_wrapper_text() {
    let inner = genai::Error::WebModelCall {
        model_iden: genai::ModelIden::new(AdapterKind::Anthropic, "inner model"),
        webc_error: genai::webc::Error::ResponseFailedNotJson {
            content_type: "text/html".into(),
            body: "reply".into(),
        },
    };
    let failure = genai_failure(&stream(wrapper("outer foreign", stream(inner))), "service");
    assert_eq!(
        failure.context,
        [
            ServiceContext::GenaiWebStream(model_37()),
            ServiceContext::UnknownWebStreamSource("outer foreign".into()),
            ServiceContext::GenaiWebStream(model_37()),
            ServiceContext::GenaiWebModelCall(ProviderModel {
                adapter: ProviderAdapter::Anthropic,
                name: "inner model".into()
            }),
        ]
    );
    assert!(!failure.describe().contains("DERIVED_WRAPPER_DISPLAY"));
}

/// Each downcast is to a type the linked crates really produce: a second
/// version of one would fall through to `Unknown`.
#[test]
fn every_known_source_of_a_boxed_stream_error_is_recognised() {
    let utf8 = Utf8Failure {
        valid_up_to: Count::from_u64(1),
        error_len: Some(Count::from_u64(1)),
    };
    let bytes = vec![b'a', 0xff];
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    let request = client().get("http://[").build().unwrap_err();
    let cases: [(Foreign, ServiceCause); 9] = [
        (
            genai::webc::StreamTimeout::Headers.into(),
            ServiceCause::StreamTimeout(StreamTimeoutKind::Headers),
        ),
        (
            std::str::from_utf8(&bytes).unwrap_err().into(),
            ServiceCause::Utf8(utf8.clone()),
        ),
        (
            String::from_utf8(bytes.clone()).unwrap_err().into(),
            ServiceCause::Utf8(utf8),
        ),
        (
            denied().into(),
            ServiceCause::Io(ral_core::io::failure(&denied())),
        ),
        (
            url::ParseError::EmptyHost.into(),
            ServiceCause::Url(ProviderUrlFailure::EmptyHost),
        ),
        (
            value_ext::JsonValueExtError::Custom("foreign".into()).into(),
            ServiceCause::ValueExt(ValueExtFailure::Custom("foreign".into())),
        ),
        (
            json_error().into(),
            ServiceCause::Json(foreign_json(&json_error())),
        ),
        (
            Wrapper("terminal", None).into(),
            ServiceCause::UnknownWebStreamSource("terminal".into()),
        ),
        (
            wrapper("outer", request).into(),
            ServiceCause::Reqwest(ReqwestFailure {
                summary: ReqwestSummary {
                    class: ReqwestClass::Builder,
                    timeout: false,
                    connect: false,
                    dns: false,
                    url: None,
                },
                sources: vec![ReqwestSource::Url(ProviderUrlFailure::InvalidIpv6Address)],
            }),
        ),
    ];
    for (source, expected) in cases {
        assert_eq!(*genai_failure(&stream(source), "service").cause, expected);
    }
}

#[test]
fn reqwest_sources_run_to_the_deepest_and_an_io_spine_is_told_once() {
    let request = client().get("http://[").build().unwrap_err();
    let summary = reqwest_summary(&request);
    let chain = wrapper("outer", wrapper("inner", request));
    assert_eq!(
        reqwest_sources(Some(&chain)),
        [
            ReqwestSource::Foreign("outer".into()),
            ReqwestSource::Foreign("inner".into()),
            ReqwestSource::Reqwest(summary),
            ReqwestSource::Url(ProviderUrlFailure::InvalidIpv6Address),
        ]
    );
    let cause = IoCause::new(IoLeaf::Os(OsFailure {
        kind: IoKind::PermissionDenied,
        raw: Some(13),
        detail: None,
    }))
    .at(IoContext::Owned {
        act: OwnAct::Read,
        at: ral_core::text::quote_native(std::ffi::OsStr::new("owned")),
        to: None,
    });
    let error = io::Error::other(cause.clone());
    assert_eq!(reqwest_sources(Some(&error)), [ReqwestSource::Io(cause)]);
}

fn from_reqwest(error: reqwest::Error) -> ProviderError {
    let error = genai::Error::WebModelCall {
        model_iden: iden(),
        webc_error: genai::webc::Error::Reqwest(error),
    };
    ProviderError::from_genai(&error, "service", "model")
}

/// A status reqwest itself raised is not a received response, so it is final.
#[tokio::test]
async fn reqwest_reply_errors_keep_their_class_and_url() {
    let peer = Peer::start().await;
    let url = format!("{}/endpoint", peer.url);
    let get = || client().get(&url).send();
    let summary = |class| ReqwestSummary {
        class,
        timeout: false,
        connect: false,
        dns: false,
        url: Some(url.clone()),
    };
    peer.reply(429, "");
    let status = get().await.unwrap().error_for_status().unwrap_err();
    assert_eq!(reqwest_summary(&status), summary(ReqwestClass::Status(429)));
    assert!(matches!(from_reqwest(status), ProviderError::Terminal(_)));

    peer.reply(200, "{]");
    let reply = get().await.unwrap();
    let decode = reply.json::<serde_json::Value>().await.unwrap_err();
    assert_eq!(reqwest_summary(&decode), summary(ReqwestClass::Decode));
    let [ReqwestSource::Json(json)] = &reqwest_failure(&decode).sources[..] else {
        panic!("a JSON source")
    };
    assert_eq!(json.category, ForeignJsonCategory::Syntax);

    // The body never ends: a decode whose source is a timed-out body.
    peer.say("HTTP/1.1 200 OK\r\nContent-Length: 99\r\n\r\nx");
    let patience = Duration::from_millis(50);
    let impatient = reqwest::Client::builder().no_proxy().read_timeout(patience);
    let reply = impatient.build().unwrap().get(&url).send().await.unwrap();
    let failure = reqwest_failure(&reply.bytes().await.unwrap_err());
    let timed_out = ReqwestSummary {
        timeout: true,
        ..summary(ReqwestClass::Decode)
    };
    assert_eq!(failure.summary, timed_out);
    let body = ReqwestSummary {
        class: ReqwestClass::Body,
        url: None,
        ..timed_out
    };
    assert!(failure.sources.contains(&ReqwestSource::Reqwest(body)));
}

struct FailingDns(io::ErrorKind);

impl reqwest::dns::Resolve for FailingDns {
    fn resolve(&self, _: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let error = io::Error::from(self.0);
        Box::pin(async move { Err(error.into()) })
    }
}

#[tokio::test]
async fn a_failed_connection_is_transient_and_flagged_by_what_failed() {
    let url = "http://fixture.invalid/endpoint";
    for (kind, timeout) in [
        (io::ErrorKind::TimedOut, true),
        (io::ErrorKind::NotFound, false),
    ] {
        let client = reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(std::sync::Arc::new(FailingDns(kind)))
            .build()
            .unwrap();
        let error = client.get(url).send().await.unwrap_err();
        let expected = ReqwestSummary {
            class: ReqwestClass::Request,
            timeout,
            connect: true,
            dns: true,
            url: Some(url.into()),
        };
        assert_eq!(reqwest_summary(&error), expected);
        let transient = from_reqwest(error);
        assert!(matches!(
            transient,
            ProviderError::Transient { attempts: 1, .. }
        ));
    }
}
