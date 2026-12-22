use super::*;
use crate::failure::{RefreshOutcome, ReqwestClass};
use crate::provider::fixture::{Peer, client, token};
use ral_core::fact::JsonInputFailure;

fn current() -> OAuthToken {
    OAuthToken {
        access_token: "access-secret".into(),
        refresh_token: "refresh-secret".into(),
        ..token(Login::Grok, "account", None)
    }
}

async fn submit(url: &str) -> (RefreshOutcome, RefreshFailure) {
    let submitted = submit_refresh::<RefreshResponse>(client().post(url), &current()).await;
    match submitted.err().expect("a failed refresh") {
        RefreshError::NotSubmitted(cause) => (RefreshOutcome::NotSubmitted, cause),
        RefreshError::Rejected(cause) => (RefreshOutcome::Rejected, cause),
        RefreshError::Ambiguous(cause) => (RefreshOutcome::Ambiguous, cause),
    }
}

/// Submits to a peer that says `status` and `body`, less its `missing` bytes.
async fn replied(status: u16, body: &str, missing: usize) -> (RefreshOutcome, RefreshFailure) {
    let peer = Peer::start().await;
    let length = body.len() + missing;
    peer.say(&format!(
        "HTTP/1.1 {status} x\r\nContent-Length: {length}\r\n\r\n{body}"
    ));
    peer.hang_up();
    submit(&peer.url).await
}

fn service(failure: RefreshFailure) -> (ServiceOperation, ServiceCause) {
    let RefreshFailure::Service(failure) = failure else {
        panic!("{failure:?} is not the service's")
    };
    assert_eq!(failure.service, "xai-grok");
    (failure.operation, *failure.cause)
}

/// A refused connection carried nothing.
#[tokio::test]
async fn a_request_that_never_left_is_not_submitted() {
    let unbound = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    };
    for (url, class) in [
        (":invalid-url", ReqwestClass::Builder),
        (&*unbound, ReqwestClass::Request),
    ] {
        let (outcome, failure) = submit(url).await;
        assert_eq!(outcome, RefreshOutcome::NotSubmitted);
        let (operation, ServiceCause::Reqwest(cause)) = service(failure) else {
            panic!("a transport cause")
        };
        assert_eq!(operation, ServiceOperation::RefreshRequest);
        assert_eq!(cause.summary.class, class);
    }
}

/// A server error may follow a committed rotation; another refusal did not
/// rotate, whether or not its body can be read.
#[tokio::test]
async fn a_refusals_status_alone_settles_whether_it_may_have_rotated() {
    for (status, expected) in [
        (304, RefreshOutcome::Rejected),
        (400, RefreshOutcome::Rejected),
        (503, RefreshOutcome::Ambiguous),
    ] {
        for missing in [0, 20] {
            if (status, missing) == (304, 20) {
                continue; // It has no body to cut short.
            }
            let (outcome, failure) = replied(status, "", missing).await;
            assert_eq!(outcome, expected, "{status}");
            let (operation, ServiceCause::RefreshResponse(response)) = service(failure) else {
                panic!("a response")
            };
            assert_eq!(operation, ServiceOperation::RefreshResponse);
            assert_eq!(response.status, u32::from(status));
            let unread = matches!(response.body, RefreshResponseBody::ReadFailed(_));
            assert_eq!(unread, missing > 0, "{status}");
        }
    }
}

#[tokio::test]
async fn an_invalid_grant_is_an_expired_or_revoked_sign_in() {
    let (_, failure) = replied(400, r#"{"error":"invalid_grant"}"#, 0).await;
    let (_, ServiceCause::RefreshResponse(response)) = service(failure) else {
        panic!("a response")
    };
    assert!(response.expired_or_revoked());
}

#[tokio::test]
async fn an_unreadable_success_is_ambiguous_and_keeps_its_cause() {
    let (outcome, failure) = replied(200, "incomplete", 20).await;
    assert_eq!(outcome, RefreshOutcome::Ambiguous);
    let (operation, cause) = service(failure);
    assert_eq!(operation, ServiceOperation::RefreshResponse);
    assert!(matches!(cause, ServiceCause::Reqwest(_)));

    for (body, is_syntax) in [("{", true), (r#"{"access_token":false}"#, false)] {
        let (outcome, failure) = replied(200, body, 0).await;
        assert_eq!(outcome, RefreshOutcome::Ambiguous);
        let RefreshFailure::Response { status: 200, cause } = failure else {
            panic!("{failure:?} is not a decode failure")
        };
        assert_eq!(matches!(cause, JsonInputFailure::Syntax(_)), is_syntax);
    }
}

#[test]
fn a_refusals_detail_is_bounded_and_redacted() {
    let current = OAuthToken {
        grant: Grant::Chatgpt {
            id_token: "id-secret".into(),
            client_id: "client".into(),
        },
        ..current()
    };
    let refused = |body: &str| {
        let response = refresh_failure(reqwest::StatusCode::BAD_REQUEST, body, &current);
        let rendered = response.describe();
        assert!(
            !rendered.contains("secret") && !rendered.contains('\n'),
            "{rendered}"
        );
        match response.body {
            RefreshResponseBody::Detail { code, detail } => (code, detail),
            RefreshResponseBody::ReadFailed(_) => panic!("the body was read"),
        }
    };
    refused(r#"{"error":"access-secret refresh-secret id-secret"}"#);
    refused(r#"{"error":"\u0061ccess-secret refresh-secret id-secret"}"#);
    let long = "x".repeat(201);
    let (code, detail) = refused(&format!(
        r#"{{"error":{{"code":"nested","message":"{long}"}},"error_code":"later"}}"#
    ));
    assert_eq!(code.as_deref(), Some("nested"));
    let preview = "x".repeat(200);
    let truncated = true;
    assert_eq!(detail, RefreshResponseDetail::Text { preview, truncated });
    assert_eq!(refused(" <html>").1, RefreshResponseDetail::Html);
    assert_eq!(refused("  ").1, RefreshResponseDetail::Empty);
}
