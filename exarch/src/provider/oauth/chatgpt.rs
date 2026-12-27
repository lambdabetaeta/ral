//! `OpenAI`'s devday token-sharing protocol, retaining its issued-client flow.

use super::{
    Grant, LoginPhase, OAuthToken, RefreshError, RefreshResponse, Revocation, SignIn,
    json_or_error, jwt_payload, loopback, revoke_at, submit_refresh,
};
use crate::failure::RefreshFailure;
use crate::provider::credential::Secret;
use serde::Deserialize;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

const AUTHORIZE_URL: &str = "https://auth.openai.com/api/accounts/authorize";
const TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
const DISCOVERY_URL: &str = "https://auth.openai.com/.well-known/openid-configuration";
/// The first-registration client; the callback answers with the issued one.
const DYNAMIC_CLIENT: &str = "dynamic_agent_client";
const AGENT_NAME: &str = "exarch";
const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// The one scope that authorises plan usage; a grant without it is refused.
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
const RESOURCE: &str = "https://api.openai.com/v1";

#[derive(Deserialize)]
// The suffix is what the token endpoint expects.
#[allow(clippy::struct_field_names)]
struct RawTokens {
    id_token: Secret,
    access_token: Secret,
    refresh_token: Secret,
    expires_in: u64,
    scope: String,
}

struct Granted {
    raw: RawTokens,
    client_id: String,
    nonce: String,
}

pub(super) async fn sign_in(
    client: &reqwest::Client,
    host_id: &str,
    sign_in: &SignIn,
    on_phase: impl Fn(LoginPhase),
    cancel: &Arc<AtomicBool>,
) -> Result<OAuthToken, String> {
    let (verifier, challenge) = super::pkce();
    let state = super::random_b64url(32);
    let nonce = super::random_b64url(32);
    let listener = loopback::bind(&["127.0.0.1:1455", "127.0.0.1:0"])?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("could not read listener address: {e}"))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}{}", loopback::CALLBACK_PATH);
    let url = authorize_url(&redirect_uri, &challenge, &state, &nonce, host_id, sign_in)?;
    // Launch success does not establish that a remote user's browser is visible.
    let _ = loopback::launch_browser(&url);
    on_phase(LoginPhase::AwaitingBrowser { url });

    let cancel = Arc::clone(cancel);
    let callback =
        tokio::task::spawn_blocking(move || loopback::accept_callback(&listener, &state, &cancel))
            .await
            .map_err(|e| format!("callback listener panicked: {e}"))??;
    let client_id = callback_client(sign_in, callback.client_id)?;
    on_phase(LoginPhase::ExchangingCode);
    let raw = exchange_code(client, &client_id, &redirect_uri, &callback.code, &verifier).await?;
    finalize(Granted {
        raw,
        client_id,
        nonce,
    })
}

/// A renewal retains the account's issued client and ID-token hint.
fn previous_grant(sign_in: &SignIn) -> Result<Option<(&Secret, &str)>, String> {
    match sign_in {
        SignIn::New(_, _) => Ok(None),
        SignIn::Renew(token, _) => match &token.grant {
            Grant::Chatgpt {
                id_token,
                client_id,
            } => Ok(Some((id_token, client_id))),
            Grant::Codex { .. } | Grant::Grok => {
                Err("this account does not use the ChatGPT token-sharing flow".to_string())
            }
        },
    }
}

fn callback_client(sign_in: &SignIn, issued: Option<String>) -> Result<String, String> {
    match (previous_grant(sign_in)?, issued) {
        (None, Some(issued)) => Ok(issued),
        (None, None) => Err("the sign-in callback carried no issued client id; OpenAI's registration did not complete".to_string()),
        (Some((_, client_id)), Some(issued)) if issued != client_id => Err("the sign-in callback names a different client than this account's; nothing was changed".to_string()),
        (Some((_, client_id)), _) => Ok(client_id.to_string()),
    }
}

fn authorize_url(
    redirect_uri: &str,
    challenge: &str,
    state: &str,
    nonce: &str,
    host_id: &str,
    sign_in: &SignIn,
) -> Result<String, String> {
    let previous = previous_grant(sign_in)?;
    let client_id = previous.map_or(DYNAMIC_CLIENT, |(_, client_id)| client_id);
    let mut url = reqwest::Url::parse(AUTHORIZE_URL)
        .map_err(|e| format!("could not build authorize URL: {e}"))?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.extend_pairs([
            ("response_type", "code"),
            ("client_id", client_id),
            ("redirect_uri", redirect_uri),
            ("scope", SCOPE),
            ("resource", RESOURCE),
            ("state", state),
            ("nonce", nonce),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256"),
            ("ext_agent_host_id", host_id),
        ]);
        match sign_in {
            SignIn::New(_, _) => {
                pairs.append_pair("agent_name_hint", AGENT_NAME);
            }
            SignIn::Renew(token, _) => {
                if let Some((id_token, _)) = previous {
                    pairs.append_pair("id_token_hint", id_token.expose());
                }
                if let Some(email) = &token.email {
                    pairs.append_pair("login_hint", email);
                }
            }
        }
    }
    Ok(url.into())
}

async fn exchange_code(
    client: &reqwest::Client,
    client_id: &str,
    redirect_uri: &str,
    code: &str,
    verifier: &str,
) -> Result<RawTokens, String> {
    let resp = client
        .post(TOKEN_URL)
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", verifier),
            ("redirect_uri", redirect_uri),
            ("client_id", client_id),
            ("resource", RESOURCE),
        ])
        .send()
        .await
        .map_err(|e| format!("token exchange request failed: {e}"))?;
    json_or_error(resp, "token exchange").await
}

/// The unverified payload arrives directly from the issuer over TLS; it is
/// used for account naming and this attempt's nonce, not as an auth verifier.
#[derive(Deserialize)]
struct IdClaims {
    sub: String,
    nonce: Option<String>,
    email: Option<String>,
}

fn finalize(granted: Granted) -> Result<OAuthToken, String> {
    let Granted {
        raw,
        client_id,
        nonce,
    } = granted;
    if !raw
        .scope
        .split_whitespace()
        .any(|scope| scope == PLAN_SCOPE)
    {
        return Err(format!(
            "the sign-in granted no ChatGPT plan usage (scope: {}); does this account's plan allow sharing with apps?",
            raw.scope
        ));
    }
    let claims: IdClaims = jwt_payload(raw.id_token.expose())?;
    if claims.nonce.as_deref() != Some(nonce.as_str()) {
        return Err("the sign-in's ID token answers a different attempt; try again".to_string());
    }
    if claims.sub.is_empty() {
        return Err("the sign-in's ID token carried no account subject".to_string());
    }
    Ok(OAuthToken {
        access_token: raw.access_token,
        refresh_token: raw.refresh_token,
        issued: claims.sub,
        email: claims.email,
        expires_at: crate::app::now_secs() + raw.expires_in,
        grant: Grant::Chatgpt {
            id_token: raw.id_token,
            client_id,
        },
    })
}

pub(super) async fn refresh(
    client: &reqwest::Client,
    current: &OAuthToken,
    client_id: &str,
    id_token: &Secret,
) -> Result<OAuthToken, RefreshError> {
    let request = client.post(TOKEN_URL).form(&[
        ("grant_type", "refresh_token"),
        ("client_id", client_id),
        ("refresh_token", current.refresh_token.expose()),
        ("resource", RESOURCE),
    ]);
    let resp = submit_refresh(request, current).await?;
    renewed(current, client_id, id_token, resp).map_err(RefreshError::Ambiguous)
}

fn renewed(
    current: &OAuthToken,
    client_id: &str,
    id_token: &Secret,
    resp: RefreshResponse,
) -> Result<OAuthToken, RefreshFailure> {
    let resp = resp.usable()?;
    let email = resp
        .id_token
        .as_ref()
        .and_then(|jwt| jwt_payload::<IdClaims>(jwt.expose()).ok())
        .and_then(|claims| claims.email)
        .or_else(|| current.email.clone());
    Ok(OAuthToken {
        access_token: resp.access_token,
        refresh_token: resp
            .refresh_token
            .unwrap_or_else(|| current.refresh_token.clone()),
        email,
        expires_at: crate::app::now_secs() + resp.expires_in.unwrap_or(3600),
        issued: current.issued.clone(),
        grant: Grant::Chatgpt {
            id_token: resp.id_token.unwrap_or_else(|| id_token.clone()),
            client_id: client_id.to_string(),
        },
    })
}

pub(super) async fn revoke(token: &OAuthToken, client_id: &str) -> Result<Revocation, String> {
    revoke_at(DISCOVERY_URL, token, client_id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::fixture::{jwt, token};
    use crate::provider::identity::Login;
    use crate::provider::oauth::Method;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn current() -> OAuthToken {
        token(Login::Chatgpt, "subject", Some("old@work"))
    }

    fn renew(reply: serde_json::Value) -> Result<OAuthToken, RefreshFailure> {
        let response = serde_json::from_value(reply).unwrap();
        renewed(&current(), "client", &"id".into(), response)
    }

    #[test]
    fn a_refresh_keeps_what_the_reply_omits() {
        let renamed = jwt(&json!({"sub": "other", "email": "new@work"}));
        for (reply, refresh, email, id) in [
            (json!({"access_token": "new"}), "rt", "old@work", "id"),
            (
                json!({"access_token": "new", "refresh_token": "fresh", "id_token": renamed}),
                "fresh",
                "new@work",
                &*renamed,
            ),
        ] {
            let fresh = renew(reply).unwrap();
            assert_eq!(fresh.issued, "subject");
            assert_eq!(fresh.access_token.expose(), "new");
            assert_eq!(fresh.refresh_token.expose(), refresh);
            assert_eq!(fresh.email.as_deref(), Some(email));
            let grant = Grant::Chatgpt {
                id_token: id.into(),
                client_id: "client".into(),
            };
            assert_eq!(fresh.grant, grant);
        }
        for empty in ["access_token", "refresh_token", "id_token"] {
            let mut reply = json!({"access_token": "new"});
            reply[empty] = json!("");
            assert!(
                matches!(renew(reply), Err(RefreshFailure::EmptyToken(_))),
                "{empty}"
            );
        }
    }

    #[test]
    fn a_grant_needs_the_plan_scope_this_attempts_nonce_and_a_subject() {
        const FULL: &str = "openid email chatgpt.tokens.use.direct";
        for (scope, claims, refusal) in [
            (FULL, json!({"sub": "a", "nonce": "n1"}), None),
            (
                "openid email",
                json!({"sub": "a", "nonce": "n1"}),
                Some("plan usage"),
            ),
            (
                FULL,
                json!({"sub": "a", "nonce": "other"}),
                Some("different attempt"),
            ),
            (FULL, json!({"nonce": "n1"}), Some("sub")),
            (
                FULL,
                json!({"sub": "", "nonce": "n1"}),
                Some("no account subject"),
            ),
        ] {
            let finalized = finalize(Granted {
                raw: RawTokens {
                    id_token: jwt(&claims).into(),
                    access_token: "at".into(),
                    refresh_token: "rt".into(),
                    expires_in: 3600,
                    scope: scope.into(),
                },
                client_id: "client".into(),
                nonce: "n1".into(),
            });
            match (finalized, refusal) {
                (Ok(token), None) => assert_eq!(token.issued, "a"),
                (Err(error), Some(refusal)) => assert!(error.contains(refusal), "{error}"),
                (finalized, _) => panic!("{claims}: {finalized:?}"),
            }
        }
    }

    #[test]
    fn a_registration_needs_an_issued_client_and_a_renewal_pins_its_own() {
        let new = SignIn::New(Login::Chatgpt, Method::Browser);
        let renew = SignIn::Renew(current(), Method::Browser);
        for (sign_in, issued, expected) in [
            (&new, None, None),
            (&new, Some("issued"), Some("issued")),
            (&renew, None, Some("client")),
            (&renew, Some("client"), Some("client")),
            (&renew, Some("other"), None),
        ] {
            let named = callback_client(sign_in, issued.map(str::to_owned));
            assert_eq!(named.ok().as_deref(), expected, "{issued:?}");
        }
    }

    #[test]
    fn an_authorize_url_registers_a_new_client_or_hints_at_the_renewed_account() {
        for (sign_in, own) in [
            (
                SignIn::New(Login::Chatgpt, Method::Browser),
                [
                    ("client_id", DYNAMIC_CLIENT),
                    ("agent_name_hint", AGENT_NAME),
                ]
                .as_slice(),
            ),
            (
                SignIn::Renew(current(), Method::Browser),
                &[
                    ("client_id", "client"),
                    ("id_token_hint", "id"),
                    ("login_hint", "old@work"),
                ],
            ),
        ] {
            let url = authorize_url(
                "http://back",
                "challenge",
                "state",
                "nonce",
                "host",
                &sign_in,
            );
            let url = reqwest::Url::parse(&url.unwrap()).unwrap();
            assert_eq!(url.path(), "/api/accounts/authorize");
            let shared = [
                ("response_type", "code"),
                ("redirect_uri", "http://back"),
                ("scope", SCOPE),
                ("resource", RESOURCE),
                ("state", "state"),
                ("nonce", "nonce"),
                ("code_challenge", "challenge"),
                ("code_challenge_method", "S256"),
                ("ext_agent_host_id", "host"),
            ];
            let expected = shared.iter().chain(own).copied().collect();
            let pairs: Vec<_> = url.query_pairs().into_owned().collect();
            let pairs: BTreeMap<&str, &str> = pairs.iter().map(|(k, v)| (&**k, &**v)).collect();
            assert_eq!(pairs, expected);
        }
    }
}
