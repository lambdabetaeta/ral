//! Independent plan sign-ins, account credentials and issuer-specific flows.
//!
//! The grant selects the service and protocol. A service-qualified account id
//! keys persistence and live credentials; renewal and refresh never re-key it.

mod chatgpt;
pub(super) mod codex;
mod grok;
mod loopback;
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod refresh_tests;
mod session;
pub(super) mod store;
pub use session::CredentialHandle;
pub(super) use session::PrepareError;
use store::{read_at, state};

use crate::app::EXARCH;
use crate::failure::{RefreshFailure, RefreshTokenField, response};
use crate::provider::credential::{Secret, redacted};
use crate::provider::error::worded;
use crate::provider::identity::{self, Account, AccountId, Login};
use crate::provider::{CREDENTIALS, EXECUTOR};
use crate::site::{Silent, site};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ral_core::data::json as typed_json;
use ral_core::own::OwnDir;
use ral_core::path::XdgKind;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Expiry is actual expiry; every route uses this one refresh margin.
const REFRESH_WINDOW_SECS: u64 = 5 * 60;

/// One account's credential.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OAuthToken {
    pub access_token: Secret,
    pub refresh_token: Secret,
    /// Opaque issuer-local identity, qualified by service in an account id.
    pub issued: String,
    pub email: Option<String>,
    /// Actual access-token expiry, in Unix seconds.
    pub expires_at: u64,
    pub grant: Grant,
}

/// Protocol-specific credentials and naming metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Grant {
    Chatgpt {
        /// Retained for a future renewal's `id_token_hint`.
        id_token: Secret,
        client_id: String,
    },
    Codex {
        /// Raw backend id, not the composite local `issued` identity.
        account_id: String,
        workspace: Option<String>,
        plan: Option<String>,
    },
    Grok,
}

impl OAuthToken {
    pub fn login(&self) -> Login {
        match &self.grant {
            Grant::Chatgpt { .. } => Login::Chatgpt,
            Grant::Codex { .. } => Login::Codex,
            Grant::Grok => Login::Grok,
        }
    }

    pub fn is_stale(&self) -> bool {
        self.expires_at <= crate::app::now_secs().saturating_add(REFRESH_WINDOW_SECS)
    }

    /// Email, else identity, with Codex's workspace-before-plan qualifier.
    pub fn handle(&self) -> String {
        let handle = self.email.as_deref().unwrap_or(&self.issued);
        if let Grant::Codex {
            workspace, plan, ..
        } = &self.grant
            && let Some(qualifier) = workspace.as_ref().or(plan.as_ref())
        {
            return format!("{handle} ({qualifier})");
        }
        handle.to_string()
    }

    /// Lowercase request headers; only Codex receives backend-specific ones.
    pub fn request_headers(&self, accept: &str) -> Vec<(String, String)> {
        let bearer = format!("Bearer {}", self.access_token.expose());
        let mut headers = vec![
            ("authorization".into(), bearer),
            ("accept".into(), accept.into()),
        ];
        if let Grant::Codex { account_id, .. } = &self.grant {
            headers.extend([
                ("chatgpt-account-id".into(), account_id.clone()),
                ("openai-beta".into(), "responses=experimental".into()),
                ("originator".into(), codex::ORIGINATOR.into()),
                (
                    "user-agent".into(),
                    format!("codex_cli_rs/{}", codex::codex_client_version()),
                ),
            ]);
        }
        headers
    }

    pub fn auth_data(&self, endpoint: &str) -> genai::resolver::AuthData {
        match &self.grant {
            Grant::Chatgpt { .. } | Grant::Grok => {
                genai::resolver::AuthData::from_single(self.access_token.expose())
            }
            Grant::Codex { .. } => genai::resolver::AuthData::RequestOverride {
                url: format!("{endpoint}responses"),
                headers: self.request_headers("text/event-stream").into(),
            },
        }
    }
}

pub(crate) fn to_account(token: &OAuthToken) -> Account {
    Account::login(token.login(), &token.issued, token.handle())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Browser,
    Device,
}

impl Method {
    pub const ALL: [Self; 2] = [Self::Browser, Self::Device];

    /// The flow as a person names it.
    pub const fn noun(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::Device => "device code",
        }
    }

    /// The flow as a person reads it.
    const fn phrase(self) -> &'static str {
        match self {
            Self::Browser => "a browser",
            Self::Device => "a device code",
        }
    }
}

pub fn methods(login: Login) -> &'static [Method] {
    match login {
        Login::Chatgpt => &[Method::Browser],
        Login::Codex => &[Method::Browser, Method::Device],
        Login::Grok => &[Method::Device],
    }
}

#[derive(Clone)]
pub enum SignIn {
    New(Login, Method),
    Renew(OAuthToken, Method),
}

impl SignIn {
    pub fn login(&self) -> Login {
        match self {
            Self::New(login, _) => *login,
            Self::Renew(token, _) => token.login(),
        }
    }

    pub fn method(&self) -> Method {
        match self {
            Self::New(_, method) | Self::Renew(_, method) => *method,
        }
    }
}

pub enum LoginPhase {
    AwaitingBrowser {
        url: String,
    },
    AwaitingDevice {
        user_code: String,
        url: String,
        expires_in: String,
    },
    ExchangingCode,
}

impl LoginPhase {
    pub fn stderr_line(&self) -> Option<String> {
        match self {
            Self::AwaitingBrowser { url } => Some(format!(
                "Open this URL in your browser to sign in:\n  {url}\nWaiting for sign-in to complete..."
            )),
            Self::AwaitingDevice {
                user_code,
                url,
                expires_in,
            } => Some(format!(
                "To sign in, open {url} and enter this code (expires in {expires_in}):\n  {user_code}"
            )),
            Self::ExchangingCode => None,
        }
    }
}

fn validate_method(login: Login, method: Method) -> Result<(), String> {
    let offered = methods(login);
    if offered.contains(&method) {
        return Ok(());
    }
    let offered: Vec<_> = offered.iter().map(|m| m.phrase()).collect();
    Err(format!(
        "{} signs in through {}, not {}",
        login.title(),
        offered.join(" or "),
        method.phrase()
    ))
}

/// Run one interactive flow and persist only a completed, uncancelled login.
///
/// # Errors
/// Unsupported methods and already-cancelled requests fail before any network
/// or state access. Flow, renewal and persistence failures are errors.
pub fn login_flow(
    sign_in: &SignIn,
    on_phase: impl Fn(LoginPhase),
    cancel: &Arc<AtomicBool>,
) -> Result<(CredentialHandle, bool), String> {
    validate_method(sign_in.login(), sign_in.method())?;
    cancelled(cancel)?;
    let client = http_client()?;
    let token = match (sign_in.login(), sign_in.method()) {
        (Login::Chatgpt, Method::Browser) => {
            let host = host_id()?;
            EXECUTOR.block_on(chatgpt::sign_in(&client, &host, sign_in, on_phase, cancel))
        }
        (Login::Codex, Method::Browser) => {
            EXECUTOR.block_on(codex::browser(&client, on_phase, cancel))
        }
        (Login::Codex, Method::Device) => {
            EXECUTOR.block_on(codex::device(&client, on_phase, cancel))
        }
        (Login::Grok, Method::Device) => EXECUTOR.block_on(grok::device(&client, on_phase, cancel)),
        (Login::Chatgpt, Method::Device) | (Login::Grok, Method::Browser) => {
            unreachable!("unsupported methods were rejected above")
        }
    }?;
    // HTTP exchange does not poll the flag. A late cancellation must not save.
    cancelled(cancel)?;
    let renewing = match sign_in {
        SignIn::Renew(previous, _) => Some(previous.clone()),
        SignIn::New(..) => None,
    };
    let state = state().map_err(|error| error.to_string())?;
    let cancel = Arc::clone(cancel);
    session::transaction(&state, move |lease| {
        cancelled(&cancel)?;
        lease.commit_login(renewing.as_ref(), &token)
    })
}

/// CLI sign-in, with a service-scoped optional renewal target.
///
/// # Errors
/// Returns flow/store errors, or a missing or ambiguous renewal target.
pub fn login(service: Login, account: Option<String>, device: bool) -> Result<(), String> {
    let method = if device {
        Method::Device
    } else {
        methods(service)[0]
    };
    validate_method(service, method)?;
    let sign_in = match account {
        None => SignIn::New(service, method),
        Some(name) => SignIn::Renew(renewal_target(&stored()?, service, &name)?, method),
    };
    let (token, replaced) = login_flow(
        &sign_in,
        |phase| {
            if let Some(line) = phase.stderr_line() {
                ral_core::errln!("{line}");
            }
        },
        &Arc::new(AtomicBool::new(false)),
    )?;
    let verb = if replaced {
        "Updated the login for"
    } else {
        "Signed in to"
    };
    let among = accounts().unwrap_or_default();
    let named = identity::label(&to_account(&token.snapshot()), &among);
    ral_core::errln!("{verb} {named}.");
    Ok(())
}

/// The `login` account among `tokens` whose id is exactly `id`: unlike a typed name, it
/// never falls to an account by its label, service or handle.
///
/// # Errors
/// No such account remains, as when it was signed out elsewhere.
pub fn renewal_by_id(tokens: &[OAuthToken], login: Login, id: &str) -> Result<OAuthToken, String> {
    tokens
        .iter()
        .find(|token| token.login() == login && account_id(token).as_str() == id)
        .cloned()
        .ok_or_else(|| {
            format!(
                "the {} account {id} is no longer signed in; it may have been signed out elsewhere, so sign in as a new account instead",
                login.title()
            )
        })
}

fn renewal_target(tokens: &[OAuthToken], login: Login, name: &str) -> Result<OAuthToken, String> {
    let of_service: Vec<_> = tokens
        .iter()
        .filter(|token| token.login() == login)
        .map(to_account)
        .collect();
    match identity::matching(name, &of_service).as_slice() {
        [one] => renewal_by_id(tokens, login, one.id.as_str()),
        [] => Err(format!(
            "no {} account matches '{name}' (signed in: {})",
            login.service().name,
            identity::roster(&of_service)
        )),
        many => Err(ambiguous(name, "sign in", many)),
    }
}

/// Remove local credentials before best-effort remote revocation.
///
/// # Errors
/// Missing/ambiguous targets and local persistence failure have no remote side effects.
pub fn logout(account: Option<String>, all: bool) -> Result<(), String> {
    let message = logout_at(
        &state().map_err(|error| error.to_string())?,
        account,
        all,
        revoke_all,
    )?;
    ral_core::errln!("{message}");
    Ok(())
}

/// The local command core takes its state and post-removal action explicitly,
/// so lifecycle tests never read the user's store or contact a live issuer.
fn logout_at(
    state: &OwnDir,
    account: Option<String>,
    all: bool,
    on_removed: impl Fn(&[OAuthToken]),
) -> Result<String, String> {
    if all {
        let tokens = clear_all_at(state)?;
        on_removed(&tokens);
        return Ok("Logged out of every signed-in account.".to_string());
    }
    let (_, tokens) = read_at(state).map_err(|error| error.to_string())?;
    let target = match (account, tokens.as_slice()) {
        (Some(name), _) => name,
        (None, []) => return Ok("No signed-in account to log out of.".to_string()),
        (None, [only]) => account_id(only).to_string(),
        (None, _) => {
            return Err(format!(
                "multiple accounts signed in ({}); name one to log out, or pass --all",
                joined_labels(&tokens)
            ));
        }
    };
    match remove_at(state, &target)? {
        Some(removed) => {
            on_removed(std::slice::from_ref(&removed));
            let among: Vec<_> = tokens.iter().map(to_account).collect();
            let label = identity::label(&to_account(&removed), &among);
            Ok(format!("Logged out of {label}."))
        }
        None => Err(format!(
            "no signed-in account matches '{target}' (signed in: {})",
            joined_labels(&tokens)
        )),
    }
}

/// Remove a unique local account; remote revocation is a separate worker job.
pub(crate) fn sign_out(account: &str) -> Result<Option<OAuthToken>, String> {
    remove_at(&state().map_err(|error| error.to_string())?, account)
}

/// What the issuer accepted, not a promise about already-issued access tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Revocation {
    AtIssuer,
    LocalOnly,
}

/// Blocking network operation: never invoke it from a UI thread.
pub(crate) fn revoke_blocking(token: &OAuthToken) -> Result<Revocation, String> {
    match &token.grant {
        Grant::Chatgpt { client_id, .. } => EXECUTOR.block_on(chatgpt::revoke(token, client_id)),
        Grant::Codex { .. } => Ok(Revocation::LocalOnly),
        Grant::Grok => EXECUTOR.block_on(grok::revoke(token)),
    }
}

fn revoke_all(tokens: &[OAuthToken]) {
    let accounts: Vec<_> = tokens.iter().map(to_account).collect();
    for token in tokens {
        let label = identity::label(&to_account(token), &accounts);
        match revoke_blocking(token) {
            Ok(Revocation::AtIssuer) => {}
            Ok(Revocation::LocalOnly) => ral_core::errln!(
                "{label}: removed here only; exarch does not revoke this login at the issuer, so its credentials may still be usable. Revoke app access in the issuer's account settings if available."
            ),
            Err(error) => ral_core::errln!(
                "warning: {label}: removed here, but revocation at the issuer failed: {error}"
            ),
        }
    }
}

fn joined_labels(tokens: &[OAuthToken]) -> String {
    identity::roster(&tokens.iter().map(to_account).collect::<Vec<_>>())
}

/// The sign-ins as the store has them.
///
/// # Errors
/// The store cannot be read.
pub fn stored() -> Result<Vec<OAuthToken>, String> {
    // `state` makes the folder, so it is asked only where there is one.
    let read = OwnDir::xdg_existing(EXARCH.name(), XdgKind::State).and_then(|own| match own {
        Some(own) if own.try_stat(CREDENTIALS)?.is_some() => Ok(read_at(&state()?)?.1),
        _ => Ok(Vec::new()),
    });
    read.map_err(|e| e.to_string())
}

/// The accounts of [`stored`].
///
/// # Errors
/// As that.
pub fn accounts() -> Result<Vec<Account>, String> {
    Ok(stored()?.iter().map(to_account).collect())
}

/// Seed an isolated credential fixture.
///
/// # Errors
/// Reading or replacing the store failed.
#[cfg(any(test, feature = "test-util"))]
pub fn save_one(token: &OAuthToken) -> Result<bool, String> {
    let state = state().map_err(|error| error.to_string())?;
    commit_at(&state, None, token).map(|(_, replaced)| replaced)
}

/// Current persisted accounts, attached to their canonical live owners.
///
/// # Errors
/// The state directory is unavailable, the store is unreadable, or another
/// process held its lease past the deadline.
pub fn credentials() -> Result<Vec<CredentialHandle>, String> {
    session::transaction(
        &state().map_err(|error| error.to_string())?,
        session::StoreLease::credentials,
    )
}

#[cfg(any(test, feature = "test-util"))]
fn commit_at(
    state: &OwnDir,
    renewing: Option<&OAuthToken>,
    token: &OAuthToken,
) -> Result<(CredentialHandle, bool), String> {
    let (renewing, token) = (renewing.cloned(), token.clone());
    session::transaction(state, move |lease| {
        lease.commit_login(renewing.as_ref(), &token)
    })
}

#[cfg(test)]
pub(crate) fn commit_for_test(state: &OwnDir, token: &OAuthToken) -> CredentialHandle {
    commit_at(state, None, token).unwrap().0
}

fn host_id_at(state: &OwnDir) -> Result<String, String> {
    session::transaction(state, session::StoreLease::host_id)
}

/// `ChatGPT` registration's host identity. Other flows never need to mint it.
///
/// # Errors
/// Returns an error if the store cannot be read or the host cannot be persisted.
pub fn host_id() -> Result<String, String> {
    host_id_at(&state().map_err(|error| error.to_string())?)
}

pub(in crate::provider) fn remove_at(
    state: &OwnDir,
    account: &str,
) -> Result<Option<OAuthToken>, String> {
    let account = account.to_string();
    session::transaction(state, move |lease| lease.remove(&account))
}

fn ambiguous(account: &str, action: &str, among: &[&Account]) -> String {
    format!(
        "'{account}' is ambiguous: it names {} signed-in accounts; {action} by account id instead ({})",
        among.len(),
        among
            .iter()
            .map(|account| account.id.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn account_id(token: &OAuthToken) -> AccountId {
    AccountId::of_login(&token.login().service().name, &token.issued)
}

/// What the store held, emptied under its lock; an unreadable one is refused.
fn clear_all_at(state: &OwnDir) -> Result<Vec<OAuthToken>, String> {
    session::transaction(state, session::StoreLease::clear)
}

#[derive(Deserialize)]
#[allow(clippy::struct_field_names)]
pub(super) struct RefreshResponse {
    pub access_token: Secret,
    pub refresh_token: Option<Secret>,
    pub id_token: Option<Secret>,
    pub expires_in: Option<u64>,
}

impl RefreshResponse {
    /// The reply, if no token in it is empty: a saved account with an empty one
    /// is dropped when it is next read.
    fn usable(self) -> Result<Self, RefreshFailure> {
        nonempty_token(Some(&self.access_token), RefreshTokenField::Access)?;
        nonempty_token(self.refresh_token.as_ref(), RefreshTokenField::Refresh)?;
        nonempty_token(self.id_token.as_ref(), RefreshTokenField::Id)?;
        Ok(self)
    }
}

/// Both tokens of a finished sign-in.
fn signed_in_with(access: &Secret, refresh: &Secret) -> Result<(), String> {
    if [access, refresh]
        .iter()
        .any(|token| token.expose().trim().is_empty())
    {
        return Err("the sign-in returned an empty access or refresh token; sign in again".into());
    }
    Ok(())
}

fn nonempty_token(token: Option<&Secret>, field: RefreshTokenField) -> Result<(), RefreshFailure> {
    match token {
        Some(token) if token.expose().trim().is_empty() => Err(RefreshFailure::EmptyToken(field)),
        _ => Ok(()),
    }
}

/// How a refresh exchange failed, by whether the issuer may have rotated the
/// refresh token. Each case retains its cause before rendering.
#[derive(Debug)]
enum RefreshError {
    /// Provably never sent.
    NotSubmitted(RefreshFailure),
    /// A non-success, non-server response: it did not rotate.
    Rejected(RefreshFailure),
    /// Sent, outcome unknown: a 5xx may follow a committed rotation, and a
    /// success we cannot use is included.
    Ambiguous(RefreshFailure),
}

const READ_REPLY: &str = "could not read the credential refresh response";

fn refresh_call(current: &OAuthToken, failed: &str, cause: &str) -> String {
    let service = current.login().service().name;
    format!("service {:?} {failed}: {cause}", service.as_str())
}

/// Submit one refresh request and decode its success body.
async fn submit_refresh<T: DeserializeOwned>(
    request: reqwest::RequestBuilder,
    current: &OAuthToken,
) -> Result<T, RefreshError> {
    let response = request.send().await.map_err(|error| {
        let cause = RefreshFailure::Service(refresh_call(
            current,
            "could not send the credential refresh request",
            &worded(&error).message,
        ));
        if error.is_builder() || error.is_connect() {
            RefreshError::NotSubmitted(cause)
        } else {
            RefreshError::Ambiguous(cause)
        }
    })?;
    let status = response.status();
    if !status.is_success() {
        let cause = refresh_failure(status, response.text().await, current);
        return Err(if status.is_server_error() {
            RefreshError::Ambiguous(cause)
        } else {
            RefreshError::Rejected(cause)
        });
    }
    let bytes = response.bytes().await.map_err(|error| {
        RefreshError::Ambiguous(RefreshFailure::Service(refresh_call(
            current,
            READ_REPLY,
            &worded(&error).message,
        )))
    })?;
    typed_json::from_slice(&bytes).map_err(|cause| {
        RefreshError::Ambiguous(RefreshFailure::Response {
            status: status.as_u16(),
            cause,
        })
    })
}

async fn refresh(current: &OAuthToken) -> Result<OAuthToken, RefreshError> {
    let client = build_http_client().map_err(|error| {
        RefreshError::NotSubmitted(RefreshFailure::Service(refresh_call(
            current,
            "could not build the credential refresh client",
            &worded(&error).message,
        )))
    })?;
    let url = match &current.grant {
        Grant::Chatgpt { .. } => chatgpt::TOKEN_URL,
        Grant::Codex { .. } => codex::TOKEN_URL,
        Grant::Grok => grok::TOKEN_URL,
    };
    renew(&client, url, current).await
}

/// Exchange `current`'s refresh token at `url`.
async fn renew(
    client: &reqwest::Client,
    url: &str,
    current: &OAuthToken,
) -> Result<OAuthToken, RefreshError> {
    let post = client.post(url);
    let token = current.refresh_token.expose();
    let reply = match &current.grant {
        Grant::Chatgpt { client_id, .. } => {
            submit_refresh(chatgpt::refresh_request(post, client_id, token), current).await?
        }
        Grant::Codex { .. } => {
            submit_refresh::<codex::RefreshReply>(codex::refresh_request(post, token), current)
                .await?
                .try_into()
                .map_err(RefreshError::Ambiguous)?
        }
        Grant::Grok => submit_refresh(grok::refresh_request(post, token), current).await?,
    };
    renewed(current, reply).map_err(RefreshError::Ambiguous)
}

/// `current` as `reply` renews it: what a reply omits stays.
fn renewed(current: &OAuthToken, reply: RefreshResponse) -> Result<OAuthToken, RefreshFailure> {
    #[derive(Deserialize)]
    struct Claims {
        email: Option<String>,
    }
    let reply = reply.usable()?;
    let now = crate::app::now_secs();
    let mut next = current.clone();
    next.expires_at = match &mut next.grant {
        Grant::Chatgpt { id_token, .. } => {
            if let Some(hint) = &reply.id_token {
                id_token.clone_from(hint);
            }
            now + reply.expires_in.unwrap_or(3600)
        }
        Grant::Codex {
            workspace, plan, ..
        } => codex::patch(&reply, workspace, plan),
        Grant::Grok => grok::expires_at(reply.expires_in, now)?,
    };
    let claims = (reply.id_token).and_then(|jwt| jwt_payload::<Claims>(jwt.expose()).ok());
    next.email = claims.and_then(|claims| claims.email).or(next.email);
    next.access_token = reply.access_token;
    if let Some(refresh_token) = reply.refresh_token {
        next.refresh_token = refresh_token;
    }
    Ok(next)
}

/// Issuer discovery and revocation retain their independent ten-second bounds.
pub(super) async fn revoke_at(
    discovery_url: &str,
    token: &OAuthToken,
    client_id: &str,
) -> Result<Revocation, String> {
    #[derive(Deserialize)]
    struct Discovery {
        revocation_endpoint: String,
    }
    let client = http_client()?;
    let discovery = client.get(discovery_url).timeout(Duration::from_secs(10));
    let Discovery {
        revocation_endpoint,
    } = json_from(discovery, "discovery").await?;
    let resp = client
        .post(revocation_endpoint)
        .timeout(Duration::from_secs(10))
        .form(&[
            ("token", token.refresh_token.expose()),
            ("token_type_hint", "refresh_token"),
            ("client_id", client_id),
        ])
        .send()
        .await
        .map_err(|e| format!("request failed: {}", worded(&e).message))?;
    let status = resp.status();
    if status.is_success() {
        Ok(Revocation::AtIssuer)
    } else {
        Err(format!("issuer answered {status}"))
    }
}

/// A refused refresh, with every token the reply may echo redacted.  Expiry is
/// read from the status and code before they become text.
pub(super) fn refresh_failure(
    status: reqwest::StatusCode,
    body: reqwest::Result<String>,
    current: &OAuthToken,
) -> RefreshFailure {
    let (failed, detail, code) = match body {
        Ok(body) => {
            let id_token = match &current.grant {
                Grant::Chatgpt { id_token, .. } => Some(id_token),
                Grant::Codex { .. } | Grant::Grok => None,
            };
            let held = [&current.access_token, &current.refresh_token];
            let held: Vec<_> = held.into_iter().chain(id_token).collect();
            let body = redacted(&body, &held);
            (
                "refused the credential refresh",
                response::detail(&body),
                refusal_code(&body),
            )
        }
        Err(error) => (READ_REPLY, worded(&error).message, None),
    };
    let expired = status == reqwest::StatusCode::UNAUTHORIZED
        || code.as_deref().is_some_and(|code| {
            matches!(
                code,
                "invalid_grant"
                    | "invalid_refresh_token"
                    | "token_expired"
                    | "refresh_token_expired"
                    | "refresh_token_invalidated"
                    | "refresh_token_reused"
            )
        });
    let status = status.as_u16();
    let code = code.filter(|code| *code != detail);
    let code = code.map_or_else(String::new, |code| format!(" (code {code:?})"));
    let failure = refresh_call(current, failed, &format!("HTTP {status}: {detail}{code}"));
    if expired {
        RefreshFailure::Expired(failure)
    } else {
        RefreshFailure::Service(failure)
    }
}

/// The error code that a refusal's `body` gives.
fn refusal_code(body: &str) -> Option<String> {
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    ["/error", "/error/code", "/error_code", "/code"]
        .iter()
        .find_map(|at| json.pointer(at)?.as_str())
        .map(response::summary)
}

pub(super) fn http_client() -> Result<reqwest::Client, String> {
    build_http_client().map_err(|error| format!("could not build HTTP client: {error}"))
}

fn build_http_client() -> Result<reqwest::Client, reqwest::Error> {
    site!(Silent::OauthClient, reqwest::Client::builder())
        .use_preconfigured_tls(crate::provider::tls::config())
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(30))
        .build()
}

/// The decoded reply to `request`, which is made for `action`.
async fn json_from<T: DeserializeOwned>(
    request: reqwest::RequestBuilder,
    action: &str,
) -> Result<T, String> {
    let reply = crate::provider::sent_json(request, &[]).await;
    reply.map_err(|why| format!("{action} failed: {why}"))
}

pub(super) fn pkce() -> (String, String) {
    let verifier = random_b64url(64);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

pub(super) fn random_b64url(n_bytes: usize) -> String {
    let mut bytes = vec![0u8; n_bytes];
    getrandom::fill(&mut bytes).expect("OS randomness");
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(super) fn jwt_payload<T: DeserializeOwned>(jwt: &str) -> Result<T, String> {
    let payload = jwt
        .split('.')
        .nth(1)
        .ok_or_else(|| "malformed JWT".to_string())?;
    let bytes = URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|e| format!("could not decode JWT payload: {e}"))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("could not parse JWT payload: {e}"))
}

fn cancelled(cancel: &Arc<AtomicBool>) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("sign-in cancelled".to_string())
    } else {
        Ok(())
    }
}

/// What is left of a device sign-in's `lifetime`, failing with `expired` where
/// nothing is, or where it is cancelled.
fn remaining(
    start: tokio::time::Instant,
    lifetime: Duration,
    expired: &str,
    cancel: &Arc<AtomicBool>,
) -> Result<Duration, String> {
    cancelled(cancel)?;
    lifetime
        .checked_sub(start.elapsed())
        .filter(|left| !left.is_zero())
        .ok_or_else(|| expired.to_string())
}

/// Cooperative async wait, measured by elapsed time rather than rounded ticks.
pub(super) async fn wait(duration: Duration, cancel: &Arc<AtomicBool>) -> Result<(), String> {
    let start = tokio::time::Instant::now();
    loop {
        cancelled(cancel)?;
        let remaining = duration.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Ok(());
        }
        tokio::time::sleep(remaining.min(Duration::from_millis(100))).await;
        cancelled(cancel)?;
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::store::{RawStore, RawStoredToken, TOKEN_FILE};
    use super::*;
    use crate::provider::fixture::{DEAF, Peer, client, token};
    use ral_core::fact::{DecodeCause, DecodeFailure, JsonInputFailure, Projection};
    use ral_core::own::TestDir;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    fn store() -> TestDir {
        OwnDir::for_test("oauth").unwrap()
    }

    fn load_all_at(state: &OwnDir) -> Vec<OAuthToken> {
        read_at(state).unwrap().1
    }

    #[test]
    fn a_structural_failure_names_its_field_and_never_a_secret() {
        fn refused<T: DeserializeOwned>(input: &str) -> DecodeFailure {
            match typed_json::from_slice::<T>(input.as_bytes()) {
                Err(JsonInputFailure::Decode(failure)) => failure,
                _ => panic!("{input} is a structural failure"),
            }
        }
        let one = refused::<RefreshResponse>("{}");
        assert_eq!(*one.cause, DecodeCause::MissingField("access_token".into()));
        let twice = refused::<RefreshResponse>(r#"{"access_token":"a","access_token":"b"}"#);
        let duplicate = DecodeCause::DuplicateField("access_token".into());
        assert_eq!(*twice.cause, duplicate);

        let shape = refused::<RefreshResponse>(r#"{"access_token":{"secret":"hidden"}}"#);
        assert_eq!(shape.path, [Projection::Field("access_token".into())]);
        assert!(!shape.to_string().contains("hidden"));
        let nested = refused::<RawStore>(
            r#"{"accounts":{"a":{"service":"xai-grok","issued":"id","access_token":false}}}"#,
        );
        let path = ["accounts", "a", "access_token"];
        assert_eq!(nested.path, path.map(|key| Projection::Field(key.into())));
        assert!(matches!(*nested.cause, DecodeCause::JsonShape { .. }));
    }

    #[test]
    fn unsupported_or_cancelled_flows_fail_before_runtime_or_state_access() {
        let cancel = Arc::new(AtomicBool::new(false));
        let refused = |login, method| {
            let sign_in = SignIn::New(login, method);
            login_flow(&sign_in, |_| panic!("no phase"), &cancel).unwrap_err()
        };
        // Inside a runtime, a flow that reached `block_on` would panic.
        EXECUTOR.block_on(async {
            assert_eq!(
                refused(Login::Chatgpt, Method::Device),
                "ChatGPT signs in through a browser, not a device code"
            );
            assert_eq!(
                refused(Login::Grok, Method::Browser),
                "xAI Grok signs in through a device code, not a browser"
            );
            cancel.store(true, Ordering::Relaxed);
            assert_eq!(refused(Login::Codex, Method::Device), "sign-in cancelled");
        });
    }

    #[test]
    fn accounts_that_share_an_issued_id_never_overwrite_one_another() {
        let state = store();
        assert_eq!(host_id_at(&state), host_id_at(&state));
        let host = host_id_at(&state).unwrap();
        assert!(host.starts_with("urn:uuid:"));
        let mut expected = Vec::new();
        for login in Login::ALL {
            for issued in ["same-1", "same-2"] {
                let token = token(login, issued, Some("same@work"));
                assert!(!commit_at(&state, None, &token).unwrap().1);
                expected.push(token);
            }
        }
        expected[2].grant = Grant::Codex {
            account_id: "backend".into(),
            workspace: Some("Acme".into()),
            plan: Some("pro".into()),
        };
        assert!(commit_at(&state, None, &expected[2]).unwrap().1);
        expected.sort_by_key(|token| account_id(token).to_string());
        assert_eq!(read_at(&state).unwrap(), (Some(host), expected.clone()));
        for token in &expected {
            let removed = remove_at(&state, account_id(token).as_str()).unwrap();
            assert_eq!(removed.as_ref(), Some(token));
        }
        assert_eq!(
            read_at(&state).unwrap(),
            (None, Vec::new()),
            "the host goes last"
        );
        assert!(state.path().join(TOKEN_FILE).exists());
    }

    #[test]
    fn a_name_two_accounts_share_is_ambiguous_and_a_full_id_wins() {
        let state = store();
        let grok = token(Login::Grok, "other", Some("openai-chatgpt:same"));
        commit_for_test(&state, &grok);
        for login in Login::ALL {
            commit_for_test(&state, &token(login, "same", Some("same@work")));
        }
        let error = remove_at(&state, "same@work").unwrap_err();
        assert!(error.contains("ambiguous"), "{error}");
        assert!(
            Login::ALL
                .iter()
                .all(|login| error.contains(login.service().name.as_str()))
        );
        // The issuer's bare id is no name.
        assert_eq!(remove_at(&state, "same"), Ok(None));
        // Nor does a service win over a handle that is spelled like it.
        commit_for_test(&state, &token(Login::Codex, "xai-grok", None));
        let error = remove_at(&state, "xai-grok").unwrap_err();
        assert!(error.contains("ambiguous"), "{error}");
        assert_eq!(load_all_at(&state).len(), 5);
        let removed = remove_at(&state, "openai-chatgpt:same").unwrap().unwrap();
        assert_eq!(removed.login(), Login::Chatgpt);
        assert!(load_all_at(&state).contains(&grok));
    }

    #[test]
    fn a_renewal_names_an_account_of_its_service_and_an_id_names_only_itself() {
        let tokens = [
            token(Login::Chatgpt, "same", Some("same@work")),
            token(Login::Chatgpt, "other", Some("openai-chatgpt:same")),
            token(Login::Grok, "same", Some("same@work")),
            token(Login::Codex, "one", Some("same@work")),
            token(Login::Codex, "two", Some("same@work")),
        ];
        for (login, name, found) in [
            (Login::Chatgpt, "same@work", Ok(0)),
            (Login::Chatgpt, "openai-chatgpt:same", Ok(0)),
            (Login::Grok, "same@work", Ok(2)),
            (Login::Grok, "xai-grok · same@work", Ok(2)),
            (Login::Grok, "xai-grok", Ok(2)),
            (Login::Grok, "same", Err("no xai-grok account")),
            (
                Login::Grok,
                "openai-chatgpt:same",
                Err("no xai-grok account"),
            ),
            (Login::Codex, "same@work", Err("ambiguous")),
        ] {
            match (renewal_target(&tokens, login, name), found) {
                (Ok(token), Ok(index)) => assert_eq!(token, tokens[index]),
                (Err(error), Err(why)) => assert!(error.contains(why), "{error}"),
                (target, _) => panic!("{name}: {target:?}"),
            }
        }
        let by_id = |tokens, id| renewal_by_id(tokens, Login::Chatgpt, id);
        assert_eq!(by_id(&tokens, "openai-chatgpt:same"), Ok(tokens[0].clone()));
        assert!(by_id(&tokens[1..], "openai-chatgpt:same").is_err());
    }

    #[tokio::test]
    async fn each_grant_asks_for_its_renewal_as_its_issuer_reads_it() {
        for login in Login::ALL {
            let reply = json!({"access_token": "new", "refresh_token": "rotated"});
            let mut peer = Peer::replying([(200, reply)]).await;
            let current = token(login, "account", Some("a@work"));
            let fresh = renew(&client(), &peer.url, &current).await.unwrap();
            assert_eq!(fresh.access_token.expose(), "new");
            assert_eq!(fresh.refresh_token.expose(), "rotated");
            assert_eq!((fresh.email, fresh.grant), (current.email, current.grant));

            let request = peer.request().await;
            let sent = match login {
                Login::Codex => serde_json::from_str(&request.body).unwrap(),
                Login::Chatgpt | Login::Grok => request.form(),
            };
            let (client_id, resource) = match login {
                Login::Chatgpt => ("client", Some(("resource", "https://api.openai.com/v1"))),
                Login::Codex => (codex::CLIENT_ID, None),
                Login::Grok => (grok::CLIENT_ID, None),
            };
            let expected = [
                ("grant_type", "refresh_token"),
                ("client_id", client_id),
                ("refresh_token", "rt"),
            ];
            let expected = expected.into_iter().chain(resource);
            let expected = expected.map(|(key, value)| (key.to_owned(), value.to_owned()));
            assert_eq!(sent, expected.collect::<BTreeMap<_, _>>());
        }
    }

    #[test]
    fn a_renewal_may_rename_its_account_but_not_change_it() {
        let state = store();
        let previous = token(Login::Codex, "subject:workspace", Some("previous@work"));
        commit_for_test(&state, &previous);
        let renamed = |login, issued| token(login, issued, Some("renamed@work"));
        for (login, issued) in [
            (Login::Codex, "other:workspace"),
            (Login::Codex, "subject:other"),
            (Login::Grok, "subject:workspace"),
        ] {
            let error = commit_at(&state, Some(&previous), &renamed(login, issued)).unwrap_err();
            assert!(error.contains("previous@work") && error.contains("renamed@work"));
            assert_eq!(load_all_at(&state), std::slice::from_ref(&previous));
        }
        // Another refresh or sign-in may have replaced the stored token meanwhile.
        let meanwhile = OAuthToken {
            refresh_token: "meanwhile".into(),
            ..previous.clone()
        };
        commit_for_test(&state, &meanwhile);
        let new = renamed(Login::Codex, "subject:workspace");
        assert!(commit_at(&state, Some(&previous), &new).unwrap().1);
        assert_eq!(load_all_at(&state), [new]);
    }

    #[test]
    fn a_renewal_does_not_restore_an_account_signed_out_meanwhile() {
        let state = store();
        let previous = token(Login::Codex, "subject", None);
        commit_for_test(&state, &previous);
        remove_at(&state, account_id(&previous).as_str()).unwrap();
        let file = state.path().join(TOKEN_FILE);
        let before = std::fs::read(&file).unwrap();
        let error = commit_at(&state, Some(&previous), &previous).unwrap_err();
        assert!(error.contains("no longer signed in"), "{error}");
        assert_eq!(std::fs::read(file).unwrap(), before);
    }

    #[test]
    fn a_refused_renewal_tells_accounts_of_one_handle_apart() {
        let [previous, new] = ["subject:one", "subject:two"]
            .map(|issued| token(Login::Codex, issued, Some("same@work")));
        let error = commit_at(&store(), Some(&previous), &new).unwrap_err();
        for account in [previous, new] {
            assert!(error.contains(account_id(&account).as_str()), "{error}");
        }
    }

    fn stored(token: &OAuthToken) -> Value {
        serde_json::to_value(RawStoredToken::from(token)).unwrap()
    }

    #[test]
    fn an_invalid_entry_is_dropped_alone_and_only_by_a_write() {
        let state = store();
        let valid = token(Login::Grok, "valid", None);
        let mut entries = serde_json::Map::new();
        entries.insert(account_id(&valid).to_string(), stored(&valid));
        for (login, field, bad) in [
            (Login::Grok, "service", json!("unknown")),
            (Login::Grok, "issued", json!("")),
            (Login::Grok, "access_token", json!("")),
            (Login::Grok, "refresh_token", json!("")),
            (Login::Chatgpt, "id_token", json!("")),
            (Login::Chatgpt, "client_id", Value::Null),
            (Login::Codex, "account_id", json!("")),
        ] {
            let token = token(login, field, None);
            let mut entry = stored(&token);
            entry[field] = bad;
            entries.insert(account_id(&token).to_string(), entry);
        }
        entries.insert("xai-grok:wrong-key".into(), stored(&valid));
        let file = state.path().join(TOKEN_FILE);
        let written = json!({"host": "kept", "accounts": entries}).to_string();
        std::fs::write(&file, &written).unwrap();
        assert_eq!(load_all_at(&state), std::slice::from_ref(&valid));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), written);

        assert!(commit_at(&state, None, &valid).unwrap().1);
        let bytes = std::fs::read(file).unwrap();
        let persisted: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(persisted["accounts"].as_object().unwrap().len(), 1);
        assert_eq!(persisted["host"], "kept");
    }

    #[test]
    fn a_stored_entry_carries_only_its_own_grants_fields() {
        let own = ["id_token", "client_id", "account_id", "workspace", "plan"];
        for (login, expected) in [
            (Login::Chatgpt, &["id_token", "client_id"][..]),
            (Login::Codex, &["account_id"]),
            (Login::Grok, &[]),
        ] {
            let json = stored(&token(login, "same", None));
            let carried: Vec<_> = own
                .into_iter()
                .filter(|key| json.get(key).is_some())
                .collect();
            assert_eq!(carried, expected);
        }
    }

    #[test]
    fn structurally_unreadable_stores_are_never_replaced() {
        let torn = json!({"host": null, "accounts": {"xai-grok:bad": {
            "service": "xai-grok", "issued": "bad", "refresh_token": "rt", "expires_at": 0
        }}});
        for text in ["{ not json", &torn.to_string()] {
            let state = store();
            let file = state.path().join(TOKEN_FILE);
            std::fs::write(&file, text).unwrap();
            assert!(commit_at(&state, None, &token(Login::Grok, "new", None)).is_err());
            assert!(remove_at(&state, "bad").is_err());
            assert!(host_id_at(&state).is_err());
            for all in [false, true] {
                let revoke = |_: &[_]| panic!("revoked an account still stored");
                assert!(logout_at(&state, Some("bad".into()), all, revoke).is_err());
            }
            assert!(read_at(&state).is_err());
            assert_eq!(std::fs::read_to_string(file).unwrap(), text);
        }
    }

    #[test]
    fn logout_revokes_what_it_has_already_removed_and_nothing_unresolved() {
        for all in [false, true] {
            let state = store();
            let original = token(Login::Codex, "subject", None);
            commit_for_test(&state, &original);
            let called = std::cell::Cell::new(false);
            let revoke = |removed: &[_]| {
                called.set(true);
                assert_eq!(removed, std::slice::from_ref(&original));
                assert_eq!(read_at(&state).unwrap(), (None, Vec::new()));
                assert!(state.path().join(TOKEN_FILE).exists());
            };
            logout_at(&state, None, all, revoke).unwrap();
            assert!(called.get());
        }
        let state = store();
        for login in Login::ALL {
            commit_for_test(&state, &token(login, "shared", None));
        }
        for target in [None, Some("missing"), Some("shared")] {
            let revoke = |_: &[_]| panic!("revoked an unresolved target");
            assert!(logout_at(&state, target.map(str::to_owned), false, revoke).is_err());
        }
        assert_eq!(load_all_at(&state).len(), 3);
    }

    #[test]
    fn codex_revocation_is_local_only() {
        let revoked = revoke_blocking(&token(Login::Codex, "same", None));
        assert_eq!(revoked, Ok(Revocation::LocalOnly));
    }

    #[tokio::test]
    async fn revocation_posts_the_refresh_token_to_the_discovered_endpoint() {
        for (status, expected) in [
            (200, Ok(Revocation::AtIssuer)),
            (
                503,
                Err("issuer answered 503 Service Unavailable".to_owned()),
            ),
        ] {
            let mut peer = Peer::start().await;
            let endpoint = format!("{}/revoke", peer.url);
            peer.reply(200, &json!({"revocation_endpoint": endpoint}).to_string());
            peer.reply(status, "{}");
            let token = token(Login::Grok, "subject", None);
            let revoked = revoke_at(&format!("{}/discovery", peer.url), &token, "client").await;
            assert_eq!(revoked, expected);
            let discovery = peer.request().await;
            assert!(discovery.head.starts_with("get /discovery "));
            let revocation = peer.request().await;
            assert!(revocation.head.starts_with("post /revoke "));
            let form = [
                ("token", "rt"),
                ("token_type_hint", "refresh_token"),
                ("client_id", "client"),
            ];
            let form = form.map(|(key, value)| (key.to_owned(), value.to_owned()));
            assert_eq!(revocation.form(), BTreeMap::from(form));
        }
    }

    #[tokio::test]
    async fn a_request_that_reaches_nobody_says_why() {
        let request = client().get(format!("http://{DEAF}"));
        let why = json_from::<Value>(request, "discovery").await.unwrap_err();
        let refusal = tokio::net::TcpStream::connect(DEAF).await.unwrap_err();
        assert!(why.starts_with("discovery failed: ") && why.contains(&refusal.to_string()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_wait_runs_its_whole_length_unless_cancelled() {
        let cancel = Arc::new(AtomicBool::new(false));
        let start = tokio::time::Instant::now();
        wait(Duration::from_millis(250), &cancel).await.unwrap();
        assert_eq!(start.elapsed(), Duration::from_millis(250));
        let (waited, ()) = tokio::join!(wait(Duration::from_mins(15), &cancel), async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            cancel.store(true, Ordering::Relaxed);
        });
        assert_eq!(waited.unwrap_err(), "sign-in cancelled");
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(wait(Duration::ZERO, &cancel).await.is_err());
    }
}
