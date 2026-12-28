use super::*;
use crate::provider::ReasoningEffort;
use ratatui::crossterm::event::KeyCode;

/// A stub that knows nothing: an empty `supported_parameters` reads as
/// "supports everything", so every tuning row stays live.
fn caps_unknown(_: &str) -> crate::provider::pricing::ModelCaps {
    crate::provider::pricing::ModelCaps::default()
}

fn loaded_picker() -> Picker {
    let anthropic = Account::built_in("anthropic");
    let deepseek = Account::built_in("deepseek");
    let mut p = Picker::new(
        vec![anthropic.clone(), deepseek.clone()],
        &Tuning::default(),
        caps_unknown,
    );
    p.set_models(
        &anthropic.id,
        ModelsState::Loaded(vec!["model-b".into(), "model-a".into()]),
    );
    p.set_models(&deepseek.id, ModelsState::Loaded(vec!["model-c".into()]));
    p
}

/// Context window and quantization elided: these tests read only the tag.
fn endpoint(name: &str, tag: &str) -> ProviderEndpoint {
    ProviderEndpoint {
        provider_name: name.into(),
        tag: tag.into(),
        context_length: None,
        quantization: None,
    }
}

/// `vendor/model` ids — the case the via row exists for.
fn openrouter_picker() -> Picker {
    let openrouter = Account::built_in("openrouter");
    let mut p = Picker::new(vec![openrouter.clone()], &Tuning::default(), caps_unknown);
    p.set_models(
        &openrouter.id,
        ModelsState::Loaded(vec![
            "vendor-a/model-a".into(),
            "vendor-b/model-b".into(),
            "vendor-b/model-c".into(),
            "vendor-c/model-d".into(),
        ]),
    );
    p
}

#[test]
fn accounts_with_like_handles_draw_distinguishable_rows() {
    let login = |id| Account::login(crate::provider::Login::Chatgpt, id, "alex@work");
    let accounts = ["acct-1", "acct-2"].map(login);
    let mut p = Picker::new(accounts.to_vec(), &Tuning::default(), caps_unknown);
    for account in &accounts {
        p.set_models(&account.id, ModelsState::Loaded(vec!["x-1".into()]));
    }
    let rows: Vec<_> = (p.rows.iter())
        .map(|(account, model)| format!("{model} · {}", p.label(account)))
        .collect();
    assert_eq!(rows.len(), 2);
    assert_ne!(rows[0], rows[1]);
}

/// The picker opens on what an account has listed before; a later list replaces
/// that, and a failure does not.
#[test]
fn a_failed_fetch_leaves_the_list_that_was_kept() {
    use crate::provider::models::{ListedModel, ListingNeed, ModelCatalog, ModelSource};
    use crate::provider::{Admission, credential::Credential, unrecorded};
    struct Kept;
    impl ModelSource for Kept {
        fn list(
            &self,
            _: &Account,
            _: &Credential,
            _: &Admission,
        ) -> Result<Vec<ListedModel>, String> {
            Ok(vec![ListedModel::bare("kept")])
        }
        fn endpoints(
            &self,
            _: &Account,
            _: &str,
            _: &Admission,
        ) -> Result<Vec<ProviderEndpoint>, String> {
            unreachable!("only listings are asked for")
        }
    }
    let [kept, unlisted] = ["deepseek", "anthropic"].map(Account::built_in);
    kept.save("sk-test".into());
    ModelCatalog::memo_only(Kept)
        .listing(&kept, ListingNeed::AnyFresh, &unrecorded())
        .unwrap();
    let accounts = vec![kept.clone(), unlisted.clone()];
    let mut p = Picker::new(accounts, &Tuning::default(), caps_unknown);
    assert!(p.is_loading());
    for account in [&kept, &unlisted] {
        p.set_models(&account.id, ModelsState::Failed("network down".into()));
    }
    assert_eq!(p.highlighted_model().as_deref(), Some("kept"));
    assert_eq!(p.notes().count(), 1);
    p.set_models(&kept.id, ModelsState::Loaded(vec!["fetched".into()]));
    assert_eq!(p.highlighted_model().as_deref(), Some("fetched"));
}

#[test]
fn a_replaced_list_keeps_the_query_and_the_highlighted_model() {
    let mut p = loaded_picker();
    for code in [KeyCode::Char('m'), KeyCode::Down] {
        p.key(code);
    }
    let held = p.highlighted_model();
    let first = p.providers[0].id.clone();
    p.set_models(
        &first,
        ModelsState::Loaded(vec!["model-new".into(), "model-b".into(), "model-a".into()]),
    );
    assert_eq!(p.highlighted_model(), held);
    assert_eq!(p.query, "m");
}

/// A query nothing lists leaves nothing to pick: no free-text model rides
/// past the listing.
#[test]
fn enter_on_an_unlisted_query_picks_nothing() {
    let mut p = loaded_picker();
    for c in "model-z".chars() {
        p.key(KeyCode::Char(c));
    }
    assert_eq!(p.rows, []);
    assert!(p.key(KeyCode::Enter).is_none());
}

#[test]
fn enter_selects_highlighted_model() {
    let mut p = loaded_picker();
    // To the second row, anthropic / model-b.
    p.key(KeyCode::Down);
    let pick = p.key(KeyCode::Enter).expect("a listed row is picked");
    assert_eq!(pick.choice.account, Account::built_in("anthropic"));
    assert_eq!(pick.choice.model, "model-b");
}

#[test]
fn selection_carries_the_live_tuning() {
    let mut p = loaded_picker();
    // Effort: auto, zero, low, medium, high; then temperature and top-p: auto, 0, one step.
    for steps in [4, 2, 2] {
        p.key(KeyCode::Tab);
        for _ in 0..steps {
            p.key(KeyCode::Right);
        }
    }
    let tuning = p.key(KeyCode::Enter).unwrap().tuning;
    let expected = Tuning {
        effort: Some(ReasoningEffort::High),
        temperature: Some(0.1),
        top_p: Some(0.05),
    };
    assert_eq!(tuning, expected);
}

/// Moving the highlight off a via's model deactivates it, and coming back
/// restores it — the choice never rides a model it was not made for.
#[test]
fn via_is_inactive_off_its_model_and_returns_on_it() {
    let mut p = openrouter_picker();
    p.key(KeyCode::Down); // vendor-b/model-b
    let model = "vendor-b/model-b";
    p.set_endpoints(
        model,
        EndpointsState::Loaded(vec![endpoint("DeepInfra", "deepinfra")]),
    );
    p.key(KeyCode::Tab); // Via
    p.key(KeyCode::Right); // choose deepinfra
    assert_eq!(p.active_via(), Some("deepinfra"));

    for _ in 0..4 {
        p.key(KeyCode::Tab); // Via → Effort → Temperature → TopP → Search
    }
    assert_eq!(p.focus, Focus::Search);
    p.key(KeyCode::Down); // vendor-b/model-c
    assert_ne!(p.highlighted_model().as_deref(), Some(model));
    assert_eq!(p.active_via(), None, "the via does not ride another model");

    p.key(KeyCode::Up);
    assert_eq!(p.highlighted_model().as_deref(), Some(model));
    assert_eq!(p.active_via(), Some("deepinfra"));
}

/// Highlighting an `OpenRouter` model is the cue to fetch, before the via row
/// is focused; once the driver seeds the in-flight state the fetch is not
/// requested again.
#[test]
fn highlighting_requests_endpoints_once() {
    let mut p = openrouter_picker(); // first row: vendor-a/model-a
    assert_eq!(p.focus, Focus::Search);
    assert_eq!(
        p.model_needing_endpoints()
            .map(|(_, model)| model)
            .as_deref(),
        Some("vendor-a/model-a")
    );
    p.set_endpoints("vendor-a/model-a", EndpointsState::Loading);
    assert!(
        p.model_needing_endpoints().is_none(),
        "seeding Loading dedups the fetch"
    );
}
