//! `/resume` in a window before its first message: an earlier exarchate of the folder, one Enter.

use crate::before::{Here, quit};
use crate::place::soon;
use crate::window::{Pane, said};
use std::path::PathBuf;

const DOWN: &str = "\x1b[B";
const SCRIPTED: [&str; 4] = ["--provider", "fake", "--model", "scripted"];

impl Here {
    /// A window in which `words` were said and answered.
    fn talk(&self, words: &str) -> Pane {
        let pane = self.open(&SCRIPTED);
        pane.shows("agents");
        pane.enter(words);
        soon(words, || self.model.heard().contains(words).then_some(()));
        pane.shows("answer");
        pane
    }

    /// The folder of the one whose log says `words`.
    fn saying(&self, words: &str) -> PathBuf {
        let says = |run: &PathBuf| {
            std::fs::read_to_string(run.join("record.jsonl")).is_ok_and(|log| log.contains(words))
        };
        self.runs().into_iter().find(says).expect("a log")
    }

    /// A new window with the menu open.
    fn menu(&self) -> Pane {
        let pane = self.open(&[]);
        pane.shows("agents");
        pane.enter("/resume");
        pane.shows("RESUME");
        pane
    }
}

#[test]
fn an_ended_one_is_resumed_and_a_living_one_attached_to_by_enter_alone() {
    let here = Here::new();
    quit(here.talk("marmalade"));
    let living = here.talk("parsley");
    let project = here.saying("parsley").parent().unwrap().to_owned();
    let saved = project.join("state.json");
    let second = std::fs::read_to_string(&saved)
        .unwrap()
        .replace("scripted", "second");
    std::fs::write(&saved, second).unwrap();

    // The last written comes first: the living one.
    let mut window = here.menu();
    window.shows("open");
    window.press("\r");
    window.shows("answer1");
    assert_eq!(here.runs().len(), 2);
    window.enter("/detach");
    let (well, screen) = window.ended();
    assert!(well && screen.contains("left"), "{screen}");
    assert!(!said(here.done(&["runs"])).contains("no run lives"));
    quit(living);

    let window = here.menu();
    window.press(DOWN);
    window.press("\r");
    window.shows("answer0");
    window.shows("fake/scripted");
    window.enter("thyme");
    soon("thyme", || {
        here.model.heard().contains("thyme").then_some(())
    });
    assert_eq!(here.model.asked().as_deref(), Some("scripted"));
    window.shows("answer2");
    assert_eq!(here.runs().len(), 2);
    let log = std::fs::read_to_string(here.saying("thyme").join("record.jsonl")).unwrap();
    assert!(log.contains("marmalade") && !log.contains("model_changed"));
    quit(window);
    assert_eq!(here.runs().len(), 2);
}

#[test]
fn a_refusal_leaves_the_menu_up_for_another_choice() {
    let here = Here::new();
    quit(here.talk("marmalade"));
    let mut closed = here.talk("parsley");
    closed.enter("/close");
    let _ = closed.ended();

    let window = here.menu();
    window.press("\r");
    window.shows("closed");
    assert_eq!(here.runs().len(), 3);
    window.press(DOWN);
    window.press("\r");
    window.shows("answer0");
    assert_eq!(here.runs().len(), 2);
    quit(window);
}

#[test]
fn a_headless_one_is_not_listed() {
    let here = Here::new();
    here.ran();
    let window = here.open(&[]);
    window.shows("agents");
    window.enter("/resume");
    window.shows("earlier");
    assert!(!window.screen().contains("RESUME"));
    quit(window);
    assert_eq!(here.runs().len(), 1);
}

#[test]
fn a_window_with_an_exarchate_says_how_to_reach_the_menu() {
    let here = Here::new();
    let window = here.talk("marmalade");
    window.enter("/resume");
    window.shows("keeps");
    window.shows("/quit");
    assert!(!window.screen().contains("RESUME"));
    quit(window);
}
