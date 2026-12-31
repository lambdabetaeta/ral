//! Plain `exarch`: a window on an exarchate of its own, and what is there before there is a model.

use crate::model::{Model, declare, keep_catalog, soon};
use crate::place::{EXARCH, log_in, rows, running};
use crate::starting::Home;
use crate::window::{ESC, Pane, at_home, said};
use rustix::process::{Signal, kill_process};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// The flags that name the scripted model.
pub(crate) const FAKE: [&str; 4] = ["--provider", "fake", "--model", "scripted"];

pub(crate) struct ScriptedHome {
    pub(crate) home: Home,
    pub(crate) model: Model,
}

impl ScriptedHome {
    pub(crate) fn new() -> Self {
        // A headless run ends at its `reply` alone.
        let model = Model::new(|last, before| {
            if last.contains("headless") {
                "exarch-agents `reply 'done'".into()
            } else if let Some((_, path)) = last.rsplit_once("please plant ") {
                format!("echo planted > {path}")
            } else if let Some((_, log)) = last.rsplit_once("please forge ") {
                format!("sh forger.sh {log}")
            } else {
                format!("SAY answer{before}")
            }
        });
        let home = Home::new();
        declare(home.path(), &["none".into()], "/", &model);
        Self { home, model }
    }

    pub(crate) fn exarch(&self, words: &[&str]) -> Command {
        let mut exarch = Command::new(EXARCH);
        exarch
            .args(words)
            .current_dir(self.home.path().join("work"));
        at_home(&mut exarch, self.home.path());
        exarch
    }

    pub(crate) fn done(&self, words: &[&str]) -> Output {
        self.exarch(words).stdin(Stdio::null()).output().unwrap()
    }

    pub(crate) fn open(&self, words: &[&str]) -> Pane {
        Pane::open(&mut self.exarch(&[&["--base", "dangerous"], words].concat()))
    }

    /// An exarchate made with no window, which saves its model; and its folder.
    pub(crate) fn ran(&self) -> PathBuf {
        said(self.done(&[
            "--base",
            "dangerous",
            "--provider",
            "fake",
            "--model",
            "scripted",
            "--prompt",
            "headless",
        ]));
        let mut folders = self.home.folders();
        assert_eq!(folders.len(), 1);
        folders.remove(0)
    }

    /// The files and empty folders in the home, less those that every exarch shares.
    fn left(&self) -> Vec<PathBuf> {
        fn walk(dir: &Path, left: &mut Vec<PathBuf>) {
            for path in (std::fs::read_dir(dir).unwrap()).map(|entry| entry.unwrap().path()) {
                if path.is_dir() && std::fs::read_dir(&path).unwrap().next().is_some() {
                    walk(&path, left);
                } else {
                    left.push(path);
                }
            }
        }
        let mut left = Vec::new();
        walk(self.home.path(), &mut left);
        let shared = [
            "work",
            "config.ral",
            "models.json",
            "models.lock",
            "catalog.json",
            "stderr.log",
            "windows",
            "credentials",
            "oauth.lock",
            ".scratch.lock",
            "prompt-history.json",
            "prompt-history.lock",
        ];
        left.retain(|path| !shared.iter().any(|name| path.ends_with(name)));
        left
    }

    /// The box holds `text` if what is typed after it is kept with it, as an unsent draft is.
    fn holds(&self, mut pane: Pane, text: &str) {
        pane.press_for("-jam", "-jam");
        kill_process(pane.pid(), Signal::TERM).unwrap();
        let _ = pane.ended();
        let history = self
            .home
            .path()
            .join(".local/state/exarch/prompt-history.json");
        let kept = std::fs::read_to_string(history).unwrap();
        assert!(kept.contains(&format!("{text}-jam")), "{kept}");
    }
}

pub(crate) fn quit(mut pane: Pane) {
    pane.enter("/quit");
    let (well, screen) = pane.ended();
    assert!(well, "{screen}");
}

#[test]
fn a_message_waits_for_a_model_and_is_back_in_the_box_once_there_is_one() {
    let here = ScriptedHome::new();
    let window = here.open(&[]);
    window.shows("agents");
    window.enter("marmalade");
    for word in ["waits", "/model", "/login", "/providers"] {
        window.shows(word);
    }
    window.enter("/login");
    window.shows("SIGN");
    window.press(ESC);
    window.enter("/model");
    window.shows("scripted");
    window.press("\r");
    window.shows("fake/scripted");
    assert_eq!(here.model.heard(), "");
    window.press("\r");
    window.shows("answer0");
    assert_eq!(here.home.folders().len(), 1);
    let posted = (log_in(here.home.path()).lines())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .flat_map(|line| rows(&line["commit"]["line"], "posted"))
        .filter(|post| post["text"] == "marmalade")
        .count();
    assert_eq!(posted, 1);
    soon("the answer in the log", || {
        log_in(here.home.path()).contains("answer0").then_some(())
    });

    let mut other = Pane::open(&mut here.exarch(&["attach"]));
    other.shows("marmalade");
    other.enter("/detach");
    let _ = other.ended();
    quit(window);

    let next = here.open(&[]);
    next.shows("fake/scripted");
    quit(next);
}

/// Every way out of a window in which nothing was said.
#[test]
fn a_window_left_without_a_word_leaves_nothing() {
    type Leave = fn(&mut Pane);
    let ways: [Leave; 7] = [
        |pane| pane.enter("/quit"),
        |pane| kill_process(pane.pid(), Signal::TERM).unwrap(),
        |pane| kill_process(pane.pid(), Signal::HUP).unwrap(),
        |pane| kill_process(pane.pid(), Signal::KILL).unwrap(),
        |pane| pane.keys = None,
        |pane| {
            pane.enter("/model");
            pane.shows("second");
            pane.press("\r");
            pane.shows("fake/scripted");
            pane.enter("/quit");
        },
        |pane| {
            pane.enter("/resume");
            pane.shows("earlier");
            pane.enter("/quit");
        },
    ];
    for (nth, leave) in ways.into_iter().enumerate() {
        for flags in [&[][..], &FAKE] {
            let here = ScriptedHome::new();
            let mut window = here.open(flags);
            window.shows("agents");
            leave(&mut window);
            let (_, screen) = window.ended();
            assert!(!screen.contains("attach"), "{nth}: {screen}");
            soon("nothing left", || here.left().is_empty().then_some(()));
        }
    }
}

/// A fetch would replace the harness's empty catalog.
#[test]
fn a_run_with_a_fresh_catalog_kept_fetches_none() {
    let here = ScriptedHome::new();
    let kept = here.home.path().join(".local/state/exarch/catalog.json");
    let before = std::fs::read(&kept).unwrap();
    here.ran();
    assert_eq!(std::fs::read(&kept).unwrap(), before);
}

/// Its state folder is so long that no socket's path fits in it.
#[test]
fn without_a_socket_the_window_says_so_and_is_not_left() {
    let here = ScriptedHome::new();
    let state = here.home.path().join("s".repeat(100));
    keep_catalog(&state);
    let words = [&["--base", "dangerous"][..], &FAKE].concat();
    let mut window = Pane::open(here.exarch(&words).env("XDG_STATE_HOME", state));
    window.shows("no other window can come");
    window.enter("marmalade");
    window.shows("answer0");
    for command in ["/resume", "/detach"] {
        window.enter(command);
        window.shows("is not left");
    }
    window.enter("/quit");
    let (well, screen) = window.ended();
    assert!(well && screen.contains("dissolved"), "{screen}");
}

#[test]
fn what_a_file_says_is_no_command_though_it_waited_for_a_model() {
    let here = ScriptedHome::new();
    let words = here.home.path().join("words");
    std::fs::write(&words, "/quit").unwrap();
    let window = here.open(&["--file", words.to_str().unwrap()]);
    window.shows("--file");
    window.enter("marmalade");
    window.shows("waits");
    window.enter("/model");
    window.shows("scripted");
    window.press("\r");
    window.shows("answer0");
    assert_eq!(here.model.heard(), "/quit");
    window.press("\r");
    window.shows("answer1");
    assert_eq!(here.model.heard(), "/quit\nmarmalade");
    quit(window);
}

#[test]
fn a_launch_with_no_screen_to_choose_on_names_login_and_makes_no_exarchate() {
    let here = ScriptedHome::new();
    for words in [&["--headless", "--prompt", "hi"][..], &["--detach"]] {
        let done = here.done(words);
        let told = String::from_utf8_lossy(&done.stderr);
        assert!(
            !done.status.success() && told.contains("exarch login"),
            "{words:?}: {told}"
        );
        assert_eq!(here.home.folders(), Vec::<PathBuf>::new(), "{words:?}");
    }
}

/// A place that refuses, one whose engine cannot start in its `cwd`, and one that never answers.
#[test]
fn a_place_that_is_not_reached_is_told_at_the_launch_and_nothing_is_left() {
    let refuses = ["/bin/sh", "-c", "echo the road is closed >&2; exit 3"];
    let mute = ["/bin/sh", "-c", "exec sleep 6789"];
    for (run, cwd, says) in [
        (&refuses[..], "/", "closed"),
        (&[EXARCH], "/no/such/folder", "no directory"),
        (&mute, "/", "stopped"),
    ] {
        let here = ScriptedHome::new();
        let run: Vec<String> = run.iter().copied().map(str::to_owned).collect();
        declare(here.home.path(), &run, cwd, &here.model);
        let mut window = here.open(&[&FAKE[..], &["--at", "there"]].concat());
        window.shows("Reaching");
        if says == "stopped" {
            soon("the link", || {
                (!running(&["sleep", "6789"]).is_empty()).then_some(())
            });
            window.press("\x03");
        }
        let (well, screen) = window.ended();
        assert!(!well && screen.contains(says), "{screen}");
        soon("nothing left", || {
            here.home.folders().is_empty().then_some(())
        });
        soon("the link's end", || {
            running(&["sleep", "6789"]).is_empty().then_some(())
        });
    }
}

#[test]
fn a_failed_start_leaves_the_saved_model() {
    let here = ScriptedHome::new();
    let dir = here.ran();
    let saved = dir.with_file_name("state.json");
    std::fs::remove_dir_all(dir).unwrap();
    let refuses = ["/bin/sh", "-c", "exit 3"].map(str::to_owned);
    declare(here.home.path(), &refuses, "/", &here.model);
    let (well, _) = here.open(&["--at", "there"]).ended();
    assert!(!well);
    soon("nothing left", || {
        here.home.folders().is_empty().then_some(())
    });
    assert!(saved.exists());
}

/// The signal comes while a mute place is waited for, with the window or without one.
#[test]
fn a_signal_ends_a_wait_for_a_place_and_leaves_nothing() {
    let at = ["--provider", "fake", "--model", "scripted", "--at", "there"];
    for signal in [Signal::TERM, Signal::HUP] {
        let here = ScriptedHome::new();
        let mute = ["/bin/sh", "-c", "exec sleep 6798"].map(str::to_owned);
        declare(here.home.path(), &mute, "/", &here.model);
        let words = here.home.path().join("words");
        std::fs::write(&words, "/quit is a word here").unwrap();
        let mut window = here.open(&[&at[..], &["--file", words.to_str().unwrap()]].concat());
        window.shows("Reaching");
        soon("the link", || {
            (!running(&["sleep", "6798"]).is_empty()).then_some(())
        });
        kill_process(window.pid(), signal).unwrap();
        let _ = window.ended();
        soon("nothing left", || {
            here.home.folders().is_empty().then_some(())
        });
        soon("the link's end", || {
            running(&["sleep", "6798"]).is_empty().then_some(())
        });
    }
}

/// Its endpoint does not answer.
#[test]
fn a_saved_model_that_cannot_be_had_leaves_one_to_be_picked() {
    let here = ScriptedHome::new();
    here.ran();
    let config = here.home.path().join(".config/exarch/config.ral");
    let source = std::fs::read_to_string(&config).unwrap();
    // Nothing answers at port 1.
    let (before, port) = source.split_once("127.0.0.1:").unwrap();
    let after = port.trim_start_matches(|c: char| c.is_ascii_digit());
    std::fs::write(&config, format!("{before}127.0.0.1:1{after}")).unwrap();
    let window = here.open(&[]);
    window.shows("list");
    window.enter("marmalade");
    window.shows("waits");
    here.holds(window, "marmalade\\n\\n");
    assert_eq!(here.home.folders().len(), 1);
}

#[test]
fn a_resumed_exarchate_keeps_its_model_whatever_the_project_has_saved() {
    let here = ScriptedHome::new();
    let dir = here.ran();
    let saved = dir.parent().unwrap().join("state.json");
    let another = std::fs::read_to_string(&saved)
        .unwrap()
        .replace("scripted", "another");
    assert!(another.contains("another"));
    let resume = dir.to_str().unwrap();
    for (message, state) in [("marmalade", Some(another)), ("parsley", None)] {
        match state {
            Some(state) => std::fs::write(&saved, state).unwrap(),
            None => std::fs::remove_file(&saved).unwrap(),
        }
        let window = here.open(&["--resume", resume]);
        window.shows("fake/scripted");
        window.enter(message);
        soon(message, || {
            here.model.heard().contains(message).then_some(())
        });
        quit(window);
    }
    let refused = here.done(&["--resume", resume, "--effort", "high"]);
    let told = String::from_utf8_lossy(&refused.stderr);
    assert!(
        !refused.status.success() && told.contains("keeps its own model"),
        "{told}"
    );
}
