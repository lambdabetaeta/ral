//! The window before a run: it has no agent, and its first message begins one.

use crate::model::{Model, declare, soon};
use crate::place::{EXARCH, log_in, running};
use crate::window::{Pane, at_home, said};
use rustix::process::{Signal, kill_process};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

pub(crate) struct Here {
    pub(crate) home: TempDir,
    pub(crate) model: Model,
}

impl Here {
    pub(crate) fn new() -> Self {
        // A headless run ends at its `reply` alone.
        let model = Model::new(|last, before| {
            if last.contains("headless") {
                "exarch-agents `reply 'done'".into()
            } else {
                format!("SAY answer{before}")
            }
        });
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("work")).unwrap();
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

    /// A run made with no window, which saves its model; and its folder.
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
        let mut runs = self.runs();
        assert_eq!(runs.len(), 1);
        runs.remove(0)
    }

    /// The folders of the runs of every project.
    pub(crate) fn runs(&self) -> Vec<PathBuf> {
        let state = self.home.path().join(".local/state/exarch");
        let dirs = |of: &Path| -> Vec<PathBuf> {
            let entries = std::fs::read_dir(of).into_iter().flatten().flatten();
            let paths = entries.map(|entry| entry.path());
            paths.filter(|path| path.is_dir()).collect()
        };
        (dirs(&state).iter())
            .filter(|project| !project.ends_with("windows"))
            .flat_map(|project| dirs(project))
            .collect()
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
            "oauth.lock",
            ".scratch.lock",
            "prompt-history.json",
            "prompt-history.lock",
        ];
        left.retain(|path| !shared.iter().any(|name| path.ends_with(name)));
        left
    }

    /// How many runs have a log: the window's own folder has none before its first message.
    fn logged(&self) -> usize {
        (self.runs().iter())
            .filter(|run| run.join("record.jsonl").exists())
            .count()
    }

    /// The box holds `text` if what is typed after it is kept with it, as an unsent draft is.
    fn holds(&self, mut pane: Pane, text: &str) {
        pane.press("-jam");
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
fn a_message_waits_for_a_model_and_then_begins_the_one_run() {
    let here = Here::new();
    let window = here.open(&[]);
    window.shows("agents");
    window.enter("marmalade");
    for word in ["waits:", "/model", "/login", "/providers"] {
        window.shows(word);
    }
    window.enter("/login");
    window.shows("SIGN");
    window.press("\x1b");
    window.enter("/model");
    window.shows("scripted");
    window.press("\r");
    window.shows("fake/scripted");
    assert_eq!(here.logged(), 0);
    window.press("\r");
    window.shows("answer0");
    assert_eq!(here.runs().len(), 1);
    let staged = (log_in(here.home.path()).lines())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .map(|line| line["commit"]["line"]["decision"]["stage"].to_string())
        .map(|stage| stage.matches("marmalade").count())
        .sum::<usize>();
    assert_eq!(staged, 1);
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
    let ways: [Leave; 6] = [
        |pane| pane.enter("/quit"),
        |pane| kill_process(pane.pid(), Signal::TERM).unwrap(),
        |pane| kill_process(pane.pid(), Signal::HUP).unwrap(),
        |pane| pane.keys = None,
        |pane| {
            pane.enter("/model");
            pane.shows("scripted");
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
        let here = Here::new();
        let mut window = here.open(&[]);
        window.shows("agents");
        leave(&mut window);
        let _ = window.ended();
        assert_eq!(here.left(), Vec::<PathBuf>::new(), "{nth}");
    }
}

#[test]
fn a_stop_right_after_enter_is_heard() {
    let here = Here::new();
    let window = here.open(&["--provider", "fake", "--model", "scripted"]);
    window.shows("agents");
    window.press("marmalade");
    window.press("\r\x03");
    window.shows("stopped");
    here.holds(window, "marmalade");
    assert_eq!(here.logged(), 0);
    assert_eq!(here.model.heard(), "");
}

#[test]
fn words_that_wait_for_a_model_are_kept_on_leaving() {
    let here = Here::new();
    let words = here.home.path().join("words");
    std::fs::write(&words, "marmalade").unwrap();
    let window = here.open(&["--file", words.to_str().unwrap()]);
    window.shows("waits:");
    here.holds(window, "marmalade\\n\\n");
}

#[test]
fn a_model_withdrawn_before_enter_is_told_then_and_no_run_is_made() {
    let here = Here::new();
    here.ran();
    let mut window = here.open(&[]);
    window.shows("fake/scripted");
    window.enter("/providers");
    window.shows("PROVIDERS");
    // `fake` is the last account, above the two rows that add one.
    for _ in 0..3 {
        window.press("\x1b[A");
    }
    window.press("d");
    window.shows("y/n");
    window.press("y");
    window.shows("removed");
    window.press("\x1b");
    window.enter("marmalade");
    window.shows("credential,");
    window.shows("waits:");
    assert_eq!(here.logged(), 1);
    // The box is empty here, where `/model` is typed.
    kill_process(window.pid(), Signal::TERM).unwrap();
    let _ = window.ended();
    assert_eq!(here.runs().len(), 1);
}

#[test]
fn a_launch_with_no_screen_to_choose_on_names_login_and_makes_no_run() {
    let here = Here::new();
    for words in [&["--headless", "--prompt", "hi"][..], &["--detach"]] {
        let done = here.done(words);
        let told = String::from_utf8_lossy(&done.stderr);
        assert!(
            !done.status.success() && told.contains("exarch login"),
            "{words:?}: {told}"
        );
        assert_eq!(here.runs(), Vec::<PathBuf>::new(), "{words:?}");
    }
}

/// A place that refuses, one whose engine cannot start in its `cwd`, and one that never answers.
#[test]
fn a_run_that_does_not_begin_gives_the_message_back() {
    let refuses = ["/bin/sh", "-c", "echo the road is closed >&2; exit 3"];
    let mute = ["/bin/sh", "-c", "exec sleep 6789"];
    for (run, cwd, says) in [
        (&refuses[..], "/", "closed"),
        (&[EXARCH], "/no/such/folder", "submission"),
        (&mute, "/", "stopped"),
    ] {
        let here = Here::new();
        let run: Vec<String> = run.iter().copied().map(str::to_owned).collect();
        declare(here.home.path(), &run, cwd, &here.model);
        let window = here.open(&["--provider", "fake", "--model", "scripted", "--at", "there"]);
        window.shows("fake/scripted");
        window.enter("marmalade");
        window.shows("Reaching");
        if says == "stopped" {
            window.press("jam");
            window.press("\x03");
        }
        window.shows(says);
        assert_eq!(here.logged(), 0, "{says}");
        let left = if says == "stopped" {
            "marmalade\\n\\njam"
        } else {
            "marmalade"
        };
        here.holds(window, left);
        assert_eq!(here.runs(), Vec::<PathBuf>::new(), "{says}");
        assert_eq!(running(&["sleep", "6789"]), []);
    }
}

/// The signal comes while a mute place is waited for, with the window or without one.
#[test]
fn a_signal_ends_a_wait_for_a_place_and_leaves_nothing() {
    let at = ["--provider", "fake", "--model", "scripted", "--at", "there"];
    for signal in [Signal::TERM, Signal::HUP] {
        let here = Here::new();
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
        assert_eq!(here.runs(), Vec::<PathBuf>::new());
        assert_eq!(running(&["sleep", "6798"]), []);
    }
}

/// Its endpoint does not answer, which may pass.
#[test]
fn a_model_that_cannot_be_had_now_stays_chosen() {
    let here = Here::new();
    here.ran();
    let config = here.home.path().join(".config/exarch/config.ral");
    let source = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        source
            .replace("/v1/", "/v2/")
            .replace("127.0.0.1:", "127.0.0.1:1"),
    )
    .unwrap();
    let window = here.open(&[]);
    window.shows("fake/scripted");
    window.enter("marmalade");
    window.shows("list");
    here.holds(window, "marmalade");
    assert_eq!(here.logged(), 1);
}

#[test]
fn a_resumed_run_keeps_its_model_whatever_the_project_has_saved() {
    let here = Here::new();
    let run = here.ran();
    let saved = run.parent().unwrap().join("state.json");
    let another = std::fs::read_to_string(&saved)
        .unwrap()
        .replace("scripted", "another");
    assert!(another.contains("another"));
    let resume = run.to_str().unwrap();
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
