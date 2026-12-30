use super::*;
use crate::provider::ReasoningEffort;
use ratatui::crossterm::event::KeyCode;

/// A stub that knows nothing: an empty `supported_parameters` reads as
/// "supports everything", so every tuning row stays live.
fn caps_unknown(_: &str) -> crate::provider::pricing::ModelCaps {
    crate::provider::pricing::ModelCaps::default()
}

/// `id`'s account, which lists `models`.
fn listing(id: &str, models: &[&str]) -> AccountModels {
    AccountModels {
        id: id.into(),
        label: id.into(),
        routes: id == "openrouter",
        models: ModelsState::Loaded(models.iter().copied().map(str::to_owned).collect()),
    }
}

fn picker(accounts: Vec<AccountModels>) -> Picker {
    let mut p = Picker::new(&Tuning::default(), caps_unknown);
    p.set_accounts(accounts);
    p
}

fn loaded_picker() -> Picker {
    picker(vec![
        listing("anthropic", &["model-b", "model-a"]),
        listing("deepseek", &["model-c"]),
    ])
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
    let models = [
        "vendor-a/model-a",
        "vendor-b/model-b",
        "vendor-b/model-c",
        "vendor-c/model-d",
    ];
    picker(vec![listing("openrouter", &models)])
}

#[test]
fn a_picker_loads_until_every_account_is_told_of_and_says_what_failed_or_that_there_is_none() {
    let mut p = Picker::new(&Tuning::default(), caps_unknown);
    assert!(p.is_loading() && p.notes().next().is_none());
    p.set_accounts(Vec::new());
    assert!(!p.is_loading() && p.notes().count() == 1);
    let state = |models| AccountModels {
        models,
        ..listing("deepseek", &[])
    };
    for (models, loads, notes) in [
        (ModelsState::Loading, true, 0),
        (ModelsState::Failed("network down".into()), false, 1),
    ] {
        p.set_accounts(vec![listing("anthropic", &["a"]), state(models)]);
        assert_eq!((p.is_loading(), p.notes().count()), (loads, notes));
    }
}

#[test]
fn a_replaced_list_keeps_the_query_and_the_highlighted_model() {
    let mut p = loaded_picker();
    for code in [KeyCode::Char('m'), KeyCode::Down] {
        p.key(code);
    }
    let (held, at) = (p.highlighted_model(), p.selected);
    p.set_accounts(vec![
        listing("anthropic", &["model-aa", "model-b", "model-a"]),
        listing("deepseek", &["model-c"]),
    ]);
    assert_eq!((p.highlighted_model(), p.selected), (held, at + 1));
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
    assert_eq!((&*pick.account, &*pick.model), ("anthropic", "model-b"));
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

/// Before the via row is focused; and again only once a lost link is back.
#[test]
fn a_picker_asks_for_the_accounts_and_for_the_endpoints_of_the_highlighted_model_once() {
    let mut p = openrouter_picker();
    assert_eq!(p.question(), Some(AccountQuestion::Models));
    let asked = Some(AccountQuestion::Upstreams {
        account: "openrouter".into(),
        model: "vendor-a/model-a".into(),
    });
    assert_eq!(p.question(), asked);
    assert_eq!(p.question(), None);
    p.ask_anew();
    assert_eq!(p.question(), Some(AccountQuestion::Models));
    assert_eq!(p.question(), asked);
    p.set_endpoints("vendor-a/model-a", EndpointsState::Loaded(Vec::new()));
    p.ask_anew();
    assert_eq!(p.question(), Some(AccountQuestion::Models));
    assert_eq!(p.question(), None);
}

#[test]
fn a_pasted_name_lengthens_the_query() {
    let mut picker = loaded_picker();
    let _ = picker.key(KeyCode::Char('m'));
    picker.type_in("in\ni");
    assert_eq!(picker.query, "mini");
}
