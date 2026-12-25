use super::{Before, NO_RUN};
use crate::provider::{Account, Choice, Pick, Tuning};
use crate::record::AgentId;
use crate::runs::Entry;
use crate::tui::app::Handoff;
use crate::tui::app::tests::{ctx, text};
use crate::tui::app::{App, CommandCtx, Overlay};
use crate::tui::commands::route_submit;
use crate::tui::prompt::{History, PromptState};
use crate::tui::render::status_model;
use crate::window::Window;
use crate::window::words::About;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ral_core::process::SessionScope;
use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::{Duration, SystemTime};

const ROOT: AgentId = AgentId::new(0);

fn beginning(said: Option<&str>) -> App {
    let window = Window::before(About::for_test(BTreeMap::new())).unwrap();
    let prompt = PromptState::new(false, History::default());
    let mut app = App::new(window, false, ROOT, prompt, mpsc::channel().0);
    let mut before = Before::new(Err(None), Tuning::default());
    before.waiting.extend(said.map(str::to_owned));
    app.before = Some(before);
    app
}

fn scripted() -> Pick {
    Pick {
        choice: Choice {
            account: Account::declared("fake"),
            model: "scripted".into(),
            via: None,
        },
        tuning: Tuning::default(),
    }
}

#[test]
fn a_command_about_a_session_says_there_is_none_and_asks_nothing() {
    for command in ["/clear", "/rewind", "/export x", "/new"] {
        let mut app = beginning(None);
        assert_eq!(route_submit(command.into(), &mut app, &ctx()), None);
        assert!(text(&mut app, ROOT).contains(NO_RUN), "{command}");
        assert!(app.overlay.is_none(), "{command}");
        assert!(app.window.within(Duration::ZERO).is_none(), "{command}");
    }
}

#[test]
fn a_blank_line_does_nothing_and_a_message_begins_the_run() {
    let mut app = beginning(None);
    let before = text(&mut app, ROOT);
    assert_eq!(route_submit("  ".into(), &mut app, &ctx()), None);
    assert_eq!(text(&mut app, ROOT), before);
    let begun = route_submit("marmalade".into(), &mut app, &ctx());
    assert_eq!(begun, Some(Handoff::Begin("marmalade".into())));
    assert!(app.window.within(Duration::ZERO).is_none());
}

#[test]
fn a_choice_gives_back_what_waited_for_it_in_order_and_as_words() {
    let mut app = beginning(Some("/quit is"));
    assert_eq!(status_model(&app), "no model");
    app.before().waiting.push("second".into());
    assert_eq!(
        app.before().missing().unwrap(),
        "No model is chosen, so your message waits: /model picks one, /login signs in to a \
         plan, /providers takes a key."
    );
    app.choose(scripted());
    assert!(app.before().missing().is_none());
    assert_eq!(status_model(&app), "fake/scripted (auto)");
    let given = app.prompt_state.submit().unwrap();
    assert_eq!(given, "/quit is\n\nsecond");
    let begun = route_submit(given.clone(), &mut app, &ctx());
    assert_eq!(begun, Some(Handoff::Begin(given)));
}

#[test]
fn a_run_that_is_being_begun_is_stopped_by_a_key_and_the_box_keeps_the_next_words() {
    let press = |app: &mut App, key| app.key(key, &ctx());
    for stop in [
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
    ] {
        let mut app = beginning(None);
        let scope = SessionScope::default();
        app.before().starting = Some(scope.clone());
        app.prompt_state.set_prompt("more");
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(press(&mut app, enter), None);
        assert_eq!(app.prompt_state.prompt_text(), "more");
        assert!(!scope.is_cancelled());
        let _ = press(&mut app, stop);
        assert!(scope.is_cancelled());
    }
}

#[test]
fn enter_in_the_resume_menu_takes_the_highlighted_one_and_keeps_the_menu() {
    let entry = Entry {
        name: "earlier".into(),
        words: None,
        used: SystemTime::UNIX_EPOCH,
        agents: 1,
        folders: None,
        lives: false,
        unfit: None,
    };
    let ctx = CommandCtx {
        runs: &|| Ok(vec![entry.clone()]),
        ..ctx()
    };
    let mut app = beginning(None);
    assert_eq!(route_submit("/resume".into(), &mut app, &ctx), None);
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(app.key(enter, &ctx), Some(Handoff::Take("earlier".into())));
    assert!(matches!(app.overlay, Some(Overlay::Runs(_))));
}
