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

/// The `model · provider` labels of every listed row, in order.
fn row_labels(p: &Picker) -> Vec<String> {
    p.rows
        .iter()
        .map(|(account, m)| format!("{m} · {}", p.label(account)))
        .collect()
}

/// Two `ChatGPT` accounts signed in under the same email are two rows, not
/// one collapsed into the other — the bug this plan exists to kill.
#[test]
fn two_accounts_on_one_email_draw_two_distinguishable_rows() {
    let personal = Account::login(
        crate::provider::Login::Chatgpt,
        "acct-1",
        "alex@bristol.ac.uk",
    );
    let work = Account::login(
        crate::provider::Login::Chatgpt,
        "acct-2",
        "alex@bristol.ac.uk (Acme Ltd)",
    );
    let mut p = Picker::new(
        vec![personal.clone(), work.clone()],
        &Tuning::default(),
        caps_unknown,
    );
    // A model name the fuzzy `acme` cannot spell its way through.
    p.set_models(&personal.id, ModelsState::Loaded(vec!["x-1".into()]));
    p.set_models(&work.id, ModelsState::Loaded(vec!["x-1".into()]));

    let rows = row_labels(&p);
    assert_eq!(rows.len(), 2);
    assert_ne!(
        rows[0], rows[1],
        "two accounts on one email draw distinguishable rows"
    );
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
    p.key(KeyCode::Tab); // Effort
    p.key(KeyCode::Right); // auto → zero
    p.key(KeyCode::Right); // zero → low
    p.key(KeyCode::Right); // low → med
    p.key(KeyCode::Right); // med → high
    p.key(KeyCode::Tab); // Temperature
    p.key(KeyCode::Right); // auto → 0.0
    p.key(KeyCode::Right); // 0.0 → 0.1
    p.key(KeyCode::Tab); // TopP
    p.key(KeyCode::Right); // auto → 0.0
    p.key(KeyCode::Right); // 0.0 → 0.05
    let tuning = p
        .key(KeyCode::Enter)
        .expect("a listed row is picked")
        .tuning;
    assert_eq!(
        tuning.effort.as_ref().map(ReasoningEffort::variant_name),
        Some("high")
    );
    assert_eq!(tuning.temperature, Some(0.1));
    assert_eq!(tuning.top_p, Some(0.05));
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
        p.model_needing_endpoints().as_deref(),
        Some("vendor-a/model-a")
    );
    p.set_endpoints("vendor-a/model-a", EndpointsState::Loading);
    assert!(
        p.model_needing_endpoints().is_none(),
        "seeding Loading dedups the fetch"
    );
}
