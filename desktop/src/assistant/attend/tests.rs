//! Each test is a real run on the host, a scripted model and real folders: the user's asks go in
//! from the updates that come out.

use super::*;
use crate::assistant::conversation::{Shares, opened_for_test};
use crate::assistant::runtime::{HostRuntime, Runtime};
use crate::product::{House, Product, RuntimeMode, StartOptions};
use crate::test_fixture::{WORKSPACE, workshop};
use crate::wire::{FolderChange, JobId, RequestId};
use exarch::app::{EXARCH, RunLock, Scratch};
use exarch::host::{Hold, Host, LaunchConfig, LaunchEngine};
use exarch::policy::Profile;
use exarch::provider::scripted::{Reply, Script};
use exarch::provider::state::State;
use exarch::provider::{Bureau, Pick, Provider, ToolCall, Toolset, Via};
use ral_core::io::terminal::TerminalState;
use ral_core::own::OwnDir;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;
use tempfile::TempDir;

const HOUSE: House = House {
    host_workspace: |_, shared, scratch| {
        let folders: Vec<_> = (shared.values())
            .map(|s| (s.folder.clone(), s.read_only))
            .collect();
        exarch::policy::for_workspace(Profile::Dangerous, &folders, scratch)
            .map_err(|e| e.to_string())
    },
    host_prompt: |_, _, _, _| Ok("system".into()),
    ..WORKSPACE.house
};
static SOUND: Product = Product {
    house: HOUSE,
    ..WORKSPACE
};
/// Every folder change panics.
static BROKEN: Product = Product {
    house: House {
        host_prompt: |_, _, _, _| panic!("a chore panics"),
        ..HOUSE
    },
    ..WORKSPACE
};

mod random;

type Asker = Sender<Heard>;

/// What a test does with the host before the conversation has it.
type Before = Box<dyn FnOnce(&Host) + Send>;

/// A conversation over the folder at `dir`, on `script`.
fn begin(
    product: &'static Product,
    run: &OwnDir,
    dir: &Path,
    script: Script,
    spare: Vec<Script>,
    before: Before,
) -> Result<(Conversation, Opening), String> {
    let lock = RunLock::try_acquire(run).unwrap();
    let scratch = Arc::new(Scratch::found(EXARCH, run, lock).unwrap());
    let options = StartOptions {
        runtime: RuntimeMode::Host,
        profile: None,
    };
    let tenure = opened_for_test(dir);
    let (grants, cwd) = (product.house.host_workspace)(None, &[].into(), &scratch)?;
    let config = LaunchConfig {
        tools: Toolset::offered(false),
        bureau: Arc::new(Bureau::scripted(spare)),
        ..LaunchConfig::for_test(run)
    };
    let engine = LaunchEngine::home(Arc::clone(&scratch), cwd, grants, TerminalState::default())
        .map_err(|e| e.plain())?;
    let provider = Arc::new(Provider::scripted("test-model", script));
    let recorded = ral_core::protocol::RecordedGrants::default();
    let (host, _) = Host::start(config, "system".into(), engine, provider, recorded, None)
        .map_err(|e| e.to_string())?;
    before(&host);
    let root = host.children()[0];
    let runtime = Runtime::Host(HostRuntime {
        host,
        root,
        scratch,
        product,
        options,
        baseline: ral_core::authority::policy::Baseline::default(),
    });
    let shares = Shares::new(product, options, vec![tenure]);
    let opening = Opening {
        account: "a".into(),
        label: "a".into(),
        model: "m".into(),
        effort: "auto".into(),
        via: None,
    };
    let conversation = Conversation {
        runtime,
        project: run.clone(),
        shares,
    };
    Ok((conversation, opening))
}

struct Play {
    product: &'static Product,
    script: Script,
    /// Those of the models switched to.
    spare: Vec<Script>,
    first: Vec<Ask>,
    before: Before,
}

struct Outcome {
    updates: Vec<Value>,
    log: String,
    end: End,
    /// The model saved in the conversation's project.
    saved: Option<State>,
}

fn play(script: Script) -> Play {
    Play {
        product: &SOUND,
        script,
        spare: Vec::new(),
        first: Vec::new(),
        before: Box::new(|_| {}),
    }
}

impl Play {
    fn asking(mut self, asks: impl IntoIterator<Item = Ask>) -> Self {
        self.first.extend(asks);
        self
    }

    /// To the joined end; `on` sees each update, and may ask.
    fn run(self, tag: &str, mut on: impl FnMut(&Value, &Asker)) -> Outcome {
        let run = OwnDir::for_test(tag).unwrap();
        let shop = workshop(tag);
        std::fs::write(shop.path().join("a.txt"), "one\n").unwrap();
        let (page, heard) = mpsc::channel();
        for ask in self.first {
            page.send(Heard::Ask(ask)).unwrap();
        }
        let mut updates = Vec::new();
        let (dir, own) = (shop.path().to_path_buf(), run.clone());
        let start = move || {
            begin(
                self.product,
                &own,
                &dir,
                self.script,
                self.spare,
                self.before,
            )
        };
        let end = converse(start, &Stop::default(), &page, &heard, |update| {
            let update = serde_json::to_value(update).unwrap();
            on(&update, &page);
            updates.push(update);
        });
        let late = words_in(&heard);
        if !late.is_empty() {
            updates.push(json!({"type": "back", "texts": late, "why": end.why_unsent()}));
        }
        let log = std::fs::read_to_string(run.path().join("record.jsonl")).unwrap_or_default();
        let saved = exarch::provider::state::load(&run);
        Outcome {
            updates,
            log,
            end,
            saved,
        }
    }
}

impl Outcome {
    fn of(&self, kind: &str) -> Vec<&Value> {
        (self.updates.iter())
            .filter(|update| update["type"] == kind)
            .collect()
    }

    /// The updates of these kinds, in order.
    fn kinds(&self, kinds: &[&str]) -> Vec<&str> {
        (self.updates.iter())
            .filter_map(|update| update["type"].as_str())
            .filter(|kind| kinds.contains(kind))
            .collect()
    }

    fn backs(&self) -> Vec<Value> {
        (self.of("back").iter())
            .map(|b| b["texts"].clone())
            .filter(|texts| *texts != json!([]))
            .collect()
    }

    fn whys(&self) -> Vec<&str> {
        (self.of("back").iter())
            .filter_map(|b| b["why"].as_str())
            .collect()
    }

    /// Whether any update says `text`.
    fn says(&self, text: &str) -> bool {
        (self.updates.iter()).any(|update| update.to_string().contains(text))
    }

    /// The first line of the log with `what`, after line `from`.
    fn line(&self, what: &str, from: usize) -> usize {
        (self.log.lines().enumerate().skip(from))
            .find(|(_, line)| line.contains(what))
            .unwrap_or_else(|| panic!("no {what} after line {from} in\n{}", self.log))
            .0
    }

    /// Whether the log shows the user's words `text`.
    fn read(&self, text: &str) -> bool {
        self.log.contains(&format!("\"text\":\"{text}\""))
    }

    /// Of each prompt, whether the agent was told its brief before the next.
    fn told(&self) -> Vec<bool> {
        (self.log.split("\"user_prompt\"").skip(1))
            .map(|after| after.contains("{\"briefed\":{\"text\""))
            .collect()
    }
}

/// The nth change of the run is briefed at this line.
const BRIEF: &str = "{\"briefed\":{\"brief\"";

fn ask(page: &Asker, ask: Ask) {
    let _ = page.send(Heard::Ask(ask));
}

fn say(text: &str) -> Ask {
    Ask::Say(text.into())
}

/// Share `dir`, read-only, as request `number`.
fn add(number: u64, dir: &TempDir) -> Ask {
    let folder = json!({"change": "add", "folder": {"path": dir.path(), "read_only": true}});
    let change: FolderChange = serde_json::from_value(folder).unwrap();
    let request: RequestId = serde_json::from_value(json!(number)).unwrap();
    Ask::Change(request, change)
}

fn switch(model: &str) -> Ask {
    Ask::Model(Pick::of(&Provider::scripted(model, Script::new())))
}

fn switch_via(model: &str, via: &Via) -> Ask {
    let mut pick = Pick::of(&Provider::scripted(model, Script::new()));
    pick.choice.via = Some(via.clone());
    Ask::Model(pick)
}

fn job(update: &Value) -> JobId {
    serde_json::from_value(update["job"].clone()).unwrap()
}

/// A reply that waits until `go` is sent, or dropped.
fn gated(text: &str) -> (Reply, Sender<()>) {
    let (go, wait): (_, Receiver<()>) = mpsc::channel();
    let reply = Reply::text(text).meanwhile(move || {
        let _ = wait.recv();
    });
    (reply, go)
}

fn call(command: &str) -> Reply {
    Reply::tool_calls(vec![ToolCall {
        call_id: "c".into(),
        fn_name: "ral".into(),
        fn_arguments: json!({"command": command, "description": "a call"}),
        thought_signatures: None,
    }])
}

#[test]
fn a_landed_model_switch_is_saved_in_the_project() {
    let mut play = play(Script::new());
    play.spare.push(Script::new());
    let out = play.run("attend-switch", |update, page| {
        match update["type"].as_str().unwrap() {
            // A switch asked before the run has begun is given back.
            "opening" => ask(page, switch_via("other-model", &upstream())),
            "model_changed" => ask(page, Ask::End),
            _ => {}
        }
    });
    let saved = out.saved.map(|state| (state.model, state.via));
    let expected = ("other-model".to_string(), Some(upstream()));
    assert_eq!(saved, Some(expected), "{}", out.log);
}

fn upstream() -> Via {
    Via::parse("deepinfra/fp8").unwrap()
}

#[test]
fn a_change_and_a_message_sent_during_a_job_wait_for_it_in_that_order() {
    let extra = workshop("attend-job-extra");
    let (first, go) = gated("first done");
    let script = Script::new()
        .then(call("return $[5]"))
        .then(first)
        .then(Reply::text("second done"));
    let mut done = 0;
    let out = play(script)
        .asking([say("before")])
        .run("attend-job", |update, page| {
            match update["type"].as_str().unwrap() {
                "job_began" if done == 0 => {
                    ask(page, add(1, &extra));
                    ask(page, say("after"));
                }
                "queue" if update["messages"] == json!(["after"]) => {
                    let _ = go.send(());
                }
                "job_done" => {
                    done += 1;
                    if done == 2 {
                        ask(page, Ask::End);
                    }
                }
                _ => {}
            }
        });
    assert_eq!(
        out.kinds(&["job_began", "job_done", "folder_changed"]),
        [
            "job_began",
            "job_done",
            "folder_changed",
            "job_began",
            "job_done"
        ]
    );
    let settled = out.line("job_settled", 0);
    let briefed = out.line(BRIEF, settled);
    assert!(briefed < out.line("\"text\":\"after\"", 0));
    let told = out.log.lines().nth(briefed);
    assert!(told.is_some_and(|line| line.contains("\"read_only\":true")));
    assert_eq!(out.told(), [true, true]);
    assert_eq!(out.end, End::Wished);
}

#[test]
fn a_change_and_a_message_sent_during_the_start_are_made_and_read_in_that_order() {
    let extra = workshop("attend-early-extra");
    let asks = [add(1, &extra), say("after")];
    let out = play(Script::new().then(Reply::text("done")))
        .asking(asks)
        .run("attend-early", |update, page| {
            if update["type"] == "job_done" {
                ask(page, Ask::End);
            }
        });
    assert_eq!(
        out.kinds(&["folder_changed", "job_began"]),
        ["folder_changed", "job_began"]
    );
    let change = out.line(BRIEF, out.line(BRIEF, 0) + 1);
    assert!(change < out.line("\"text\":\"after\"", 0));
}

#[test]
fn words_taken_back_during_the_start_never_run_and_the_rest_make_one_prompt() {
    let asks = [say("a"), say("b"), Ask::Recall, say("c"), say("d")];
    let out = play(Script::new().then(Reply::text("one")))
        .asking(asks)
        .run("attend-edit", |update, page| {
            if update["type"] == "job_done" {
                ask(page, Ask::End);
            }
        });
    assert_eq!(out.backs(), [json!(["a", "b"])]);
    assert!(!out.read("a") && out.read("c\\nd"), "{}", out.log);
}

/// The composer puts each `Back` ahead of the last, so the newer words come first.
#[test]
fn a_stop_takes_back_what_the_run_holds_and_what_waits_here() {
    let extra = workshop("attend-stop-extra");
    let (first, go) = gated("one");
    let script = Script::new().then(first).then(Reply::text("two"));
    let out = play(script)
        .asking([say("go")])
        .run("attend-stop", |update, page| {
            match update["type"].as_str().unwrap() {
                "job_began" => {
                    ask(page, say("x"));
                    ask(page, add(1, &extra));
                    ask(page, say("y"));
                }
                "queue" if update["messages"] == json!(["x", "y"]) => {
                    ask(page, Ask::Stop(serde_json::from_value(json!(4)).unwrap()));
                }
                "back" if update["texts"] == json!(["x"]) => {
                    let _ = go.send(());
                }
                "folder_changed" => ask(page, Ask::End),
                _ => {}
            }
        });
    assert_eq!(
        out.backs(),
        [json!(["y"]), json!(["x"])],
        "{:?}",
        out.updates
    );
    assert!(!out.read("y"));
    assert_eq!(out.of("folder_changed").len(), 1, "the order stays");
}

#[test]
fn a_stop_for_a_job_that_is_over_does_nothing() {
    let (second, go) = gated("two");
    let script = Script::new()
        .then(Reply::text("one"))
        .then(second)
        .then(Reply::text("three"));
    let (mut old, mut done, mut read) = (None, 0, false);
    let out = play(script)
        .asking([say("first")])
        .run("attend-old-stop", |update, page| {
            match update["type"].as_str().unwrap() {
                "job_began" if old.is_none() => old = Some(job(update)),
                "job_began" if done == 1 => {
                    ask(page, say("kept"));
                    ask(page, Ask::Stop(old.unwrap()));
                }
                "queue" if update["messages"] == json!(["kept"]) => {
                    let _ = go.send(());
                }
                // "kept" joins the second job, or makes a third.
                "events" => read |= update.to_string().contains(r#""text":"kept""#),
                "job_done" => {
                    done += 1;
                    if done == 1 {
                        ask(page, say("second"));
                    } else if read {
                        ask(page, Ask::End);
                    }
                }
                _ => {}
            }
        });
    assert_eq!(out.backs(), Vec::<Value>::new());
    assert!(out.read("kept"));
}

#[test]
fn a_rewind_is_made_with_the_words_behind_it_refused_and_the_brief_told_again() {
    let script = Script::new()
        .then(Reply::text("one"))
        .then(Reply::text("two"))
        .then(Reply::text("three"));
    let mut done = 0;
    let out = play(script)
        .asking([say("first")])
        .run("attend-rewind", |update, page| {
            match update["type"].as_str().unwrap() {
                "job_done" => {
                    done += 1;
                    match done {
                        1 => ask(page, say("second")),
                        2 => {
                            ask(page, Ask::Rewind(1));
                            ask(page, say("behind"));
                        }
                        _ => ask(page, Ask::End),
                    }
                }
                "events" if update.to_string().contains("\"rewound\"") => {
                    ask(page, say("third"));
                }
                _ => {}
            }
        });
    assert_eq!(out.backs(), [json!(["behind"])]);
    assert!(out.whys()[0].contains("being rewound"));
    assert_eq!(out.told(), [true, false, true]);
}

#[test]
fn a_rewind_the_agent_cannot_make_leaves_the_conversation_going() {
    let script = Script::new()
        .then(Reply::text("one"))
        .then(Reply::text("two"));
    let mut done = 0;
    let mut sent = false;
    let out = play(script)
        .asking([say("first")])
        .run("attend-far", |update, page| {
            match update["type"].as_str().unwrap() {
                "job_done" => {
                    done += 1;
                    if done == 1 {
                        ask(page, Ask::Rewind(99));
                    } else {
                        ask(page, Ask::End);
                    }
                }
                "events" if !sent && update.to_string().contains("\"error\"") => {
                    sent = true;
                    ask(page, say("second"));
                }
                _ => {}
            }
        });
    assert_eq!(done, 2);
    assert!(!out.says("\"rewound\""));
}

#[test]
fn a_rewind_is_refused_while_the_agent_works_and_while_a_message_waits() {
    let (first, go) = gated("one");
    let script = Script::new().then(first).then(Reply::text("two"));
    let out = play(script)
        .asking([say("go")])
        .run("attend-busy", |update, page| {
            match update["type"].as_str().unwrap() {
                "job_began" => {
                    ask(page, Ask::Rewind(1));
                    ask(page, say("x"));
                    ask(page, Ask::Rewind(1));
                }
                "queue" if update["messages"] == json!(["x"]) => {
                    let _ = go.send(());
                }
                // "x" joins the job.
                "job_done" => ask(page, Ask::End),
                _ => {}
            }
        });
    let whys = out.whys();
    assert!(whys[0].contains("still working"), "{whys:?}");
    assert!(whys[1].contains("waiting to be sent"), "{whys:?}");
    assert!(!out.says("\"rewound\""));
}

#[test]
fn a_rewind_behind_a_change_stays_behind_it() {
    let extra = workshop("attend-behind-extra");
    let script = Script::new().then(Reply::text("one"));
    let out = play(script)
        .asking([say("first")])
        .run("attend-behind", |update, page| {
            match update["type"].as_str().unwrap() {
                "job_done" => {
                    ask(page, add(1, &extra));
                    ask(page, Ask::Rewind(1));
                }
                "events" if update.to_string().contains("\"rewound\"") => ask(page, Ask::End),
                _ => {}
            }
        });
    let change = out.line(BRIEF, out.line(BRIEF, 0) + 1);
    assert!(change < out.line("\"rewound\"", 0), "{}", out.log);
}

/// More lines than a batch of news holds, and words that may come as a job ends.
#[test]
fn every_job_is_settled_before_the_next_begins() {
    let long = "a line\n".repeat(400);
    let script = (0..5).fold(Script::new(), |script, _| script.then(Reply::text(&long)));
    let (mut done, mut sent) = (0, false);
    let out = play(script)
        .asking([say("one")])
        .run("attend-long", |update, page| {
            match update["type"].as_str().unwrap() {
                "events" if !sent && update.to_string().contains("a line") => {
                    sent = true;
                    ask(page, say("next"));
                }
                "job_done" => {
                    done += 1;
                    ask(page, if done < 3 { say("again") } else { Ask::End });
                }
                _ => {}
            }
        });
    let kinds = out.kinds(&["job_began", "job_done"]);
    assert!(kinds.len() >= 6, "{kinds:?}");
    assert!(
        kinds.chunks(2).all(|two| two == ["job_began", "job_done"]),
        "{kinds:?}"
    );
}

#[test]
fn a_change_that_finds_the_run_held_is_asked_again() {
    let extra = workshop("attend-held-extra");
    let (to, held) = mpsc::channel::<Hold>();
    let mut play = play(Script::new()).asking([add(1, &extra)]);
    play.before = Box::new(move |host| to.send(host.try_hold().expect("an idle run")).unwrap());
    let lets_go = thread::spawn(move || {
        let hold = held.recv().unwrap();
        // Long enough for several tries, of which no update tells.
        thread::sleep(Duration::from_millis(350));
        drop(hold);
    });
    let out = play.run("attend-held", |update, page| {
        if update["type"] == "folder_changed" {
            ask(page, Ask::End);
        }
    });
    lets_go.join().unwrap();
    assert_eq!(out.of("folder_changed")[0]["outcome"]["outcome"], "added");
}

#[test]
fn an_end_during_the_start_gives_the_words_back_and_ends_the_run() {
    let out = play(Script::new())
        .asking([say("a"), Ask::End, say("b")])
        .run("attend-early-end", |_, _| {});
    assert_eq!(out.backs(), [json!(["a"]), json!(["b"])]);
    assert_eq!(out.of("opening"), Vec::<&Value>::new());
    assert_eq!(out.end, End::Wished);
}

#[test]
fn a_start_that_fails_says_why_and_one_that_was_stopped_says_nothing() {
    let failing = |stopped: bool| {
        let (page, heard) = mpsc::channel();
        page.send(Heard::Ask(say("a"))).unwrap();
        let stop = Stop::default();
        if stopped {
            stop.stop();
        }
        let mut updates = Vec::new();
        let start = || Err("no machine".to_string());
        let end = converse(start, &stop, &page, &heard, |update| {
            updates.push(serde_json::to_value(update).unwrap());
        });
        let log = String::new();
        Outcome {
            updates,
            log,
            end,
            saved: None,
        }
    };
    let failed = failing(false);
    assert!(failed.says("no machine"));
    assert_eq!(
        (failed.end, failed.backs()),
        (End::Failed, vec![json!(["a"])])
    );
    let stopped = failing(true);
    assert!(!stopped.says("no machine"));
    assert_eq!(stopped.end, End::Wished);
}

/// The words that a Stop or an Edit takes back come though the conversation is being ended.
#[test]
fn words_on_their_way_back_come_before_the_end() {
    let (first, go) = gated("one");
    let out =
        play(Script::new().then(first))
            .asking([say("go")])
            .run("attend-back", |update, page| {
                match update["type"].as_str().unwrap() {
                    "job_began" => ask(page, say("x")),
                    "queue" if update["messages"] == json!(["x"]) => {
                        ask(page, Ask::Recall);
                        ask(page, Ask::End);
                        let _ = go.send(());
                    }
                    _ => {}
                }
            });
    // Back, unless the agent had read it first; and then that is shown.
    let read = out.says(r#""type":"human","text":"x""#);
    assert_eq!(
        out.backs().len() + usize::from(read),
        1,
        "{:?}",
        out.updates
    );
    assert_eq!(out.of("queue").last().unwrap()["messages"], json!([]));
}

#[test]
fn a_panic_in_a_chore_ends_the_conversation_and_lists_the_folders_left() {
    let extra = workshop("attend-chore-extra");
    let mut play = play(Script::new()).asking([add(1, &extra), say("after")]);
    play.product = &BROKEN;
    let out = play.run("attend-chore", |_, _| {});
    assert!(out.says("host stopped unexpectedly"), "{:?}", out.updates);
    let folders = out.of("folders");
    let left = folders.last().unwrap()["tenures"].as_array().unwrap();
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(out.backs(), [json!(["after"])]);
    assert_eq!(out.end, End::Failed);
}

#[test]
fn a_panic_on_the_page_s_side_ends_the_run_and_gives_the_words_back() {
    let mut once = true;
    let out = play(Script::new())
        .asking([say("kept")])
        .run("attend-page", |update, _| {
            assert!(
                update["type"] != "opening" || !std::mem::take(&mut once),
                "the page panics"
            );
        });
    assert_eq!(out.backs(), [json!(["kept"])]);
    assert!(out.says("driver stopped unexpectedly"));
    assert_eq!(out.end, End::Failed);
}

#[test]
fn a_job_whose_settlement_is_not_certified_is_not_done_and_says_so() {
    let (to, breaker) = mpsc::channel::<Box<dyn Fn() + Send>>();
    let reply = Reply::text("one").meanwhile(move || breaker.recv().unwrap()());
    let mut play = play(Script::new().then(reply)).asking([say("go")]);
    play.before = Box::new(move |host| to.send(Box::new(host.sync_breaker())).unwrap());
    let out = play.run("attend-unsynced", |update, page| {
        if update.to_string().contains("saved safely") {
            ask(page, say("late"));
        }
    });
    assert_eq!(out.backs(), [json!(["late"])]);
    assert!(out.whys()[0].contains("not sent"));
    assert!(out.says("saved safely"), "{:?}", out.updates);
    assert_eq!(out.of("job_done"), Vec::<&Value>::new());
    assert_eq!(out.end, End::Failed);
}

/// The sync that fails is the withdrawal's or one before it, and then nothing was taken back.
#[test]
fn words_taken_back_as_a_sync_fails_come_back_once_and_say_if_they_are_unsure() {
    let (to, breaker) = mpsc::channel::<Box<dyn Fn() + Send>>();
    let (first, go) = gated("one");
    let mut play = play(Script::new().then(first)).asking([say("go")]);
    play.before = Box::new(move |host| to.send(Box::new(host.sync_breaker())).unwrap());
    let mut go = Some(go);
    let out = play.run("attend-unsure", |update, page| {
        let queue = &update["messages"];
        if update["type"] == "job_began" {
            ask(page, say("x"));
        } else if *queue == json!(["x"]) {
            breaker.recv().unwrap()();
            ask(page, Ask::Recall);
            // The run hears of the failure once its model has answered.
            drop(go.take());
        }
    });
    if out.read("x") && out.says(r#""type":"human","text":"x""#) {
        return;
    }
    assert_eq!(out.backs(), [json!(["x"])], "{:?}", out.updates);
    let unsure = (out.whys().iter()).any(|why| why.contains("cannot be confirmed"));
    assert_eq!(unsure, out.log.contains("\"withdrawn\""), "{}", out.log);
    assert_eq!(out.end, End::Failed);
}
