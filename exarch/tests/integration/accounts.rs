//! What a window does to the accounts reaches the agents, though they are in another process.

use crate::model::{keep_endpoint, soon};
use crate::scripted_home::{FAKE, ScriptedHome, quit};
use crate::window::{ESC, Pane};

/// Remove the endpoint `fake`, the last account, above the two rows that add one, when the
/// sign-ins can be read no more.
fn remove(here: &ScriptedHome, window: &Pane) {
    window.enter("/providers");
    window.shows("PROVIDERS");
    let sign_ins = here
        .home
        .path()
        .join(".local/state/exarch/credentials/oauth.json");
    std::fs::write(sign_ins, "{").unwrap();
    for _ in 0..3 {
        window.press("\x1b[A");
    }
    window.press("d");
    window.shows("y/n");
    window.press("y");
    window.shows("removed");
    window.press(ESC);
}

#[test]
fn an_endpoint_removed_in_any_window_is_used_no_more() {
    for attached in [false, true] {
        let here = ScriptedHome::new();
        // One that a config file declares is removed there, and not from a window.
        let config = here.home.path().join(".config/exarch/config.ral");
        std::fs::write(config, "return [:]").unwrap();
        keep_endpoint(here.home.path(), "fake", &here.model);
        let first = here.open(&FAKE);
        first.shows("agents");
        first.enter("marmalade");
        first.shows("answer0");
        let mut other = Pane::open(&mut here.exarch(&["attach"]));
        other.shows("answer0");
        let window = if attached { &other } else { &first };
        remove(&here, window);
        window.enter("quince");
        window.shows("no longer has a credential");
        assert!(!here.model.heard().contains("quince"), "{attached}");
        other.enter("/detach");
        let _ = other.ended();
        quit(first);
    }
}

#[test]
fn a_broken_configuration_stops_no_window_from_attaching() {
    let here = ScriptedHome::new();
    let first = here.open(&FAKE);
    first.shows("agents");
    first.enter("marmalade");
    first.shows("answer0");
    let config = here.home.path().join(".config/exarch/config.ral");
    std::fs::write(config, "return [").unwrap();
    let mut other = Pane::open(&mut here.exarch(&["attach"]));
    other.shows("answer0");
    other.enter("/providers");
    other.shows("config.ral");
    other.enter("quince");
    other.shows("answer1");
    other.enter("/detach");
    let _ = other.ended();
    quit(first);
}

#[test]
fn a_window_without_an_agent_says_what_it_could_not_read() {
    let here = ScriptedHome::new();
    let window = here.open(&FAKE);
    window.shows("agents");
    let kept = here.home.path().join(".local/state/exarch/kept.json");
    std::fs::write(kept, "[").unwrap();
    window.enter("/model");
    window.shows("second");
    // Bare, as most terminals send it; no key follows.
    window.press("\x1b");
    window.shows("stay as");
}

/// Each is moved once: neither over one that is there, nor from under a version that is at it.
#[test]
fn the_credentials_of_an_earlier_version_are_moved_into_their_folder() {
    let here = ScriptedHome::new();
    let state = here.home.path().join(".local/state/exarch");
    std::fs::create_dir_all(&state).unwrap();
    let said = |name: &str| std::fs::read_to_string(state.join(name)).ok();
    let list = || {
        let done = here.done(&["accounts"]);
        String::from_utf8_lossy(&done.stderr).into_owned()
    };
    assert!(list().contains("No accounts") && !state.join("credentials").exists());
    let old = r#"{"host":"urn:uuid:old","accounts":{}}"#;
    for file in ["oauth.json", "keys.json"] {
        std::fs::write(state.join(file), old).unwrap();
    }
    let lock = std::fs::File::create(state.join("oauth.lock")).unwrap();
    lock.lock().unwrap();
    assert!(list().contains("another exarch uses oauth.json"));
    assert_eq!(said("oauth.json").as_deref(), Some(old));
    assert_eq!(said("credentials/oauth.json"), None);
    lock.unlock().unwrap();

    assert!(!list().contains("warning"));
    for file in ["oauth.json", "keys.json"] {
        assert_eq!(said(file), None);
        assert_eq!(said(&format!("credentials/{file}")).as_deref(), Some(old));
    }
    std::fs::write(state.join("oauth.json"), "{}").unwrap();
    assert!(!list().contains("warning"));
    assert_eq!(said("oauth.json").as_deref(), Some("{}"));
    assert_eq!(said("credentials/oauth.json").as_deref(), Some(old));
    std::fs::write(state.join("credentials/oauth.json"), "{").unwrap();
    let told = list();
    assert!(told.contains("oauth.json") && !told.contains("No accounts"));
}

/// Its command began before there was one, and runs on while one is made and replaced.
#[cfg(unix)]
#[test]
fn a_credential_replaced_while_a_command_runs_stays_hidden() {
    const READER: &str = r#"
echo > up; until [ -e replaced ]; do sleep 0.1; done
cat "$1"/credentials/* "$1"/credentials/.* 2>/dev/null; echo tried all
"#;
    for (base, project) in [("minimal", "."), ("reasonable", "work")] {
        let here = ScriptedHome::new();
        let home = here.home.path().canonicalize().unwrap();
        let (cwd, state) = (home.join(project), home.join(".local/state/exarch"));
        std::fs::write(cwd.join("forger.sh"), READER).unwrap();
        let words = [&FAKE[..], &["--base", base]].concat();
        let window = Pane::open(here.exarch(&words).current_dir(&cwd));
        window.shows("agents");
        window.enter(&format!("please forge {}", state.display()));
        soon("the reader", || cwd.join("up").exists().then_some(()));
        for text in ["marmalade", "parsley"] {
            std::fs::write(state.join("new"), text).unwrap();
            std::fs::rename(state.join("new"), state.join("credentials/oauth.json")).unwrap();
        }
        std::fs::write(cwd.join("replaced"), "").unwrap();
        let heard = soon("the reader's end", || {
            Some(here.model.heard()).filter(|heard| heard.contains("tried all"))
        });
        assert!(!heard.contains("parsley"), "{base}: {heard}");
        quit(window);
    }
}
