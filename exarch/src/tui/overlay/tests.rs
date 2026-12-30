//! Every dialog in its fullest state, on a screen of 80×24.

use crate::provider::Tuning;
use crate::provider::accounts::{AccountRow, CredentialSource};
use crate::provider::listing::ModelsState;
use crate::provider::oauth::LoginPhase;
use crate::provider::pricing::ModelCaps;
use crate::tui::app::Overlay;
use crate::tui::picker::{Picker, tests::listing};
use crate::tui::{login, proposal, providers, rewind, runs};
use ratatui::{Frame, Terminal, backend::TestBackend};

/// Each of `words` stands whole on the screen that `draw` paints.
fn shows(draw: impl FnOnce(&mut Frame), words: &[&str]) {
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("a test terminal");
    terminal.draw(draw).expect("it draws");
    let screen = terminal.backend().to_string();
    for word in words {
        assert!(screen.contains(word), "no {word:?} in\n{screen}");
    }
}

fn row(label: &str, source: CredentialSource) -> AccountRow {
    AccountRow {
        id: label.into(),
        label: label.into(),
        source,
        hint: Some("9f3a".into()),
        shadowed: (source == CredentialSource::Environment).then(|| "77c1".into()),
        env_var: Some(format!("{}_API_KEY", label.to_uppercase())),
        login: None,
        endpoint: format!("https://{label}.example/v1/"),
        protocol: None,
        withdrawable: false,
    }
}

#[test]
fn every_dialog_shows_its_words_whole_at_80_by_24() {
    let table = [
        AccountRow {
            protocol: Some("responses".into()),
            withdrawable: true,
            ..row(
                "a-declared-endpoint-with-a-long-name",
                CredentialSource::None,
            )
        },
        row("openrouter", CredentialSource::Environment),
        row("openai", CredentialSource::None),
    ];
    for (first, about) in [
        "[responses]",
        "saved ••••77c1 beneath",
        "set OPENAI_API_KEY or press k",
    ]
    .into_iter()
    .enumerate()
    {
        let mut entries = table.to_vec();
        entries.rotate_left(first);
        let store = crate::account_store::AccountStore::of(crate::app::EXARCH, Ok(Vec::new()));
        let dialog = providers::ProvidersOverlay::new(entries, store);
        let words = [
            "esc close · ↑↓ move",
            "a-decl",
            "ong-name  endpoint  none",
            "••••9f3a from OPENROUTER_API_KEY",
            about,
        ];
        shows(|f| dialog.render(f, f.area()), &words);
    }

    let mut model = Picker::new(&Tuning::default(), |_| ModelCaps::default());
    let mut failed = listing("openai", &[]);
    failed.models = ModelsState::Failed("the key was refused".into());
    model.set_accounts(vec![listing("anthropic", &["model-a"; 12]), failed]);
    let words = [
        "Esc cancel · Enter apply",
        "openai could not list its models",
        "the key was refused",
    ];
    shows(|f| model.render(f, f.area()), &words);
    model.set_accounts(Vec::new());
    let words = ["no account has a model to pick", "/providers takes a key"];
    shows(|f| model.render(f, f.area()), &words);

    let mut sign_in = login::LoginOverlay::with_tokens(&[], false);
    sign_in.set_phase(LoginPhase::AwaitingDevice {
        user_code: "ABCD-EFGH".into(),
        url: "https://example.test/device".into(),
        expires_in: "15 minutes".into(),
    });
    let words = ["ABCD-EFGH", "15 minutes", "esc cancel · y copy"];
    shows(|f| sign_in.render(f, f.area()), &words);

    let mut living = runs::tests::entry("a", Some("tidy the notes"), 0);
    living.lives = true;
    let mut resume = runs::RunsOverlay::new(vec![living], "a").expect("one entry");
    resume.note = "it gave no answer ".repeat(6) + "in time";
    let words = ["esc keep · enter open · d dissolve", "in time"];
    shows(|f| resume.render(f, f.area()), &words);

    let (mut app, _served, root, _answers) = proposal::tests::app();
    let menu = rewind::RewindOverlay::new(vec![(7, "fix it".into())], root.id()).expect("a prompt");
    let words = [
        "esc keep",
        "from turn 7 onwards",
        "the code will not be changed.",
    ];
    shows(|f| menu.render(f, f.area()), &words);

    proposal::tests::propose(&mut app, &root, "why");
    proposal::open(&mut app);
    let Some(Overlay::Proposal(dialog)) = &mut app.overlay else {
        panic!("it opened")
    };
    let words = ["wants to change", "esc close · ↓ more"];
    shows(|f| dialog.render(&app.window, f, f.area()), &words);
}
