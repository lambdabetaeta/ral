//! What a window does to the accounts reaches the agents, though they are in another process.

use crate::before::{Here, quit};
use crate::window::Pane;

const FAKE: [&str; 4] = ["--provider", "fake", "--model", "scripted"];

/// Remove the endpoint `fake`, the last account, above the two rows that add one, when the
/// sign-ins can be read no more.
fn remove(here: &Here, window: &Pane) {
    window.enter("/providers");
    window.shows("PROVIDERS");
    let sign_ins = here.home.path().join(".local/state/exarch/oauth.json");
    std::fs::write(sign_ins, "{").unwrap();
    for _ in 0..3 {
        window.press("\x1b[A");
    }
    window.press("d");
    window.shows("y/n");
    window.press("y");
    window.shows("removed");
    window.press("\x1b");
}

#[test]
fn an_endpoint_removed_in_any_window_is_used_no_more() {
    for attached in [false, true] {
        let here = Here::new();
        let first = here.open(&FAKE);
        first.enter("marmalade");
        first.shows("answer0");
        let mut other = Pane::open(&mut here.exarch(&["attach"]));
        other.shows("answer0");
        let window = if attached { &other } else { &first };
        remove(&here, window);
        window.enter("quince");
        window.shows("credential");
        assert!(!here.model.heard().contains("quince"), "{attached}");
        other.enter("/detach");
        let _ = other.ended();
        quit(first);
    }
}

#[test]
fn a_broken_configuration_stops_no_window_from_attaching() {
    let here = Here::new();
    let first = here.open(&FAKE);
    first.enter("marmalade");
    first.shows("answer0");
    let config = here.home.path().join(".config/exarch/config.ral");
    std::fs::write(config, "return [").unwrap();
    let mut other = Pane::open(&mut here.exarch(&["attach"]));
    other.shows("answer0");
    other.enter("/model");
    other.shows("config.ral");
    other.enter("quince");
    other.shows("answer1");
    other.enter("/detach");
    let _ = other.ended();
    quit(first);
}

#[test]
fn a_window_without_an_agent_says_what_it_could_not_read() {
    let here = Here::new();
    let window = here.open(&FAKE);
    window.shows("agents");
    let config = here.home.path().join(".config/exarch/config.ral");
    std::fs::write(config, "return [").unwrap();
    window.enter("/model");
    window.shows("scripted");
    window.press("\x1b");
    window.shows("stay as");
}
