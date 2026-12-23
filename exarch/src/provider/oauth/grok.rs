//! xAI's RFC 8628 device sign-in, adapted from pi-ai 1.4.0's
//! `dist/auth/oauth/{xai,device-code}.js`.
//!
//! Initial identity requires the issuer's ID-token subject. The payload is
//! decoded, not signature-verified: the TLS token endpoint supplies it, and it
//! names an account rather than granting additional authority.
//
// Upstream: https://github.com/earendil-works/pi/tree/v1.4.0/packages/ai
// MIT License
//
// Copyright (c) 2025 Mario Zechner
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

use super::{
    Grant, LoginPhase, OAuthToken, RefreshError, RefreshResponse, Revocation, SignIn,
    json_or_error, jwt_payload, revoke_at, submit_refresh, wait,
};
use crate::failure::response;
use crate::failure::{RefreshFailure, RefreshTokenField};
use crate::provider::credential::Secret;
use reqwest::{Client, StatusCode, Url};
use serde::Deserialize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::time::Instant;

const CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
const SCOPE: &str = "openid profile email offline_access grok-cli:access api:access";
const DEVICE_CODE_URL: &str = "https://auth.x.ai/oauth2/device/code";
const TOKEN_URL: &str = "https://auth.x.ai/oauth2/token";
const DISCOVERY_URL: &str = "https://auth.x.ai/.well-known/openid-configuration";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const EXPIRED: &str = "the device code expired; start the sign-in again";
const DENIED: &str = "xAI refused the sign-in; start again if you want to choose another account";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
struct DeviceResponse {
    device_code: String,
    user_code: String,
    verification_uri: String,
    verification_uri_complete: Option<String>,
    #[serde(default, deserialize_with = "device_interval")]
    interval: Option<u64>,
    #[serde(deserialize_with = "device_lifetime")]
    expires_in: u64,
}

#[derive(Debug)]
struct DeviceCode {
    code: String,
    user_code: String,
    url: String,
    interval: u64,
    expires_in: u64,
}

impl DeviceResponse {
    fn validate(self) -> Result<DeviceCode, String> {
        required(&self.device_code, "device_code")?;
        required(&self.user_code, "user_code")?;
        required(&self.verification_uri, "verification_uri")?;
        if self.expires_in == 0 {
            return Err(invalid_field("expires_in"));
        }
        let ordinary = verification_url(&self.verification_uri)?;
        let url = match self.verification_uri_complete {
            Some(complete) if !complete.is_empty() => verification_url(&complete)?,
            _ => ordinary,
        };
        Ok(DeviceCode {
            code: self.device_code,
            user_code: self.user_code,
            url,
            interval: self.interval.filter(|value| *value > 0).unwrap_or(5),
            expires_in: self.expires_in,
        })
    }
}

fn invalid_field(field: &str) -> String {
    format!("invalid xAI OAuth response field: {field}")
}

fn device_interval<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u64>, D::Error> {
    u64::deserialize(deserializer)
        .map(Some)
        .map_err(|_| serde::de::Error::custom(invalid_field("interval (expected an integer)")))
}

fn device_lifetime<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    u64::deserialize(deserializer)
        .map_err(|_| serde::de::Error::custom(invalid_field("expires_in (expected an integer)")))
}

fn required(value: &str, field: &str) -> Result<(), String> {
    if value.is_empty() {
        Err(invalid_field(field))
    } else {
        Ok(())
    }
}

fn verification_url(raw: &str) -> Result<String, String> {
    let url = Url::parse(raw)
        .map_err(|_| "untrusted verification URI in xAI OAuth response".to_string())?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("untrusted verification URI in xAI OAuth response".to_string());
    }
    Ok(url.to_string())
}

fn expiry_display(seconds: u64) -> String {
    if seconds.is_multiple_of(60) {
        let minutes = seconds / 60;
        format!("{minutes} minute{}", if minutes == 1 { "" } else { "s" })
    } else {
        format!("{seconds} second{}", if seconds == 1 { "" } else { "s" })
    }
}

fn remaining(
    start: Instant,
    lifetime: Duration,
    cancel: &Arc<AtomicBool>,
) -> Result<Duration, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("sign-in cancelled".to_string());
    }
    lifetime
        .checked_sub(start.elapsed())
        .filter(|remaining| !remaining.is_zero())
        .ok_or_else(|| EXPIRED.to_string())
}

pub(super) async fn device(
    client: &Client,
    _sign_in: &SignIn,
    on_phase: impl Fn(LoginPhase),
    cancel: &Arc<AtomicBool>,
) -> Result<OAuthToken, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("sign-in cancelled".to_string());
    }
    // The code's lifetime includes the authorization request's latency.
    let start = Instant::now();
    let device = request_device_code(client, DEVICE_CODE_URL).await?;
    remaining(start, Duration::from_secs(device.expires_in), cancel)?;
    on_phase(LoginPhase::AwaitingDevice {
        user_code: device.user_code.clone(),
        url: device.url.clone(),
        expires_in: expiry_display(device.expires_in),
    });
    poll_for_tokens(client, TOKEN_URL, &device, start, on_phase, cancel).await
}

async fn request_device_code(client: &Client, url: &str) -> Result<DeviceCode, String> {
    let response = client
        .post(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(REQUEST_TIMEOUT)
        .form(&[
            ("client_id", CLIENT_ID),
            ("scope", SCOPE),
            ("referrer", "exarch"),
        ])
        .send()
        .await
        .map_err(|error| format!("xAI device authorization request failed: {error}"))?;
    json_or_error::<DeviceResponse>(response, "xAI device authorization")
        .await?
        .validate()
}

async fn poll_for_tokens(
    client: &Client,
    token_url: &str,
    device: &DeviceCode,
    start: Instant,
    on_phase: impl Fn(LoginPhase),
    cancel: &Arc<AtomicBool>,
) -> Result<OAuthToken, String> {
    let lifetime = Duration::from_secs(device.expires_in);
    let mut interval = device.interval;
    loop {
        let left = remaining(start, lifetime, cancel)?;
        wait(Duration::from_secs(interval).min(left), cancel).await?;
        let timeout = remaining(start, lifetime, cancel)?.min(REQUEST_TIMEOUT);
        // One bound covers both sending the request and reading its body.
        let result = tokio::time::timeout(timeout, async {
            let response = client
                .post(token_url)
                .header(reqwest::header::ACCEPT, "application/json")
                .timeout(timeout)
                .form(&[
                    ("grant_type", DEVICE_GRANT),
                    ("client_id", CLIENT_ID),
                    ("device_code", device.code.as_str()),
                ])
                .send()
                .await
                .map_err(|error| format!("xAI device token request failed: {error}"))?;
            let status = response.status();
            let body = response
                .text()
                .await
                .map_err(|error| format!("could not read xAI device token response: {error}"))?;
            Ok::<_, String>((status, body))
        })
        .await;
        remaining(start, lifetime, cancel)?;
        let (status, body) =
            result.map_err(|_| "xAI device token request timed out".to_string())??;
        if status.is_success() {
            let raw = serde_json::from_str(&body)
                .map_err(|error| format!("could not parse xAI device token response: {error}"))?;
            on_phase(LoginPhase::ExchangingCode);
            let token = finalize(raw)?;
            remaining(start, lifetime, cancel)?;
            return Ok(token);
        }
        interval = poll_interval(status, &body, interval)?;
    }
}

#[derive(Deserialize)]
struct PollError {
    error: String,
    #[serde(rename = "error_description")]
    _description: Option<String>,
    interval: Option<u64>,
}

/// RFC 8628's mandatory five-second increase wins over a smaller server hint.
fn poll_interval(status: StatusCode, body: &str, previous: u64) -> Result<u64, String> {
    let failure = || {
        format!(
            "xAI device token polling failed ({status}): {}",
            response::detail(body)
        )
    };
    if status.is_server_error() {
        return Err(failure());
    }
    let error: PollError = serde_json::from_str(body).map_err(|_| failure())?;
    match error.error.as_str() {
        "authorization_pending" => Ok(previous),
        "slow_down" => Ok(previous
            .saturating_add(5)
            .max(error.interval.unwrap_or_default())),
        "access_denied" | "authorization_denied" => Err(DENIED.to_string()),
        "expired_token" => Err(EXPIRED.to_string()),
        _ => Err(failure()),
    }
}

#[derive(Deserialize)]
struct IdClaims {
    sub: String,
    email: Option<String>,
}

fn expires_at(expires_in: Option<u64>, now: u64) -> Result<u64, RefreshFailure> {
    let seconds = expires_in.unwrap_or(3600);
    if seconds == 0 {
        return Err(RefreshFailure::InvalidExpiry(seconds));
    }
    now.checked_add(seconds)
        .ok_or(RefreshFailure::ExpiryOverflow { now, seconds })
}

fn finalize(raw: RefreshResponse) -> Result<OAuthToken, String> {
    required(raw.access_token.expose(), "access_token")?;
    let refresh_token = raw
        .refresh_token
        .ok_or_else(|| invalid_field("refresh_token"))?;
    required(refresh_token.expose(), "refresh_token")?;
    let id_token = raw.id_token.filter(|token| !token.expose().is_empty()).ok_or_else(|| {
        "xAI's sign-in named no account: its response carried no ID token, and accounts are told apart by it"
            .to_string()
    })?;
    let claims: IdClaims = jwt_payload(id_token.expose())
        .map_err(|error| format!("xAI's sign-in named no account: invalid ID token: {error}"))?;
    if claims.sub.is_empty() {
        return Err(
            "xAI's sign-in named no account: its ID token carried an empty subject".to_string(),
        );
    }
    Ok(OAuthToken {
        access_token: raw.access_token,
        refresh_token,
        issued: claims.sub,
        email: claims.email,
        expires_at: expires_at(raw.expires_in, crate::app::now_secs())
            .map_err(|cause| cause.describe())?,
        grant: Grant::Grok,
    })
}

pub(super) async fn refresh(
    client: &Client,
    previous: &OAuthToken,
) -> Result<OAuthToken, RefreshError> {
    refresh_at(client, TOKEN_URL, previous).await
}

pub(super) async fn refresh_at(
    client: &Client,
    url: &str,
    previous: &OAuthToken,
) -> Result<OAuthToken, RefreshError> {
    let request = client
        .post(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .form(&[
            ("grant_type", "refresh_token"),
            ("client_id", CLIENT_ID),
            ("refresh_token", previous.refresh_token.expose()),
        ]);
    renewed(previous, submit_refresh(request, previous).await?).map_err(RefreshError::Ambiguous)
}

fn renewed(previous: &OAuthToken, raw: RefreshResponse) -> Result<OAuthToken, RefreshFailure> {
    nonempty_token(&raw.access_token, RefreshTokenField::Access)?;
    let refresh_token = raw
        .refresh_token
        .unwrap_or_else(|| previous.refresh_token.clone());
    nonempty_token(&refresh_token, RefreshTokenField::Refresh)?;
    if let Some(id_token) = &raw.id_token {
        nonempty_token(id_token, RefreshTokenField::Id)?;
    }
    let email = raw
        .id_token
        .as_ref()
        .and_then(|token| jwt_payload::<IdClaims>(token.expose()).ok())
        .and_then(|claims| claims.email)
        .or_else(|| previous.email.clone());
    Ok(OAuthToken {
        access_token: raw.access_token,
        refresh_token,
        email,
        expires_at: expires_at(raw.expires_in, crate::app::now_secs())?,
        issued: previous.issued.clone(),
        grant: Grant::Grok,
    })
}

fn nonempty_token(token: &Secret, field: RefreshTokenField) -> Result<(), RefreshFailure> {
    if token.expose().is_empty() {
        Err(RefreshFailure::EmptyToken(field))
    } else {
        Ok(())
    }
}

pub(super) async fn revoke(token: &OAuthToken) -> Result<Revocation, String> {
    revoke_at(DISCOVERY_URL, token, CLIENT_ID).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::fixture::{Peer, client, jwt, token};
    use crate::provider::identity::Login;
    use serde_json::{Value, json};

    /// `base` with each named field replaced, or removed where `None`.
    fn with(mut base: Value, field: &str, value: Option<Value>) -> Value {
        match value {
            Some(value) => base[field] = value,
            None => drop(base.as_object_mut().unwrap().remove(field)),
        }
        base
    }

    fn device_json() -> Value {
        json!({
            "device_code": "device-secret", "user_code": "ABCD-EFGH",
            "verification_uri": "https://auth.x.ai/activate", "expires_in": 600
        })
    }

    fn parse_device(value: Value) -> Result<DeviceCode, String> {
        serde_json::from_value::<DeviceResponse>(value)
            .map_err(|error| error.to_string())?
            .validate()
    }

    fn token_json() -> Value {
        json!({
            "access_token": "access", "refresh_token": "refresh",
            "id_token": jwt(&json!({"sub": "subject", "email": "first@example.test"}))
        })
    }

    fn parse_token(value: Value) -> Result<OAuthToken, String> {
        finalize(serde_json::from_value(value).map_err(|error| error.to_string())?)
    }

    #[test]
    fn a_device_response_is_read_or_refused_by_field() {
        let complete = "https://auth.x.ai/activate?code=ABCD";
        let read = |field, value| parse_device(with(device_json(), field, value));
        let plain = parse_device(device_json()).unwrap();
        assert_eq!(plain.code, "device-secret");
        assert_eq!(plain.user_code, "ABCD-EFGH");
        assert_eq!((plain.interval, plain.expires_in), (5, 600));
        for (value, url) in [
            (Value::Null, "https://auth.x.ai/activate"),
            (json!(""), "https://auth.x.ai/activate"),
            (json!(complete), complete),
        ] {
            let device = read("verification_uri_complete", Some(value)).unwrap();
            assert_eq!(device.url, url);
        }
        for (wire, interval) in [(0, 5), (1, 1), (30, 30)] {
            let device = read("interval", Some(json!(wire))).unwrap();
            assert_eq!(device.interval, interval);
        }

        for (field, bad) in [
            ("device_code", [None, Some(json!(""))]),
            ("user_code", [None, Some(json!(""))]),
            ("verification_uri", [None, Some(json!(""))]),
            ("expires_in", [None, Some(json!(0))]),
            ("expires_in", [Some(json!("5")), Some(json!(1.5))]),
            ("interval", [Some(json!("5")), Some(Value::Null)]),
        ] {
            for value in bad {
                assert!(read(field, value).unwrap_err().contains(field), "{field}");
            }
        }
        for url in [
            "http://auth.x.ai/activate",
            "javascript:alert(1)",
            "/activate",
            "https://user@auth.x.ai/activate",
            "https://:pass@auth.x.ai/activate",
            "https://",
        ] {
            for field in ["verification_uri", "verification_uri_complete"] {
                let refused = read(field, Some(json!(url))).unwrap_err();
                assert!(refused.contains("untrusted verification URI"), "{url}");
            }
        }
    }

    #[test]
    fn an_expiry_is_read_in_minutes_where_it_is_whole() {
        for (seconds, read) in [
            (1, "1 second"),
            (61, "61 seconds"),
            (60, "1 minute"),
            (600, "10 minutes"),
        ] {
            assert_eq!(expiry_display(seconds), read);
        }
    }

    #[test]
    fn a_sign_in_requires_credentials_an_identity_and_a_sane_expiry() {
        let token = parse_token(token_json()).unwrap();
        assert_eq!(token.issued, "subject");
        assert_eq!(token.email.as_deref(), Some("first@example.test"));
        let nameless = jwt(&json!({"sub": "subject"}));
        let nameless = with(token_json(), "id_token", Some(json!(nameless)));
        assert_eq!(parse_token(nameless).unwrap().email, None);

        for field in ["access_token", "refresh_token", "id_token"] {
            for bad in [None, Some(json!(""))] {
                assert!(parse_token(with(token_json(), field, bad)).is_err());
            }
        }
        for id_token in [
            "not-a-jwt".to_owned(),
            "e30.%%%._".to_owned(),
            jwt(&json!({"email": "not-an-identity@example.test"})),
            jwt(&json!({"sub": ""})),
        ] {
            let refused = parse_token(with(token_json(), "id_token", Some(json!(id_token))));
            assert!(refused.unwrap_err().contains("named no account"));
        }
        for expiry in [json!(0), json!(u64::MAX), json!(-1), json!("60")] {
            assert!(parse_token(with(token_json(), "expires_in", Some(expiry))).is_err());
        }
        assert_eq!(expires_at(None, 100).unwrap(), 3700);
        assert_eq!(expires_at(Some(42), 100).unwrap(), 142);
    }

    #[test]
    fn a_poll_reply_sets_the_next_interval_or_ends_the_polling() {
        for (body, previous, next) in [
            (r#"{"error":"authorization_pending"}"#, 5, Ok(5)),
            (r#"{"error":"slow_down"}"#, 5, Ok(10)),
            (r#"{"error":"slow_down","interval":40}"#, 5, Ok(40)),
            (r#"{"error":"slow_down","interval":2}"#, 5, Ok(10)),
            (r#"{"error":"slow_down"}"#, u64::MAX, Ok(u64::MAX)),
            (r#"{"error":"access_denied"}"#, 5, Err(DENIED)),
            (r#"{"error":"authorization_denied"}"#, 5, Err(DENIED)),
            (r#"{"error":"expired_token"}"#, 5, Err(EXPIRED)),
        ] {
            let read = poll_interval(StatusCode::BAD_REQUEST, body, previous);
            assert_eq!(read, next.map_err(str::to_owned), "{body}");
        }
        for (status, body) in [
            (StatusCode::BAD_REQUEST, "not json"),
            (StatusCode::BAD_REQUEST, "{}"),
            (StatusCode::BAD_REQUEST, r#"{"error":"server_error"}"#),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                r#"{"error":"authorization_pending"}"#,
            ),
        ] {
            let error = poll_interval(status, body, 5).unwrap_err();
            assert!(error.contains(status.as_str()) && error.contains(&response::detail(body)));
        }
    }

    #[test]
    fn a_refresh_keeps_what_the_reply_omits() {
        let previous = token(Login::Grok, "subject", Some("first@example.test"));
        let renew = |reply: Value| renewed(&previous, serde_json::from_value(reply).unwrap());
        let kept = renew(json!({"access_token": "new", "id_token": "malformed"})).unwrap();
        assert_eq!(kept.access_token.expose(), "new");
        assert_eq!(kept.refresh_token, previous.refresh_token);
        assert_eq!(kept.email, previous.email);
        let rotated = renew(json!({
            "access_token": "new", "refresh_token": "rotated",
            "id_token": jwt(&json!({"sub": "different", "email": "renamed@example.test"}))
        }))
        .unwrap();
        assert_eq!(rotated.email.as_deref(), Some("renamed@example.test"));
        assert_eq!(rotated.refresh_token.expose(), "rotated");
        for (field, bad) in [
            ("access_token", json!("")),
            ("refresh_token", json!("")),
            ("id_token", json!("")),
            ("expires_in", json!(0)),
        ] {
            let reply = with(json!({"access_token": "new"}), field, Some(bad));
            assert!(renew(reply).is_err(), "{field}");
        }
    }

    /// A 2xx whose token is unusable may still have rotated the old one.
    #[tokio::test]
    async fn an_unusable_success_is_an_ambiguous_refresh() {
        let peer = Peer::replying([(200, json!({"access_token": ""}))]).await;
        let previous = token(Login::Grok, "subject", None);
        assert!(matches!(
            refresh_at(&client(), &peer.url, &previous).await,
            Err(RefreshError::Ambiguous(RefreshFailure::EmptyToken(_)))
        ));
    }

    /// Polls `url` with `left` of the code's lifetime to run.
    async fn poll(
        url: &str,
        interval: u64,
        left: Duration,
        on_phase: impl Fn(LoginPhase),
        cancel: &Arc<AtomicBool>,
    ) -> Result<OAuthToken, String> {
        let device = DeviceCode {
            interval,
            ..parse_device(device_json()).unwrap()
        };
        let client = client();
        let start = Instant::now() + left - Duration::from_secs(device.expires_in);
        poll_for_tokens(&client, url, &device, start, on_phase, cancel).await
    }

    const MINUTE: Duration = Duration::from_mins(1);
    /// Time for one local exchange, on a busy host.
    const MOMENT: Duration = Duration::from_millis(400);

    #[tokio::test]
    async fn a_pending_code_is_polled_until_the_issuer_grants_it() {
        let pending = json!({"error": "authorization_pending"});
        let mut peer = Peer::replying([(400, pending), (200, token_json())]).await;
        let exchanges = std::cell::Cell::new(0);
        let on_phase = |phase| {
            assert!(matches!(phase, LoginPhase::ExchangingCode));
            exchanges.set(exchanges.get() + 1);
        };
        let token = poll(&peer.url, 0, MINUTE, on_phase, &Arc::default()).await;
        assert_eq!(token.unwrap().issued, "subject");
        assert_eq!(exchanges.get(), 1);
        for _ in 0..2 {
            let form = peer.request().await.form();
            assert_eq!(form["grant_type"], DEVICE_GRANT);
            assert_eq!(form["client_id"], CLIENT_ID);
            assert_eq!(form["device_code"], "device-secret");
        }
    }

    #[tokio::test]
    async fn polling_stops_at_a_denial_and_within_the_codes_lifetime() {
        let granted = || (200, token_json());
        let reply = |error| (400, json!({"error": error}));
        // The peer would grant a request too many.
        for (first, interval, left, error, requests) in [
            (reply("access_denied"), 0, MINUTE, DENIED, 1),
            (reply("slow_down"), 0, MOMENT, EXPIRED, 1),
            (granted(), u64::MAX, Duration::from_millis(20), EXPIRED, 0),
            (granted(), 0, Duration::ZERO, EXPIRED, 0),
        ] {
            let peer = Peer::replying([first, granted()]).await;
            let finished = |_| panic!("nothing was granted");
            let ended = poll(&peer.url, interval, left, finished, &Arc::default()).await;
            assert_eq!(ended.unwrap_err(), error);
            assert_eq!(peer.waiting(), requests);
        }
    }

    #[tokio::test]
    async fn the_codes_lifetime_bounds_reading_a_stalled_reply() {
        let peer = Peer::start().await;
        peer.say("HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n");
        let finished = |_| panic!("nothing was granted");
        let ended = poll(&peer.url, 0, MOMENT, finished, &Arc::default()).await;
        assert_eq!(ended.unwrap_err(), EXPIRED);
        assert_eq!(peer.waiting(), 1);
    }

    #[tokio::test]
    async fn cancelling_stops_the_wait_and_discards_a_granted_token() {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut peer = Peer::replying([(400, json!({"error": "slow_down"}))]).await;
        let url = peer.url.clone();
        let start = Instant::now();
        let waiting = poll(&url, 0, MINUTE, |_| (), &cancel);
        let (ended, ()) = tokio::join!(waiting, async {
            peer.request().await;
            cancel.store(true, Ordering::Relaxed);
        });
        assert_eq!(ended.unwrap_err(), "sign-in cancelled");
        assert!(start.elapsed() < Duration::from_secs(5));

        cancel.store(false, Ordering::Relaxed);
        let peer = Peer::replying([(200, token_json())]).await;
        let cancelling = |_| cancel.store(true, Ordering::Relaxed);
        let ended = poll(&peer.url, 0, MINUTE, cancelling, &cancel).await;
        assert_eq!(ended.unwrap_err(), "sign-in cancelled");
    }
}
