use super::{Draft, NO_SESSION};
use crate::provider::{Account, Choice, Pick, Tuning};
use crate::record::AgentId;
use crate::tui::app::App;
use crate::tui::app::Handoff;
use crate::tui::app::tests::{ctx, text};
use crate::tui::commands::route_submit;
use crate::tui::prompt::{History, PromptState};
use crate::tui::render::status_model;
use crate::window::Window;
use crate::window::words::About;
use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::Duration;

const ROOT: AgentId = AgentId::new(0);

fn drafting(said: Option<&str>) -> App {
    let window = Window::before(About::for_test(BTreeMap::new())).unwrap();
    let prompt = PromptState::new(false, History::default());
    let mut app = App::new(window, false, ROOT, prompt, mpsc::channel().0);
    app.draft = Some(Draft {
        choice: Err(None),
        tuning: Tuning::default(),
        waiting: said.map(str::to_owned).into_iter().collect(),
    });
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
        let mut app = drafting(None);
        assert_eq!(route_submit(command.into(), &mut app, &ctx()), None);
        assert!(text(&mut app, ROOT).contains(NO_SESSION), "{command}");
        assert!(app.overlay.is_none(), "{command}");
        assert!(app.window.within(Duration::ZERO).is_none(), "{command}");
    }
}

#[test]
fn a_blank_line_does_nothing_and_a_message_begins_the_run() {
    let mut app = drafting(None);
    let before = text(&mut app, ROOT);
    assert_eq!(route_submit("  ".into(), &mut app, &ctx()), None);
    assert_eq!(text(&mut app, ROOT), before);
    let begun = route_submit("marmalade".into(), &mut app, &ctx());
    assert_eq!(begun, Some(Handoff::Begin("marmalade".into())));
    assert!(app.window.within(Duration::ZERO).is_none());
}

#[test]
fn a_choice_gives_back_what_waited_for_it_in_order() {
    let mut app = drafting(Some("first"));
    assert_eq!(status_model(&app), "no model");
    let draft = app.draft.as_mut().unwrap();
    draft.waiting.push("second".into());
    assert_eq!(
        draft.missing().unwrap(),
        "No model is chosen, so your message waits: /model picks one, /login signs in to a \
         plan, /providers takes a key."
    );
    assert_eq!(draft.choose(scripted()), ["first", "second"]);
    assert!(draft.missing().is_none() && draft.waiting.is_empty());
    assert_eq!(status_model(&app), "fake/scripted (auto)");
}
