//! What a window does to the accounts reaches the agents, though they are in another process.

use crate::before::{Here, quit};
use crate::window::Pane;

const FAKE: [&str; 4] = ["--provider", "fake", "--model", "scripted"];

/// Remove the endpoint `fake`, the last account, above the two rows that add one.
fn remove(window: &Pane) {
    window.enter("/providers");
    window.shows("PROVIDERS");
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
        remove(window);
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
