//! Codex CLI's browser and proprietary device authorization protocols.
use super::{Grant, LoginPhase, OAuthToken, RefreshError, SignIn, submit_refresh};
use crate::failure::{RefreshFailure, RefreshTokenField};
use crate::provider::credential::Secret;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Deserializer};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(crate) const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
pub(crate) const ORIGINATOR: &str = "codex_cli_rs";
const ISSUER: &str = "https://auth.openai.com";
const SCOPE: &str = "openid profile email offline_access api.connectors.read api.connectors.invoke";
// Model visibility depends on minimal_client_version: never use exarch's version here.
const DEFAULT_CODEX_CLIENT_VERSION: &str = "0.180.0";
const MAX_WAIT: Duration = Duration::from_mins(15);

pub(crate) fn codex_client_version() -> String {
    version(ral_core::host::var("EXARCH_CODEX_CLIENT_VERSION").as_deref())
}

fn version(value: Option<&str>) -> String {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_CODEX_CLIENT_VERSION)
        .to_owned()
}

pub(crate) fn models_url(endpoint: &str) -> String {
    models_url_for(endpoint, &codex_client_version())
}

fn models_url_for(endpoint: &str, version: &str) -> String {
    let mut url = reqwest::Url::parse(&format!("{endpoint}models")).expect("the Codex row's URL");
    url.query_pairs_mut().append_pair("client_version", version);
    url.into()
}

pub(super) async fn browser(
    client: &reqwest::Client,
    _sign_in: &SignIn,
    on_phase: impl Fn(LoginPhase),
    cancel: &Arc<AtomicBool>,
) -> Result<OAuthToken, String> {
    let (verifier, challenge) = super::pkce();
    let state = super::random_b64url(32);
    let listener = super::loopback::bind(&["127.0.0.1:1455", "127.0.0.1:1457"])?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("could not read listener address: {e}"))?
        .port();
    let redirect_uri = format!("http://localhost:{port}{}", super::loopback::CALLBACK_PATH);
    let url = authorize_url(&redirect_uri, &challenge, &state)?;
    let _ = super::loopback::launch_browser(&url);
    on_phase(LoginPhase::AwaitingBrowser { url });
    let flag = Arc::clone(cancel);
    let callback = tokio::task::spawn_blocking(move || {
        super::loopback::accept_callback(&listener, &state, &flag)
    })
    .await
    .map_err(|e| format!("callback listener panicked: {e}"))??;
    on_phase(LoginPhase::ExchangingCode);
    finalize(exchange_code(client, ISSUER, &redirect_uri, &callback.code, &verifier).await?)
}

fn authorize_url(redirect: &str, challenge: &str, state: &str) -> Result<String, String> {
    let mut url = reqwest::Url::parse(&format!("{ISSUER}/oauth/authorize"))
        .map_err(|e| format!("could not build authorize URL: {e}"))?;
    url.query_pairs_mut().extend_pairs([
        ("response_type", "code"),
        ("client_id", CLIENT_ID),
        ("redirect_uri", redirect),
        ("scope", SCOPE),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
        ("id_token_add_organizations", "true"),
        ("codex_cli_simplified_flow", "true"),
        ("state", state),
        ("originator", ORIGINATOR),
    ]);
    Ok(url.into())
}

#[derive(Deserialize)]
#[allow(clippy::struct_field_names)]
struct RawTokens {
    id_token: Secret,
    access_token: Secret,
    refresh_token: Secret,
}

fn exchange_request(
    client: &reqwest::Client,
    issuer: &str,
    redirect: &str,
    code: &str,
    verifier: &str,
) -> reqwest::RequestBuilder {
    client.post(format!("{issuer}/oauth/token")).form(&[
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect),
        ("client_id", CLIENT_ID),
        ("code_verifier", verifier),
    ])
}

async fn exchange_code(
    client: &reqwest::Client,
    issuer: &str,
    redirect: &str,
    code: &str,
    verifier: &str,
) -> Result<RawTokens, String> {
    let response = exchange_request(client, issuer, redirect, code, verifier)
        .send()
        .await
        .map_err(|e| format!("token exchange request failed: {e}"))?;
    super::json_or_error(response, "token exchange").await
}

#[derive(Deserialize)]
#[allow(clippy::struct_field_names)]
struct UserCode {
    device_auth_id: String,
    #[serde(alias = "usercode")]
    user_code: String,
    #[serde(default = "default_interval", deserialize_with = "interval_secs")]
    interval: u64,
}
fn default_interval() -> u64 {
    5
}
fn interval_secs<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Interval {
        Num(u64),
        Str(String),
    }
    let value = match Interval::deserialize(d)? {
        Interval::Num(n) => n,
        Interval::Str(s) => s.trim().parse().map_err(serde::de::Error::custom)?,
    };
    Ok(if value == 0 {
        default_interval()
    } else {
        value
    })
}
#[derive(Deserialize)]
struct PollSuccess {
    authorization_code: String,
    code_verifier: String,
}

pub(super) async fn device(
    client: &reqwest::Client,
    _sign_in: &SignIn,
    on_phase: impl Fn(LoginPhase),
    cancel: &Arc<AtomicBool>,
) -> Result<OAuthToken, String> {
    let response = user_code_request(client, ISSUER)
        .send()
        .await
        .map_err(|e| format!("device code request failed: {e}"))?;
    let code: UserCode = super::json_or_error(response, "device code request").await?;
    on_phase(LoginPhase::AwaitingDevice {
        user_code: code.user_code.clone(),
        url: format!("{ISSUER}/codex/device"),
        expires_in: "15 minutes".into(),
    });
    let poll = poll_for_code(client, ISSUER, &code, cancel, MAX_WAIT).await?;
    on_phase(LoginPhase::ExchangingCode);
    finalize(
        exchange_code(
            client,
            ISSUER,
            &format!("{ISSUER}/deviceauth/callback"),
            &poll.authorization_code,
            &poll.code_verifier,
        )
        .await?,
    )
}

fn user_code_request(client: &reqwest::Client, issuer: &str) -> reqwest::RequestBuilder {
    client
        .post(format!("{issuer}/api/accounts/deviceauth/usercode"))
        .json(&serde_json::json!({"client_id": CLIENT_ID}))
}
fn poll_request(
    client: &reqwest::Client,
    issuer: &str,
    code: &UserCode,
) -> reqwest::RequestBuilder {
    client.post(format!("{issuer}/api/accounts/deviceauth/token"))
        .json(&serde_json::json!({"device_auth_id": code.device_auth_id, "user_code": code.user_code}))
}
fn remaining(
    start: Instant,
    lifetime: Duration,
    cancel: &Arc<AtomicBool>,
) -> Result<Duration, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("sign-in cancelled".into());
    }
    lifetime
        .checked_sub(start.elapsed())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| "device sign-in timed out after 15 minutes".into())
}
fn pending(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 403 | 404)
}
async fn poll_for_code(
    client: &reqwest::Client,
    issuer: &str,
    code: &UserCode,
    cancel: &Arc<AtomicBool>,
    lifetime: Duration,
) -> Result<PollSuccess, String> {
    let start = Instant::now();
    loop {
        let left = remaining(start, lifetime, cancel)?;
        let response = poll_request(client, issuer, code)
            .timeout(left.min(Duration::from_secs(30)))
            .send()
            .await
            .map_err(|e| format!("device token poll failed: {e}"))?;
        if pending(response.status()) {
            let left = remaining(start, lifetime, cancel)?;
            super::wait(Duration::from_secs(code.interval).min(left), cancel).await?;
            continue;
        }
        let success = super::json_or_error(response, "device token poll").await?;
        remaining(start, lifetime, cancel)?;
        return Ok(success);
    }
}

#[derive(Deserialize)]
struct AuthClaims {
    chatgpt_account_id: Option<String>,
    chatgpt_plan_type: Option<String>,
}
#[derive(Deserialize)]
struct IdClaims {
    sub: Option<String>,
    email: Option<String>,
    #[serde(rename = "https://api.openai.com/auth")]
    auth: Option<AuthClaims>,
    organizations: Option<Vec<Organization>>,
}
#[derive(Deserialize)]
struct Organization {
    title: Option<String>,
    is_default: Option<bool>,
}
fn workspace_title(claims: &IdClaims) -> Option<String> {
    claims
        .organizations
        .as_ref()?
        .iter()
        .find(|o| o.is_default == Some(true))?
        .title
        .clone()
}
fn decode_claims(jwt: &str) -> Option<IdClaims> {
    super::jwt_payload(jwt).ok()
}
#[derive(Deserialize)]
struct ExpClaims {
    exp: Option<i64>,
}
fn jwt_exp(jwt: &str) -> Option<u64> {
    u64::try_from(super::jwt_payload::<ExpClaims>(jwt).ok()?.exp?).ok()
}
fn expiry_secs(access: &str, id: Option<&str>) -> u64 {
    jwt_exp(access)
        .or_else(|| id.and_then(jwt_exp))
        .unwrap_or_else(|| crate::app::now_secs() + 3600)
}
fn nonempty(value: Option<&str>) -> Option<&str> {
    value.filter(|s| !s.trim().is_empty())
}
fn finalize(raw: RawTokens) -> Result<OAuthToken, String> {
    if [&raw.access_token, &raw.refresh_token]
        .iter()
        .any(|token| nonempty(Some(token.expose())).is_none())
    {
        return Err(
            "Codex sign-in returned an empty access or refresh token; sign in again".into(),
        );
    }
    let claims = decode_claims(raw.id_token.expose())
        .ok_or_else(|| "Codex sign-in returned an invalid ID token; sign in again".to_owned())?;
    let subject = nonempty(claims.sub.as_deref())
        .ok_or_else(|| "Codex sign-in did not return a subject; sign in again".to_owned())?;
    let auth = claims.auth.as_ref();
    let account_id =
        nonempty(auth.and_then(|a| a.chatgpt_account_id.as_deref())).ok_or_else(|| {
            "Codex sign-in did not return a backend account id; sign in again".to_owned()
        })?;
    let issued = format!(
        "{}:{}",
        URL_SAFE_NO_PAD.encode(subject),
        URL_SAFE_NO_PAD.encode(account_id)
    );
    Ok(OAuthToken {
        expires_at: expiry_secs(raw.access_token.expose(), Some(raw.id_token.expose())),
        access_token: raw.access_token,
        refresh_token: raw.refresh_token,
        issued,
        email: claims.email.clone(),
        grant: Grant::Codex {
            account_id: account_id.into(),
            workspace: workspace_title(&claims),
            plan: auth.and_then(|a| a.chatgpt_plan_type.clone()),
        },
    })
}

#[derive(Deserialize)]
#[allow(clippy::struct_field_names)]
struct RefreshResponse {
    access_token: Option<Secret>,
    refresh_token: Option<Secret>,
    id_token: Option<Secret>,
}

fn refresh_request(
    client: &reqwest::Client,
    issuer: &str,
    current: &OAuthToken,
) -> reqwest::RequestBuilder {
    client.post(format!("{issuer}/oauth/token")).json(&serde_json::json!({
        "client_id": CLIENT_ID, "grant_type": "refresh_token", "refresh_token": current.refresh_token.expose(),
    }))
}
pub(super) async fn refresh(
    client: &reqwest::Client,
    current: &OAuthToken,
    account_id: &str,
    workspace: Option<&str>,
    plan: Option<&str>,
) -> Result<OAuthToken, RefreshError> {
    let response = submit_refresh(refresh_request(client, ISSUER, current), current).await?;
    renewed(current, account_id, workspace, plan, response).map_err(RefreshError::Ambiguous)
}

/// A claim the reply omits stays as it was.
fn renewed(
    current: &OAuthToken,
    account_id: &str,
    workspace: Option<&str>,
    plan: Option<&str>,
    response: RefreshResponse,
) -> Result<OAuthToken, RefreshFailure> {
    let access_token = response
        .access_token
        .ok_or(RefreshFailure::MissingToken(RefreshTokenField::Access))?;
    if access_token.expose().trim().is_empty() {
        return Err(RefreshFailure::EmptyToken(RefreshTokenField::Access));
    }
    if response
        .refresh_token
        .as_ref()
        .is_some_and(|token| token.expose().trim().is_empty())
    {
        return Err(RefreshFailure::EmptyToken(RefreshTokenField::Refresh));
    }
    let id_token = response.id_token.as_ref().map(Secret::expose);
    let claims = id_token.and_then(decode_claims);
    let auth = claims.as_ref().and_then(|c| c.auth.as_ref());
    Ok(OAuthToken {
        expires_at: expiry_secs(access_token.expose(), id_token),
        access_token,
        refresh_token: response
            .refresh_token
            .unwrap_or_else(|| current.refresh_token.clone()),
        email: claims
            .as_ref()
            .and_then(|c| c.email.clone())
            .or_else(|| current.email.clone()),
        issued: current.issued.clone(),
        grant: Grant::Codex {
            account_id: account_id.to_string(),
            workspace: claims
                .as_ref()
                .and_then(workspace_title)
                .or_else(|| workspace.map(str::to_owned)),
            plan: auth
                .and_then(|a| a.chatgpt_plan_type.clone())
                .or_else(|| plan.map(str::to_owned)),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::fixture::{Peer, client, jwt};
    use serde_json::{Value, json};

    fn raw(subject: &str, account: &str) -> RawTokens {
        RawTokens {
            access_token: "access".into(),
            refresh_token: "refresh".into(),
            id_token: jwt(&json!({
                "sub": subject, "email": "alex@example.com",
                "https://api.openai.com/auth": {
                    "chatgpt_account_id": account, "chatgpt_plan_type": "pro"
                },
                "organizations": [{"title": "Acme", "is_default": true}]
            }))
            .into(),
        }
    }

    #[test]
    fn identity_is_the_injective_subject_backend_pair() {
        let issued = |subject, account| finalize(raw(subject, account)).unwrap().issued;
        let pairs = [("a:b", "c"), ("a", "b:c"), ("a", "c"), ("b", "c")];
        let distinct: std::collections::BTreeSet<_> =
            pairs.iter().map(|(s, a)| issued(s, a)).collect();
        assert_eq!(distinct.len(), pairs.len());
        assert_eq!(issued("a", "c"), issued("a", "c"));
        let handle = finalize(raw("a", "c")).unwrap().handle();
        assert_eq!(handle, "alex@example.com (Acme)");
    }

    #[test]
    fn a_grant_without_an_identity_or_a_token_is_refused() {
        let good = || raw("a", "b");
        for (case, bad) in [
            ("no subject", raw(" ", "b")),
            ("no account", raw("a", "")),
            (
                "no claims",
                RawTokens {
                    id_token: jwt(&json!({})).into(),
                    ..good()
                },
            ),
            (
                "no access token",
                RawTokens {
                    access_token: "  ".into(),
                    ..good()
                },
            ),
            (
                "no refresh token",
                RawTokens {
                    refresh_token: "".into(),
                    ..good()
                },
            ),
        ] {
            assert!(finalize(bad).is_err(), "{case}");
        }
    }

    fn renew(current: &OAuthToken, reply: Value) -> Result<OAuthToken, RefreshFailure> {
        let response = serde_json::from_value(reply).unwrap();
        renewed(current, "backend", Some("Acme"), Some("pro"), response)
    }

    fn grant(workspace: &str, plan: &str) -> Grant {
        Grant::Codex {
            account_id: "backend".into(),
            workspace: Some(workspace.into()),
            plan: Some(plan.into()),
        }
    }

    #[test]
    fn a_refresh_updates_only_credentials_and_display_metadata() {
        let current = finalize(raw("subject", "backend")).unwrap();
        let changed = jwt(&json!({
            "sub": "other", "email": "new@example.com", "exp": 12345,
            "https://api.openai.com/auth": {
                "chatgpt_account_id": "other-backend", "chatgpt_plan_type": "team"
            },
            "organizations": [{"title": "New workspace", "is_default": true}],
        }));
        let fresh = renew(
            &current,
            json!({"access_token": "new", "id_token": changed}),
        )
        .unwrap();
        assert_eq!(fresh.issued, current.issued);
        assert_eq!(fresh.email.as_deref(), Some("new@example.com"));
        assert_eq!(fresh.expires_at, 12345);
        assert_eq!(fresh.refresh_token.expose(), "refresh");
        assert_eq!(fresh.grant, grant("New workspace", "team"));

        let reply = json!({"access_token": "new", "refresh_token": "rotated"});
        let kept = renew(&current, reply).unwrap();
        assert_eq!(kept.grant, grant("Acme", "pro"));
        assert_eq!(kept.email, current.email);
        assert_eq!(kept.refresh_token.expose(), "rotated");
    }

    #[test]
    fn a_refresh_reply_with_an_unusable_token_is_refused() {
        let current = finalize(raw("subject", "backend")).unwrap();
        for (reply, failure) in [
            (
                json!({}),
                RefreshFailure::MissingToken(RefreshTokenField::Access),
            ),
            (
                json!({"access_token": "  "}),
                RefreshFailure::EmptyToken(RefreshTokenField::Access),
            ),
            (
                json!({"access_token": "new", "refresh_token": " "}),
                RefreshFailure::EmptyToken(RefreshTokenField::Refresh),
            ),
        ] {
            assert_eq!(renew(&current, reply).unwrap_err(), failure);
        }
    }

    #[test]
    fn expiry_uses_access_then_id_then_one_hour() {
        let access = jwt(&json!({"exp": 123}));
        let id = jwt(&json!({"exp": 456}));
        assert_eq!(expiry_secs(&access, Some(&id)), 123);
        assert_eq!(expiry_secs("opaque", Some(&id)), 456);
        let before = crate::app::now_secs() + 3600;
        let expiry = expiry_secs("opaque", None);
        assert!((before..=crate::app::now_secs() + 3600).contains(&expiry));
    }

    #[test]
    fn an_interval_is_a_positive_number_or_its_spelling() {
        let read = |interval: &str| {
            let wire = format!(r#"{{"device_auth_id":"d","usercode":"u"{interval}}}"#);
            let code: Result<UserCode, _> = serde_json::from_str(&wire);
            code.ok().map(|code| code.interval)
        };
        for (interval, expected) in [
            ("", Some(5)),
            (r#","interval":0"#, Some(5)),
            (r#","interval":3"#, Some(3)),
            (r#","interval":" 4 ""#, Some(4)),
            (r#","interval":-1"#, None),
            (r#","interval":"bad""#, None),
            (r#","interval":null"#, None),
        ] {
            assert_eq!(read(interval), expected, "{interval}");
        }
    }

    #[test]
    fn version_override_is_one_encoded_query_value() {
        assert_eq!(version(Some("  ")), DEFAULT_CODEX_CLIENT_VERSION);
        assert_eq!(version(Some(" 1.2.3 ")), "1.2.3");
        let endpoint = crate::provider::Login::Codex.service().endpoint;
        let url = reqwest::Url::parse(&models_url_for(&endpoint, "1&extra=value +")).unwrap();
        let query: Vec<_> = url.query_pairs().collect();
        assert_eq!(query, [("client_version".into(), "1&extra=value +".into())]);
    }

    /// One poll, whose reply says `status` and comes in two parts, `between`
    /// run between them.
    async fn polled(
        status: u16,
        lifetime: Duration,
        cancel: &Arc<AtomicBool>,
        between: impl FnOnce(),
    ) -> String {
        let mut peer = Peer::start().await;
        let issuer = peer.url.clone();
        let code = UserCode {
            device_auth_id: "d".into(),
            user_code: "u".into(),
            interval: 60,
        };
        let client = client();
        let (ended, ()) = tokio::join!(
            poll_for_code(&client, &issuer, &code, cancel, lifetime),
            async {
                peer.request().await;
                let body = r#"{"authorization_code":"code","code_verifier":"verifier"}"#;
                let length = body.len();
                peer.say(&format!(
                    "HTTP/1.1 {status} x\r\nContent-Length: {length}\r\n\r\n"
                ));
                between();
                peer.say(body);
                peer.hang_up();
            }
        );
        assert_eq!(peer.waiting(), 0, "a second poll");
        ended.err().unwrap()
    }

    #[tokio::test]
    async fn a_poll_ends_at_its_lifetime_or_a_cancellation() {
        let cancel = Arc::default();
        let lifetime = Duration::from_millis(400);
        let ended = polled(403, lifetime, &cancel, || ()).await;
        assert!(ended.contains("timed out"), "{ended}");
        for status in [403, 200] {
            cancel.store(false, Ordering::Relaxed);
            let cancelling = || cancel.store(true, Ordering::Relaxed);
            let ended = polled(status, MAX_WAIT, &cancel, cancelling).await;
            assert!(ended.contains("cancelled"), "{status}: {ended}");
        }
    }
}
