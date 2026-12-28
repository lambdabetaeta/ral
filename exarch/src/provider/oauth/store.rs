//! The accounts signed in, as they are kept on disk.

use super::{Grant, OAuthToken, account_id};
use crate::provider::identity::Login;
use ral_core::own::{OwnDir, OwnError};
use ral_core::path::Visibility;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(in crate::provider) const TOKEN_FILE: &str = "oauth.json";
pub(in crate::provider) const LOCK_FILE: &str = "oauth.lock";

#[derive(Serialize, Deserialize, Default)]
pub(super) struct RawStore {
    host: Option<String>,
    accounts: BTreeMap<String, RawStoredToken>,
}

/// Flat disk schema: semantic validation is deliberately separate from typed
/// deserialization. A bad required field makes the entire store unreadable.
#[derive(Serialize, Deserialize)]
pub(super) struct RawStoredToken {
    service: String,
    issued: String,
    email: Option<String>,
    access_token: String,
    refresh_token: String,
    expires_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plan: Option<String>,
}

impl From<&OAuthToken> for RawStoredToken {
    fn from(token: &OAuthToken) -> Self {
        let mut stored = Self {
            service: token.login().service().name.as_str().to_string(),
            issued: token.issued.clone(),
            email: token.email.clone(),
            access_token: token.access_token.expose().to_owned(),
            refresh_token: token.refresh_token.expose().to_owned(),
            expires_at: token.expires_at,
            id_token: None,
            client_id: None,
            account_id: None,
            workspace: None,
            plan: None,
        };
        match &token.grant {
            Grant::Chatgpt {
                id_token,
                client_id,
            } => {
                stored.id_token = Some(id_token.expose().to_owned());
                stored.client_id = Some(client_id.clone());
            }
            Grant::Codex {
                account_id,
                workspace,
                plan,
            } => {
                stored.account_id = Some(account_id.clone());
                stored.workspace.clone_from(workspace);
                stored.plan.clone_from(plan);
            }
            Grant::Grok => {}
        }
        stored
    }
}

impl TryFrom<RawStoredToken> for OAuthToken {
    type Error = String;

    fn try_from(stored: RawStoredToken) -> Result<Self, Self::Error> {
        let login =
            Login::named(&stored.service).map_err(|_| "unknown login service".to_string())?;
        for (name, value) in [
            ("issued", &stored.issued),
            ("access_token", &stored.access_token),
            ("refresh_token", &stored.refresh_token),
        ] {
            if value.is_empty() {
                return Err(format!("empty {name}"));
            }
        }
        let required = |value: Option<String>, name: &str| {
            value
                .filter(|value| !value.is_empty())
                .ok_or_else(|| format!("missing or empty {name}"))
        };
        let grant = match login {
            Login::Chatgpt => Grant::Chatgpt {
                id_token: required(stored.id_token, "ChatGPT ID token")?.into(),
                client_id: required(stored.client_id, "ChatGPT issued client id")?,
            },
            Login::Codex => Grant::Codex {
                account_id: required(stored.account_id, "Codex backend account id")?,
                workspace: stored.workspace,
                plan: stored.plan,
            },
            Login::Grok => Grant::Grok,
        };
        Ok(Self {
            access_token: stored.access_token.into(),
            refresh_token: stored.refresh_token.into(),
            issued: stored.issued,
            email: stored.email,
            expires_at: stored.expires_at,
            grant,
        })
    }
}

pub(super) fn read_at(state: &OwnDir) -> Result<(Option<String>, Vec<OAuthToken>), OwnError> {
    let Some(store) = state.load::<RawStore>(TOKEN_FILE)? else {
        return Ok((None, Vec::new()));
    };
    let tokens = store
        .accounts
        .into_iter()
        .filter_map(|(key, entry)| {
            let converted = OAuthToken::try_from(entry).and_then(|token| {
                if account_id(&token).as_str() == key {
                    Ok(token)
                } else {
                    Err("account key disagrees with the service and issued identity".to_string())
                }
            });
            match converted {
                Ok(token) => Some(token),
                Err(reason) => {
                    ral_core::errln!(
                        "warning: {} entry '{key}': {reason}; dropping it",
                        ral_core::path::shown(state.path().join(TOKEN_FILE))
                    );
                    None
                }
            }
        })
        .collect();
    Ok((store.host, tokens))
}

pub(super) fn load_all_at(state: &OwnDir) -> Vec<OAuthToken> {
    read_at(state).map_or_else(|_| Vec::new(), |(_, tokens)| tokens)
}

pub(super) fn write_all_at(
    state: &OwnDir,
    host: Option<&str>,
    all: &[OAuthToken],
) -> Result<(), OwnError> {
    let store = RawStore {
        host: host.map(str::to_string),
        accounts: all
            .iter()
            .map(|token| (account_id(token).to_string(), RawStoredToken::from(token)))
            .collect(),
    };
    state.store(TOKEN_FILE, &store, Visibility::Secret)
}

pub(super) fn state() -> Result<OwnDir, OwnError> {
    crate::provider::credentials_dir(crate::app::EXARCH)
}
