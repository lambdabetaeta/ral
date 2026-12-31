//! Every dialog in its fullest state, on a screen of 80×24.

use crate::provider::Tuning;
use crate::provider::accounts::{AccountRow, CredentialSource};
use crate::provider::listing::ModelsState;
use crate::provider::pricing::ModelCaps;
use crate::tui::picker::{Picker, tests::listing};
use crate::tui::{board, proposal, providers, resume, rewind};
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
    let mut table = vec![
        AccountRow {
            protocol: Some("responses".into()),
            withdrawable: true,
            ..row(
                "a-declared-endpoint-with-a-long-name",
                CredentialSource::None,
            )
        },
        row("openrouter", CredentialSource::Environment),
    ];
    table.extend(["a", "b", "c", "d", "e", "f", "g", "h"].map(|n| row(n, CredentialSource::None)));
    for (first, about) in [
        "[responses] · set A-DECLARED-ENDPOINT-WITH-A-LONG-NAME_API_KEY",
        "saved ••••77c1 beneath",
    ]
    .into_iter()
    .enumerate()
    {
        let mut entries = table.clone();
        entries.rotate_left(first);
        let store = crate::account_store::AccountStore::of(crate::app::EXARCH, Ok(Vec::new()));
        let dialog = providers::ProvidersOverlay::new(entries, store);
        let words = [
            "PROVIDERS 1/12",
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

    let mut living = resume::tests::entry("a", Some("tidy the notes"), 0);
    living.lives = true;
    let mut resume = resume::ResumeOverlay::new(vec![living], "a").expect("one entry");
    resume.note = "it gave no answer ".repeat(6) + "in time";
    let words = ["esc keep · enter open · d dissolve", "in time"];
    shows(|f| resume.render(f, f.area()), &words);

    let (_app, _served, root, _answers) = proposal::tests::app();
    let menu = rewind::RewindOverlay::new(vec![(7, "fix it".into())], root.id()).expect("a prompt");
    let words = [
        "esc keep",
        "from turn 7 onwards",
        "the code will not be changed.",
    ];
    shows(|f| menu.render(f, f.area()), &words);

    let mut posts = board::BoardOverlay::open("17").expect("a number");
    let words = [
        "BOARD · thread of 17",
        "↑↓ choose · enter open · # theme · @ author",
    ];
    shows(|f| posts.render(0, f, f.area()), &words);
}
