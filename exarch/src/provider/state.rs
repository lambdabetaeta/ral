//! The active model selection, persisted as JSON in the project's state
//! directory ([`crate::app::App::project`]) beside that project's
//! session logs.
//!
//! That directory is keyed by where exarch was launched, and sits outside
//! cwd, so the sandboxed agent has no path to it and needs no deny-list
//! entry.

use crate::failure::DecodeRefusal;
use crate::provider::identity::{self, Account};
use crate::provider::models::{
    ListFailure, Listed, resolve_account, resolve_model_provider, resolve_pinned_provider,
};
use crate::provider::{Choice, Provider, Via};
use ral_core::data::json::{
    JsonDecode, JsonEncode, JsonFormat, JsonRef, decode_structural, serialize_structural,
};
use ral_core::fact::{DecodeCause, DecodeFailure, JsonEncodeFailure};
use ral_core::own::OwnDir;
use ral_core::path::Visibility;
use serde::{Deserialize, Serialize};

const STATE_FILE: &str = "state.json";

/// The persisted choice — account, model and via; tuning is never replayed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct State {
    /// The selected account's [`identity::AccountId::as_str`] rendering,
    /// which [`State::account`] matches against the live accounts. For a
    /// `ChatGPT` login that is the account id, not the login email two
    /// accounts can share.
    pub provider: String,
    /// The account's name at save time — a snapshot, defaulted empty for a
    /// file written before this field existed. The one thing a stale
    /// selection can still say about itself once its account is gone.
    pub provider_name: String,
    pub model: String,
    /// The upstreams the model was served via, rechecked against its
    /// endpoints when restored.
    pub via: Option<Via>,
}

/// `state.json` as it is spelled. Unknown keys are ignored, so a file written
/// by another version of exarch still loads.
#[derive(Serialize, Deserialize)]
struct RawState {
    provider: String,
    #[serde(default)]
    provider_name: String,
    model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    via: Option<Vec<String>>,
}

impl JsonDecode for State {
    fn decode_json(value: JsonRef<'_, '_>) -> Result<Self, DecodeFailure> {
        let raw: RawState = decode_structural(value)?;
        let via = (raw.via.map(Via::new).transpose()).map_err(|cause| {
            DecodeFailure::new(DecodeCause::host(&DecodeRefusal::Via(cause))).field("via")
        })?;
        Ok(Self {
            provider: raw.provider,
            provider_name: raw.provider_name,
            model: raw.model,
            via,
        })
    }
}

impl JsonEncode for State {
    fn encode_json(&self, format: JsonFormat) -> Result<Vec<u8>, JsonEncodeFailure> {
        let raw = RawState {
            provider: self.provider.clone(),
            provider_name: self.provider_name.clone(),
            model: self.model.clone(),
            via: self.via.as_ref().map(|via| via.tags().to_vec()),
        };
        Ok(serialize_structural(&raw, format))
    }
}

impl State {
    /// Build state from a live choice. `available` is the set its account
    /// was chosen from — needed only to compute [`Self::provider_name`]'s
    /// snapshot, per [`identity::label`]'s own rule that a label is always
    /// computed against the set in hand, never cached on the account itself.
    pub fn new(choice: &Choice, available: &[Account]) -> Self {
        Self {
            provider: choice.account.id.as_str().to_string(),
            provider_name: identity::label(&choice.account, available),
            model: choice.model.clone(),
            via: choice.via.clone(),
        }
    }

    /// The persisted form of `provider`, the selection in force.
    pub fn of(provider: &Provider, available: &[Account]) -> Self {
        Self::new(&provider.choice(), available)
    }

    /// The stored account-id rendering matched against the live `available`
    /// accounts. `None` — an unset key, a dropped `config.ral` entry, a
    /// signed-out account — leaves the caller to ask for a choice and say why;
    /// [`Self::provider_name`] is what that message names.
    pub fn account(&self, available: &[Account]) -> Option<Account> {
        resolve_account(&self.provider, available)
    }
}

/// What a launch opens on, before the bureau weighs it.
pub(crate) enum Opening {
    /// The choice the flags named; its refusal ends the launch.
    Named(Choice),
    /// The choice remembered for this project; its refusal opens the picker
    /// over these accounts instead.
    Restored(Choice, Vec<Account>),
    /// No choice to try: the picker over these accounts, saying why when that
    /// is news.
    Choose(Vec<Account>, Option<String>),
}

/// What the flags and `saved`, the choice remembered for this project, ask a
/// launch to open on.
///
/// `--model` names a choice outright, on `--provider`'s account or else the
/// one whose listing names the model, via `--via`'s upstreams when given.
/// `--provider` alone restores the model saved for that account, else asks
/// for one. With neither, the saved choice is restored, else the user is
/// asked. A restore carries the saved via.
pub(crate) fn opening(
    provider_flag: Option<&str>,
    model_flag: Option<&str>,
    via_flag: Option<&Via>,
    saved: Option<&State>,
    available: &[Account],
    listing: impl FnMut(&Account) -> Result<Vec<Listed>, ListFailure>,
) -> Result<Opening, String> {
    if let Some(model) = model_flag {
        let remedy = "pass --provider to say which";
        return named(provider_flag, model, via_flag, available, listing, remedy)
            .map(Opening::Named);
    }
    let restore = |account: Account, s: &State| Choice {
        account,
        model: s.model.clone(),
        via: s.via.clone(),
    };
    let pinned = provider_flag
        .map(|name| resolve_pinned_provider(name, available))
        .transpose()?;
    Ok(match pinned {
        Some(account) => match saved.filter(|s| s.provider == account.id.as_str()) {
            Some(s) => Opening::Restored(restore(account.clone(), s), vec![account]),
            None => Opening::Choose(vec![account], None),
        },
        None => match saved {
            None => Opening::Choose(available.to_vec(), None),
            Some(s) => match s.account(available) {
                Some(account) => Opening::Restored(restore(account, s), available.to_vec()),
                None => Opening::Choose(
                    available.to_vec(),
                    Some(format!(
                        "could not restore the saved model: '{}' is no longer available",
                        s.provider_name
                    )),
                ),
            },
        },
    })
}

/// The choice `model` names: on `provider`'s account, else on the one
/// account whose listing names it, served via `via`. `remedy` tells the human
/// how to choose when several accounts list it.
pub(crate) fn named(
    provider: Option<&str>,
    model: &str,
    via: Option<&Via>,
    available: &[Account],
    listing: impl FnMut(&Account) -> Result<Vec<Listed>, ListFailure>,
    remedy: &str,
) -> Result<Choice, String> {
    let account = match provider {
        Some(name) => resolve_pinned_provider(name, available)?,
        None => resolve_model_provider(model, available, listing, remedy)?,
    };
    Ok(Choice {
        account,
        model: model.to_string(),
        via: via.cloned(),
    })
}

/// The selection saved in `project`; `None` when the file is absent or
/// unreadable or malformed.
pub fn load(project: &OwnDir) -> Option<State> {
    // A remembered choice: a corrupt file reads as no selection rather than
    // bricking startup.
    project.load(STATE_FILE).ok().flatten()
}

/// Replace `project/state.json` with `state`. Failure is returned, not fatal:
/// the switch already took effect in memory, so `tui::model_picker` merely
/// notes it.
///
/// # Errors
/// Returns `Err` if serialising or writing fails.
pub fn save(project: &OwnDir, state: &State) -> Result<(), String> {
    Ok(project.store(STATE_FILE, state, Visibility::Public)?)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::provider::Login;

    fn choice(account: &Account, model: &str) -> Choice {
        Choice {
            account: account.clone(),
            model: model.into(),
            via: None,
        }
    }

    fn saved(account: &Account, model: &str) -> State {
        State::new(&choice(account, model), std::slice::from_ref(account))
    }

    #[test]
    fn a_state_round_trips_and_writes_a_via_only_where_it_has_one() {
        let dir = OwnDir::for_test("state").unwrap();
        let openrouter = Account::built_in("openrouter");
        let bare = saved(&openrouter, "model-a");
        let routed = State {
            via: Some(Via::parse("deepinfra/fp8,novita").unwrap()),
            ..bare.clone()
        };
        for (state, mentions) in [(bare, false), (routed, true)] {
            save(&dir, &state).unwrap();
            assert_eq!(load(&dir), Some(state));
            let written = std::fs::read_to_string(dir.path().join(STATE_FILE)).unwrap();
            assert_eq!(written.contains("via"), mentions, "{written}");
        }
    }

    #[test]
    fn an_unreadable_state_is_none_and_an_older_one_still_resolves() {
        let dir = OwnDir::for_test("state").unwrap();
        let read = |text: &str| {
            std::fs::write(dir.path().join(STATE_FILE), text).unwrap();
            load(&dir)
        };
        assert_eq!(read("{ not json"), None);
        // A via the flag would refuse is refused in the file too.
        assert!(Via::parse("a,a").is_err());
        assert_eq!(
            read(r#"{"provider":"p","model":"m","via":["a","a"]}"#),
            None
        );
        // It predates `provider_name`, and carried an effort.
        let older = read(r#"{"provider":"anthropic","model":"model-a","effort":"high"}"#);
        let anthropic = Account::built_in("anthropic");
        let found = older.unwrap().account(std::slice::from_ref(&anthropic));
        assert_eq!(found, Some(anthropic));
    }

    #[test]
    fn an_opening_follows_the_flags_then_the_saved_state() {
        let [anthropic, deepseek] = ["anthropic", "deepseek"].map(Account::built_in);
        let login = Account::login(Login::Chatgpt, "subject", "same@work");
        let available = [anthropic.clone(), deepseek.clone(), login];
        let via = Via::parse("deepinfra/fp8").unwrap();
        let state = State {
            via: Some(via.clone()),
            ..saved(&anthropic, "model-a")
        };
        let open = |provider, model, via: Option<&Via>, state: &State| {
            let lists = |account: &Account| {
                let listed = Listed::bare(if *account == deepseek { "d" } else { "a" });
                Ok(vec![listed])
            };
            opening(provider, model, via, Some(state), &available, lists).ok()
        };

        let restored = Choice {
            via: Some(via.clone()),
            ..choice(&anthropic, "model-a")
        };
        for (provider, offered) in [(None, &available[..]), (Some("anthropic"), &available[..1])] {
            let Some(Opening::Restored(choice, among)) = open(provider, None, None, &state) else {
                panic!("the saved choice is restored")
            };
            assert_eq!((&choice, &among[..]), (&restored, offered));
        }

        let Some(Opening::Named(named)) = open(None, Some("d"), Some(&via), &state) else {
            panic!("a model names the choice")
        };
        let expected = Choice {
            via: Some(via),
            ..choice(&deepseek, "d")
        };
        assert_eq!(named, expected);

        let Some(Opening::Choose(among, None)) = open(Some("deepseek"), None, None, &state) else {
            panic!("nothing is saved for this account")
        };
        assert_eq!(among, available[1..2]);

        // The second names a sign-in by its service's former name.
        for gone in ["gone", "chatgpt:subject"] {
            let state = State {
                provider: gone.into(),
                provider_name: gone.into(),
                ..state.clone()
            };
            let Some(Opening::Choose(among, Some(why))) = open(None, None, None, &state) else {
                panic!("the saved account is no more")
            };
            assert_eq!(among, available);
            assert!(why.contains(gone), "{why}");
        }
    }
}
