use super::*;
use crate::agent::fleet::Fleet;
use crate::agent::testkit::{TestAgent, test_agent};
use crate::agent_directory::AgentDirectory;
use crate::record::{ConfigFile, LocalControl};
use crate::tui::app::tests::{ctx, open, serve, until};
use crate::tui::render::queued_lines;
use ratatui::crossterm::event::{KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend};
use std::collections::BTreeMap;
use std::sync::{Arc, mpsc};

/// An app on a root that may propose, and the answers that reach its run.
pub(in crate::tui) fn app() -> (App, impl Sized, TestAgent, mpsc::Receiver<bool>) {
    let fleet = Fleet::for_test();
    let root = test_agent(&fleet, "main", None).unwrap();
    let (answer, answers) = mpsc::channel();
    let directory =
        AgentDirectory::new(fleet.log.clone()).answering(Arc::new(move |_, _, _, yes| {
            answer.send(yes).map_err(|why| why.to_string())?;
            Ok(None)
        }));
    let served = serve(directory, BTreeMap::new());
    let mut app = open(&served);
    until(&mut app, |app| app.window.lives(root.id()));
    app.tabs.set_focus(root.id());
    (app, served, root, answers)
}

pub(in crate::tui) fn propose(app: &mut App, root: &TestAgent, rationale: &str) {
    let proposal = Proposal {
        model: "m".into(),
        of: ConfigFile::Project,
        file: format!(
            "{}/config.ral",
            ral_core::environ::EnvVars::new().home().unwrap()
        ),
        was: "old\n".into(),
        text: "new\n".into(),
        does: (0..20).map(|n| format!("effect {n}")).collect(),
        rationale: rationale.into(),
    };
    let asked = LocalControl::Proposed(Some(Box::new(proposal)));
    root.mailbox.control(asked, Vec::new()).unwrap();
    let told = printable(rationale);
    until(app, |app| {
        (app.window.proposal(root.id())).is_some_and(|(_, p)| printable(&p.rationale) == told)
    });
}

fn press(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
    let _ = app.key(KeyEvent::new(code, modifiers), &ctx());
}

fn tap(app: &mut App, code: KeyCode) {
    press(app, code, KeyModifiers::NONE);
}

fn ctrl_o(app: &mut App) {
    press(app, KeyCode::Char('o'), KeyModifiers::CONTROL);
}

fn screen(app: &mut App) -> String {
    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    if let Some(Overlay::Proposal(p)) = &mut app.overlay {
        terminal
            .draw(|f| p.render(&app.window, f, f.area()))
            .unwrap();
    }
    let cells = terminal.backend().buffer().content();
    cells.iter().map(ratatui::buffer::Cell::symbol).collect()
}

/// Whether the line that names the proposal stands above the prompt.
fn announced(app: &App) -> bool {
    let lines = queued_lines(app, Rect::new(0, 0, 100, 24));
    let last = lines.last().map_or_default(ToString::to_string);
    last.starts_with("Ctrl-O · ") && last.ends_with("wants to change this project's config.ral")
}

#[test]
fn yes_waits_for_the_last_line_and_answers_once() {
    let (mut app, _served, root, answers) = app();
    tap(&mut app, KeyCode::Char('y'));
    tap(&mut app, KeyCode::Enter);
    ctrl_o(&mut app);
    assert!(app.overlay.is_none(), "nothing to open");
    let joined = "لا ".repeat(40);
    propose(&mut app, &root, &format!("{joined}why\u{1b}[2J\nnot"));
    assert!(app.overlay.is_none(), "it never opens by itself");
    assert!(announced(&app));

    ctrl_o(&mut app);
    assert!(!announced(&app));
    let first = screen(&mut app);
    assert!(first.contains("↓ more"));
    assert!(first.contains("~/config.ral"), "{first}");
    tap(&mut app, KeyCode::Char('y'));
    tap(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Char('y'), KeyModifiers::CONTROL);
    press(&mut app, KeyCode::Char('n'), KeyModifiers::ALT);
    app.paste("y", &ctx());
    assert!(app.overlay.is_some() && app.window.proposal(root.id()).is_some());

    tap(&mut app, KeyCode::End);
    let shown = screen(&mut app);
    assert!(shown.contains("y yes · n no · d discuss"));
    assert!(shown.contains("why\\u{1B}[2J\\nnot\""), "{shown}");
    assert_eq!(shown.matches("لا").count(), 40, "{shown}");
    press(&mut app, KeyCode::Char('y'), KeyModifiers::CONTROL);
    assert!(app.overlay.is_some());
    tap(&mut app, KeyCode::Char('y'));
    assert!(app.overlay.is_none() && !announced(&app));
    assert!(answers.recv_timeout(crate::tui::app::tests::WAIT).unwrap());
    assert!(answers.try_recv().is_err());
}

#[test]
fn no_answers_unread_and_discussing_leaves_the_proposal() {
    let (mut app, _served, root, answers) = app();
    propose(&mut app, &root, "why");
    for close in [KeyCode::Char('d'), KeyCode::Esc] {
        ctrl_o(&mut app);
        tap(&mut app, close);
        assert!(app.overlay.is_none() && announced(&app));
    }
    ctrl_o(&mut app);
    tap(&mut app, KeyCode::Char('n'));
    assert!(app.overlay.is_none() && app.window.proposal(root.id()).is_none());
    assert!(!answers.recv_timeout(crate::tui::app::tests::WAIT).unwrap());
}

#[test]
fn a_replaced_proposal_is_not_answered() {
    let (mut app, _served, root, _answers) = app();
    propose(&mut app, &root, "first");
    ctrl_o(&mut app);
    tap(&mut app, KeyCode::End);
    let _ = screen(&mut app);
    propose(&mut app, &root, "second");
    assert!(screen(&mut app).contains("no longer stands"));
    tap(&mut app, KeyCode::Char('y'));
    tap(&mut app, KeyCode::Char('n'));
    assert!(app.overlay.is_some() && app.window.proposal(root.id()).is_some());
    tap(&mut app, KeyCode::Esc);
    assert!(app.overlay.is_none());
}
