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
    use ral_core::own::TestDir;

    fn tmp_dir() -> TestDir {
        OwnDir::for_test("state").expect("a test project directory")
    }

    fn choice(account: &Account, model: &str) -> Choice {
        Choice {
            account: account.clone(),
            model: model.into(),
            via: None,
        }
    }

    #[test]
    fn save_load_round_trip() {
        let dir = tmp_dir();
        let deepseek = Account::built_in("deepseek");
        let available = [Account::built_in("anthropic"), deepseek.clone()];
        let state = State::new(&choice(&deepseek, "deepseek-reasoner"), &available);
        save(&dir, &state).unwrap();
        let loaded = load(&dir).expect("state should load");
        assert_eq!(loaded, state);
        assert_eq!(loaded.account(&available), Some(deepseek));
    }

    #[test]
    fn a_via_round_trips() {
        let dir = tmp_dir();
        let openrouter = Account::built_in("openrouter");
        let available = [openrouter.clone()];
        let via = Via::parse("deepinfra/fp8,novita").unwrap();
        let state = State::new(
            &Choice {
                via: Some(via),
                ..choice(&openrouter, "vendor/model-a")
            },
            &available,
        );
        save(&dir, &state).unwrap();
        assert_eq!(load(&dir), Some(state));
    }

    #[test]
    fn a_state_without_a_via_writes_no_via_key() {
        use ral_core::data::json::{self, Structural};
        let dir = tmp_dir();
        let anthropic = Account::built_in("anthropic");
        save(&dir, &saved(&anthropic, "model-a")).unwrap();
        let bytes = std::fs::read(dir.path().join(STATE_FILE)).unwrap();
        let Structural(keys) =
            json::from_slice::<Structural<std::collections::BTreeMap<String, String>>>(&bytes)
                .unwrap();
        assert!(!keys.contains_key("via"), "{keys:?}");
    }

    /// A via the flag would refuse is refused in the file too, at its field.
    #[test]
    fn a_saved_via_is_checked_as_the_flag_is() {
        use crate::failure::{ViaFailure, ViaFailureDuplicateTag};
        use ral_core::fact::{DataStep, OwnJsonCause};
        use ral_core::own::OwnError;
        let dir = tmp_dir();
        std::fs::write(
            dir.path().join(STATE_FILE),
            br#"{"provider":"p","model":"m","via":["a","a"]}"#,
        )
        .unwrap();
        let Err(OwnError::Json {
            cause: OwnJsonCause::Decode(failure),
            ..
        }) = dir.load::<State>(STATE_FILE)
        else {
            panic!("a repeated tag is a decode failure");
        };
        let repeated = ViaFailure::DuplicateTag(ViaFailureDuplicateTag { tag: "a".into() });
        assert_eq!(Via::parse("a,a"), Err(repeated.describe()));
        assert_eq!(
            *failure.cause,
            DecodeCause::host(&DecodeRefusal::Via(repeated))
        );
        assert_eq!(failure.path, [DataStep::Field("via".into())]);
        assert!(load(&dir).is_none());
    }

    #[test]
    fn malformed_file_is_none() {
        let dir = tmp_dir();
        std::fs::write(dir.path().join(STATE_FILE), b"{ not json").unwrap();
        assert!(load(&dir).is_none());
    }

    /// A `state.json` written before this change carries no `provider_name`
    /// and its `provider` is already a key-bearing service's own name — the
    /// one case the pre-change file and the new rendering coincide, so
    /// resolution must still succeed unchanged.
    #[test]
    fn a_pre_change_state_file_still_resolves() {
        let dir = tmp_dir();
        std::fs::write(
            dir.path().join(STATE_FILE),
            br#"{"provider":"anthropic","model":"model-a","effort":"high"}"#,
        )
        .unwrap();
        let loaded = load(&dir).expect("a pre-change file must still load");
        assert_eq!(loaded.provider_name, "", "defaulted, not fabricated");
        let available = [Account::built_in("anthropic")];
        assert_eq!(
            loaded.account(&available),
            Some(Account::built_in("anthropic"))
        );
    }

    fn saved(account: &Account, model: &str) -> State {
        State::new(&choice(account, model), std::slice::from_ref(account))
    }

    fn lists(models: &[&str]) -> impl FnMut(&Account) -> Result<Vec<Listed>, ListFailure> {
        let listed: Vec<Listed> = models.iter().map(|m| Listed::bare(*m)).collect();
        move |_| Ok(listed.clone())
    }

    #[test]
    fn provider_alone_restores_that_accounts_saved_model() {
        let anthropic = Account::built_in("anthropic");
        let state = saved(&anthropic, "model-a");
        let available = [anthropic.clone(), Account::built_in("deepseek")];
        match opening(
            Some("anthropic"),
            None,
            None,
            Some(&state),
            &available,
            lists(&[]),
        ) {
            Ok(Opening::Restored(restored, among)) => {
                assert_eq!(restored, choice(&anthropic, "model-a"));
                assert_eq!(among, [anthropic]);
            }
            _ => panic!("the saved model is restored"),
        }
    }

    #[test]
    fn provider_alone_with_nothing_saved_for_it_asks_among_its_models() {
        let anthropic = Account::built_in("anthropic");
        let deepseek = Account::built_in("deepseek");
        let state = saved(&deepseek, "model-a");
        let available = [anthropic.clone(), deepseek];
        match opening(
            Some("anthropic"),
            None,
            None,
            Some(&state),
            &available,
            lists(&[]),
        ) {
            Ok(Opening::Choose(among, None)) => assert_eq!(among, [anthropic]),
            _ => panic!("a choice among the named account's models"),
        }
    }

    #[test]
    fn a_vanished_saved_account_asks_and_says_why() {
        let gone = Account::declared("gone");
        let state = saved(&gone, "model-a");
        let available = [Account::built_in("anthropic")];
        match opening(None, None, None, Some(&state), &available, lists(&[])) {
            Ok(Opening::Choose(among, Some(why))) => {
                assert_eq!(among, available);
                assert!(why.contains("'gone'"), "got: {why}");
            }
            _ => panic!("a choice, saying why"),
        }
    }

    #[test]
    fn legacy_chatgpt_selection_does_not_alias_a_renamed_account() {
        let state = State {
            provider: "chatgpt:subject".into(),
            provider_name: "chatgpt · same@example.com".into(),
            model: "model-a".into(),
            via: None,
        };
        let available = [Account::login(
            crate::provider::Login::Chatgpt,
            "subject",
            "same@example.com",
        )];
        assert!(state.account(&available).is_none());
        match opening(
            None,
            None,
            None,
            Some(&state),
            &available,
            lists(&["model-a"]),
        ) {
            Ok(Opening::Choose(among, Some(why))) => {
                assert_eq!(among, available);
                assert!(why.contains("chatgpt"), "{why}");
            }
            _ => panic!("a stale sign-in selection must ask, never silently pick"),
        }
    }

    #[test]
    fn model_with_via_names_a_choice_carrying_it() {
        let openrouter = Account::built_in("openrouter");
        let via = Via::parse("deepinfra/fp8").unwrap();
        match opening(
            None,
            Some("vendor/model-a"),
            Some(&via),
            None,
            std::slice::from_ref(&openrouter),
            lists(&["vendor/model-a"]),
        ) {
            Ok(Opening::Named(named)) => assert_eq!(
                named,
                Choice {
                    via: Some(via),
                    ..choice(&openrouter, "vendor/model-a")
                }
            ),
            _ => panic!("--model names a choice"),
        }
    }

    #[test]
    fn a_restore_carries_the_saved_via() {
        let openrouter = Account::built_in("openrouter");
        let via = Via::parse("deepinfra/fp8").unwrap();
        let state = State {
            via: Some(via.clone()),
            ..saved(&openrouter, "vendor/model-a")
        };
        let available = [openrouter];
        match opening(None, None, None, Some(&state), &available, lists(&[])) {
            Ok(Opening::Restored(restored, _)) => assert_eq!(restored.via, Some(via)),
            _ => panic!("the saved choice is restored"),
        }
    }
}
