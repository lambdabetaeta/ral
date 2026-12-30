use super::*;
use crate::failure::RefreshOutcome;
use crate::provider::fixture::{Peer, client, deaf, token};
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

/// The sentence after its opening, and whether the sign-in expired.
fn service(failure: RefreshFailure) -> (String, bool) {
    let (failure, expired) = match failure {
        RefreshFailure::Service(failure) => (failure, false),
        RefreshFailure::Expired(failure) => (failure, true),
        other => panic!("{other:?} is not the service's"),
    };
    let told = failure
        .strip_prefix("service \"xai-grok\" ")
        .expect("the service is named");
    (told.to_owned(), expired)
}

/// A refused connection carried nothing.
#[tokio::test]
async fn a_request_that_never_left_is_not_submitted() {
    let (_held, unheard) = deaf();
    for url in [":invalid-url", &format!("http://{unheard}")] {
        let (outcome, failure) = submit(url).await;
        assert_eq!(outcome, RefreshOutcome::NotSubmitted);
        let (told, _) = service(failure);
        assert!(
            told.starts_with("could not send the credential refresh request: "),
            "{told}"
        );
    }
}

/// A server error may follow a committed rotation; another refusal did not
/// rotate, whether or not its body can be read.
#[tokio::test]
async fn a_refusals_status_alone_settles_whether_it_may_have_rotated() {
    for (status, expected) in [
        (304, RefreshOutcome::Rejected),
        (400, RefreshOutcome::Rejected),
        (401, RefreshOutcome::Rejected),
        (503, RefreshOutcome::Ambiguous),
    ] {
        for missing in [0, 20] {
            if (status, missing) == (304, 20) {
                continue; // It has no body to cut short.
            }
            let (outcome, failure) = replied(status, "", missing).await;
            assert_eq!(outcome, expected, "{status}");
            let (told, expired) = service(failure);
            assert_eq!(expired, status == 401, "{told}");
            let failed = if missing > 0 {
                "could not read the credential refresh response"
            } else {
                "refused the credential refresh"
            };
            let opening = format!("{failed}: HTTP {status}: ");
            assert!(told.starts_with(&opening), "{told}");
        }
    }
}

#[tokio::test]
async fn each_code_of_a_dead_grant_is_an_expired_or_revoked_sign_in() {
    for code in [
        "invalid_grant",
        "invalid_refresh_token",
        "token_expired",
        "refresh_token_expired",
        "refresh_token_invalidated",
        "refresh_token_reused",
    ] {
        let (_, failure) = replied(400, &format!(r#"{{"error":"{code}"}}"#), 0).await;
        assert!(service(failure).1, "{code}");
    }
    let (_, failure) = replied(400, r#"{"error":"invalid_request"}"#, 0).await;
    assert!(!service(failure).1);
}

#[tokio::test]
async fn an_unreadable_success_is_ambiguous_and_keeps_its_cause() {
    let (outcome, failure) = replied(200, "incomplete", 20).await;
    assert_eq!(outcome, RefreshOutcome::Ambiguous);
    let (told, _) = service(failure);
    assert!(
        told.starts_with("could not read the credential refresh response: "),
        "{told}"
    );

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
        let status = reqwest::StatusCode::BAD_REQUEST;
        let failure = refresh_failure(status, Ok(body.to_owned()), &current);
        let logged = serde_json::to_string(&failure).unwrap();
        assert!(!logged.contains("secret"), "{logged}");
        let (RefreshFailure::Service(failure) | RefreshFailure::Expired(failure)) = failure else {
            panic!("the service's")
        };
        assert!(!failure.contains('\n'), "{failure}");
        let (_, told) = failure.split_once("HTTP 400: ").unwrap();
        told.to_owned()
    };
    refused(r#"{"error":"access-secret refresh-secret id-secret"}"#);
    refused(r#"{"error":"\u0061ccess-secret refresh-secret id-secret"}"#);
    let long = "x".repeat(201);
    let told = refused(&format!(
        r#"{{"error":{{"code":"nested","message":"{long}"}},"error_code":"later"}}"#
    ));
    let preview = "x".repeat(200);
    assert_eq!(told, format!("{preview}… (code \"nested\")"));
    let told = refused(r#"{"error":"invalid_grant","error_description":"It was revoked"}"#);
    assert_eq!(told, "It was revoked (code \"invalid_grant\")");
    assert_eq!(refused(r#"{"error":"invalid_grant"}"#), "invalid_grant");
    assert_eq!(refused("  "), "the endpoint sent no detail");
}
