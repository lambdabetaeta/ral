//! Each test is a real exarchate on the host, a scripted model and real folders: the user's asks go in
//! from the updates that come out.

use super::*;
use crate::test_fixture::{WORKSPACE, pictures, workshop};
use exarch::app::{EXARCH, Scratch};
use exarch::folders::{Folder, HostShells, Shares, ShellBackend};
use exarch::host::{Host, LaunchConfig, LaunchEngine, Stage};
use exarch::policy::{Profile, for_workspace};
use exarch::product::{EXARCH_PRODUCT, Product, Workspace};
use exarch::provider::scripted::{Reply, Script};
use exarch::provider::state::State;
use exarch::provider::{Provider, ProviderSource, ToolCall, Toolset, Tuning, UpstreamList};
use exarch::record::AgentCommand;
use exarch::vm::{Mounts, SharedFolder};
use exarch::window::{scripted, scripted_elsewhere};
use ral_core::authority::policy::Baseline;
use ral_core::io::terminal::TerminalState;
use ral_core::own::OwnDir;
use ral_core::test_helper::eventually;
use serde_json::{Value, json};
use std::cell::OnceCell;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tempfile::TempDir;
use vm_manager::{StopEvidence, UnmountError, WithdrawalProof};

/// Every folder change panics.
static BROKEN: Product = Product {
    prompt: |_| panic!("a change panics"),
    ..EXARCH_PRODUCT
};

mod random;

type Asker = Sender<InboxMessage>;

/// Test setup that runs before the conversation takes over the host.
type HostSetup = Box<dyn FnOnce(&Host) + Send>;

struct Scenario {
    product: &'static Product,
    script: Script,
    /// Those of the models switched to.
    spare: Vec<Script>,
    first: Vec<Request>,
    before: HostSetup,
    /// Said before the window comes, which is once the log has the second.
    past: Option<(&'static str, &'static str)>,
    /// The machine that has the folders, though the shell is here.
    mounts: Option<Mounts>,
    far: Option<Far>,
}

/// As if at the place "box": the link is cut after the `last` line.
struct Far {
    last: Box<dyn FnMut(&str) -> bool + Send>,
    /// What the window says.
    said: Arc<Mutex<Vec<u8>>>,
}

impl Far {
    fn until(last: impl FnMut(&str) -> bool + Send + 'static) -> (Self, Arc<Mutex<Vec<u8>>>) {
        let said = Arc::default();
        let far = Self {
            last: Box::new(last),
            said: Arc::clone(&said),
        };
        (far, said)
    }
}

struct Outcome {
    updates: Vec<Value>,
    log: String,
    end: End,
    /// The model saved in the conversation's project.
    saved: Option<State>,
}

fn scenario(script: Script) -> Scenario {
    Scenario {
        product: &EXARCH_PRODUCT,
        script,
        spare: Vec::new(),
        first: Vec::new(),
        before: Box::new(|_| {}),
        past: None,
        mounts: None,
        far: None,
    }
}

impl Scenario {
    /// The exarchate over the folder at `dir`; `held` is told where its scratch is,
    /// and is kept until this thread ends.
    fn start(
        self,
        exarchate: &OwnDir,
        dir: &Path,
        held: &Sender<PathBuf>,
    ) -> Result<(Host, OwnDir), String> {
        let scratch = Arc::new(Scratch::for_test(EXARCH, "attend").unwrap());
        // The scratch lies in a folder of its own, which its drop removes.
        held.send(scratch.path().parent().unwrap().to_path_buf())
            .unwrap();
        thread_local!(static ENDS: OnceCell<Sender<PathBuf>> = const { OnceCell::new() });
        ENDS.with(|ends| ends.set(held.clone())).unwrap();
        let workspace: Workspace = |_, folders, scratch, config| {
            for_workspace(Profile::Dangerous, folders, scratch, config).map_err(|e| e.plain())
        };
        let (grants, cwd) = workspace(Profile::Reasonable, &[], &scratch, &[])?;
        let here = ShellBackend::Here(HostShells {
            workspace,
            scratch: Arc::clone(&scratch),
            baseline: Baseline::default(),
        });
        let place = self.mounts.map_or(here, ShellBackend::Machine);
        let shares = Shares::new(
            self.product,
            Profile::Reasonable,
            place,
            vec![],
            vec![SharedFolder::for_test(dir)],
        );
        let mut config = LaunchConfig::for_test(exarchate);
        config.tools = Toolset::offered(false);
        config.fuel = 1;
        config.provider_source = Arc::new(ProviderSource::scripted(self.spare));
        config.folder_host = Some(Mutex::new(Box::new(shares)));
        let engine = LaunchEngine::home(scratch, cwd, grants, TerminalState::default())
            .map_err(|e| e.plain())?;
        let provider = Arc::new(Provider::scripted("test-model", self.script));
        let recorded = ral_core::protocol::RecordedGrants::default();
        let stage = self.past.map(|(words, _)| Stage::Prompt(words.into()));
        let (host, _) = Host::start(config, "system".into(), engine, provider, recorded, stage)
            .map_err(|e| e.to_string())?;
        if let Some((_, there)) = self.past {
            let log = exarchate.path().join("record.jsonl");
            let has = || {
                std::fs::read_to_string(&log)
                    .is_ok_and(|log| log.contains(there))
                    .then_some(())
            };
            eventually(Duration::from_secs(10), has).unwrap();
        }
        (self.before)(&host);
        Ok((host, exarchate.clone()))
    }

    fn asking(mut self, asks: impl IntoIterator<Item = Request>) -> Self {
        self.first.extend(asks);
        self
    }

    /// To the end; `on` sees each update, and may ask.
    fn run(mut self, tag: &str, on: impl FnMut(&Value, &Asker)) -> Outcome {
        let exarchate = OwnDir::for_test(tag).unwrap();
        let shop = workshop(tag);
        std::fs::write(shop.path().join("a.txt"), "one\n").unwrap();
        let first = std::mem::take(&mut self.first);
        let far = self.far.take();
        let (dir, own) = (shop.path().to_path_buf(), exarchate.clone());
        let (to, held) = mpsc::channel();
        let out = hear(
            &exarchate,
            first,
            far,
            move || self.start(&own, &dir, &to),
            on,
        );
        // One that is left still writes in the folder, which goes now.
        let scratch = held.recv().unwrap();
        let ended = held.recv_timeout(Duration::from_secs(10));
        assert_eq!(
            ended,
            Err(RecvTimeoutError::Disconnected),
            "the exarchate ends"
        );
        // An engine's thread may be the last to let it go.
        let gone = || (!scratch.exists()).then_some(());
        eventually(Duration::from_secs(10), gone).expect("the scratch is removed");
        out
    }
}

/// Open a conversation on the exarchate returned by `start`.
fn hear(
    exarchate: &OwnDir,
    first: Vec<Request>,
    far: Option<Far>,
    start: impl FnOnce() -> Result<(Host, OwnDir), String> + Send + 'static,
    mut on: impl FnMut(&Value, &Asker),
) -> Outcome {
    let (page, heard) = mpsc::channel();
    for ask in first {
        page.send(InboxMessage::Request(ask)).unwrap();
    }
    let mut updates = Vec::new();
    let news = page.clone();
    let notify = move || drop(news.send(InboxMessage::WindowEvent));
    let (opening, location) = match far {
        Some(far) => {
            let run = ral_core::path::basename(exarchate.path().to_str().unwrap()).to_owned();
            let place = "box".into();
            let opening = scripted_elsewhere(start, notify, far.last, far.said);
            (opening, Location::Elsewhere { place, run })
        }
        None => (scripted(start, notify), Location::Here(RuntimeMode::Host)),
    };
    let opening = opening.map_err(|why| why.to_string());
    let begin = || opening;
    let end = converse(begin, &WORKSPACE, location, &heard, |update| {
        let update = serde_json::to_value(update).unwrap();
        on(&update, &page);
        updates.push(update);
    });
    let late = words_in(&heard);
    if !late.is_empty() {
        updates.push(json!({"type": "back", "messages": late, "why": end.why_unsent()}));
    }
    let mut log =
        std::fs::read_to_string(exarchate.path().join("record.jsonl")).unwrap_or_default();
    // One that is left may still write.
    log.truncate(log.rfind('\n').map_or(0, |end| end + 1));
    let saved = exarch::provider::state::load(exarchate);
    Outcome {
        updates,
        log,
        end,
        saved,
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

    fn logged(&self, word: &str) -> bool {
        (self.log.lines()).any(|line| {
            line.contains("\"posted\"") && line.contains(&format!("\"text\":\"{word}\""))
        })
    }

    /// `word` waits in the log, to be read when that is opened again, or came back, and not both.
    fn waits_or_is_back(&self, word: &str) {
        let back = if self.logged(word) {
            vec![]
        } else {
            vec![json!([word])]
        };
        assert_eq!(self.backs(), back, "{:?}\n{}", self.updates, self.log);
    }

    /// The words of each that came back.
    fn backs(&self) -> Vec<Value> {
        (self.of("back").iter())
            .map(|b| b["messages"].as_array().unwrap())
            .filter(|messages| !messages.is_empty())
            .map(|messages| messages.iter().map(|m| m["text"].clone()).collect())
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

    /// The line by which the agent read the user's words `text`.
    fn reading(&self, text: &str) -> Option<usize> {
        let text = format!("\"text\":\"{text}\"");
        (self.log.lines()).position(|line| {
            line.contains(&text)
                && (line.contains("\"user_prompt\"") || line.contains("\"steering\""))
        })
    }

    fn read(&self, text: &str) -> bool {
        self.reading(text).is_some()
    }

    /// Of each prompt, whether the agent was told its brief before the next.
    fn told(&self) -> Vec<bool> {
        (self.log.split("\"user_prompt\"").skip(1))
            .map(|after| after.contains("{\"briefed\":{\"text\""))
            .collect()
    }
}

/// The nth change of the exarchate is briefed at this line.
const BRIEF: &str = "{\"briefed\":{\"brief\"";

fn ask(page: &Asker, ask: Request) {
    let _ = page.send(InboxMessage::Request(ask));
}

fn send(text: &str) -> Request {
    Request::Send(text.into())
}

/// Share `dir`, read-only, as request `number`.
fn add(number: u64, dir: &TempDir) -> Request {
    // As the chooser gives it.
    let path = Folder::admit(dir.path()).unwrap();
    let path = path.root().as_path();
    let folder = json!({"change": "add", "folder": {"path": path, "read_only": true}});
    let change: FolderChange = serde_json::from_value(folder).unwrap();
    let request: FolderRequestId = serde_json::from_value(json!(number)).unwrap();
    Request::Change(request, change)
}

/// Take back the folder that the conversation began with, as request `number`.
fn take_back(number: u64) -> Request {
    let change = json!({"change": "withdraw", "folder": 0, "survivors": "spare"});
    let change: FolderChange = serde_json::from_value(change).unwrap();
    Request::Change(serde_json::from_value(json!(number)).unwrap(), change)
}

fn switch(model: &str) -> Request {
    Request::Model(named(model, None))
}

fn switch_via(model: &str, via: &UpstreamList) -> Request {
    Request::Model(named(model, Some(via.clone())))
}

/// `model` on the scripted account.
fn named(model: &str, via: Option<UpstreamList>) -> PickByName {
    PickByName {
        account: "scripted".into(),
        model: model.into(),
        via,
        tuning: Tuning::default(),
    }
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
fn what_comes_back_has_its_pictures() {
    let message = UserMessage {
        text: "look".into(),
        pictures: pictures().to_vec(),
    };
    let sent = [json!(message), json!({"text": "too"})];
    let out = scenario(Script::new())
        .asking([Request::End, Request::Send(message), send("too")])
        .run("attend-pictures", |_, _| {});
    let back = out.of("back");
    let back = back.iter().flat_map(|b| b["messages"].as_array().unwrap());
    assert_eq!(back.cloned().collect::<Vec<_>>(), sent);
}

#[test]
fn a_landed_model_switch_is_saved_in_the_project() {
    let mut scenario = scenario(Script::new());
    scenario.spare.push(Script::new());
    let out = scenario.run("attend-switch", |update, page| {
        match update["type"].as_str().unwrap() {
            // A switch asked before the exarchate has begun is given back.
            "opening" => ask(page, switch_via("other-model", &upstream())),
            "model_changed" => ask(page, Request::End),
            _ => {}
        }
    });
    let saved = out.saved.map(|state| (state.model, state.via));
    let expected = ("other-model".to_string(), Some(upstream()));
    assert_eq!(saved, Some(expected), "{}", out.log);
}

#[test]
fn a_past_is_only_drawn_and_then_comes_what_there_is_now() {
    let mut scenario = scenario(
        Script::new()
            .then(Reply::text("one"))
            .then(Reply::text("two")),
    )
    .asking([send("second")]);
    scenario.past = Some(("first", "job_settled"));
    let out = scenario.run("attend-past", |update, page| {
        if update["type"] == "job_done" {
            ask(page, Request::End);
        }
    });
    assert_eq!(
        out.kinds(&["opening", "folders", "job_began", "job_done"]),
        ["opening", "folders", "job_began", "job_done"]
    );
    let opening = (out.updates.iter()).position(|update| update["type"] == "opening");
    let mut before = out.updates[..opening.unwrap()].to_vec();
    before.retain(|update| update["type"] == "blocks");
    let before = json!(before).to_string();
    assert!(before.contains("first") && before.contains("one") && !before.contains("second"));
    assert_eq!(out.of("folders")[0]["folders"].as_array().unwrap().len(), 1);
    assert!(out.read("second"));
}

#[test]
fn a_past_shows_what_a_closed_helper_changed() {
    let start = "exarch-agents `start [prompt: 'go', name: 'scout', type: `amnemon, \
                 grant: `inherit, model: `inherit]\n\
                 let _ = exarch-agents `await 'scout'\n\
                 exarch-agents `dismiss 'scout'";
    // The first agent waits in its call, so the second is the helper's.
    let change = "to-string 'two' > 'b.txt'\nexarch-agents `reply 'done'";
    let script = Script::new()
        .then(call(start))
        .then(call(change))
        .then(Reply::text("over"));
    let mut scenario = scenario(script);
    scenario.past = Some(("go", "\"over\""));
    let out = scenario.run("attend-helper", |update, page| {
        if update["type"] == "opening" {
            ask(page, Request::End);
        }
    });
    let _ = out.line("\"dismiss\"", 0);
    let mut blocks =
        (out.of("blocks").into_iter()).flat_map(|update| update["blocks"].as_array().unwrap());
    assert!(blocks.any(|at| at[1]["kind"] == "card" && at.to_string().contains("b.txt")));
}

#[test]
fn a_job_at_work_when_the_window_comes_is_told_and_can_be_stopped() {
    let (first, go) = gated("one");
    let mut scenario = scenario(Script::new().then(first));
    scenario.past = Some(("first", "job_opened"));
    let out = scenario.run("attend-at-work", |update, page| {
        match update["type"].as_str().unwrap() {
            "job_began" => {
                ask(page, Request::Stop(job(update)));
                let _ = go.send(());
            }
            "job_done" => ask(page, Request::End),
            _ => {}
        }
    });
    assert_eq!(
        out.kinds(&["opening", "job_began", "job_done"]),
        ["opening", "job_began", "job_done"]
    );
    assert_eq!(out.end, End::ByUser);
}

fn upstream() -> UpstreamList {
    UpstreamList::parse("deepinfra/fp8").unwrap()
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
    let out = scenario(script)
        .asking([send("before")])
        .run("attend-job", |update, page| {
            match update["type"].as_str().unwrap() {
                "job_began" if done == 0 => {
                    ask(page, add(1, &extra));
                    ask(page, send("after"));
                }
                "queue" if update["messages"] == json!(["after"]) => {
                    let _ = go.send(());
                }
                "job_done" => {
                    done += 1;
                    if done == 2 {
                        ask(page, Request::End);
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
    assert!(Some(briefed) < out.reading("after"));
    let told = out.log.lines().nth(briefed);
    assert!(told.is_some_and(|line| line.contains("\"read_only\":true")));
    assert_eq!(out.told(), [true, true]);
    assert_eq!(out.end, End::ByUser);
}

#[test]
fn a_change_and_a_message_sent_during_the_start_are_made_and_read_in_that_order() {
    let extra = workshop("attend-early-extra");
    let asks = [add(1, &extra), send("after")];
    let out = scenario(Script::new().then(Reply::text("done")))
        .asking(asks)
        .run("attend-early", |update, page| {
            if update["type"] == "job_done" {
                ask(page, Request::End);
            }
        });
    assert_eq!(
        out.kinds(&["folder_changed", "job_began"]),
        ["folder_changed", "job_began"]
    );
    let change = out.line(BRIEF, out.line(BRIEF, 0) + 1);
    assert!(Some(change) < out.reading("after"));
}

#[test]
fn words_taken_back_during_the_start_never_run_and_the_rest_make_one_prompt() {
    let asks = [send("a"), send("b"), Request::Recall, send("c"), send("d")];
    let out = scenario(Script::new().then(Reply::text("one")))
        .asking(asks)
        .run("attend-edit", |update, page| {
            if update["type"] == "job_done" {
                ask(page, Request::End);
            }
        });
    assert_eq!(out.backs(), [json!(["a", "b"])]);
    assert!(!out.read("a") && out.read("c\\nd"), "{}", out.log);
}

#[test]
fn a_stop_takes_back_the_words_and_leaves_the_change() {
    let extra = workshop("attend-stop-extra");
    let (first, go) = gated("one");
    let script = Script::new().then(first).then(Reply::text("two"));
    let out = scenario(script)
        .asking([send("go")])
        .run("attend-stop", |update, page| {
            match update["type"].as_str().unwrap() {
                "job_began" => {
                    ask(page, send("x"));
                    ask(page, add(1, &extra));
                    ask(page, send("y"));
                }
                "queue" if update["messages"] == json!(["x", "y"]) => {
                    ask(
                        page,
                        Request::Stop(serde_json::from_value(json!(4)).unwrap()),
                    );
                }
                "back" => {
                    let _ = go.send(());
                }
                "folder_changed" => ask(page, Request::End),
                _ => {}
            }
        });
    assert_eq!(out.backs(), [json!(["x", "y"])], "{:?}", out.updates);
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
    let out = scenario(script)
        .asking([send("first")])
        .run("attend-old-stop", |update, page| {
            match update["type"].as_str().unwrap() {
                "job_began" if old.is_none() => old = Some(job(update)),
                "job_began" if done == 1 => {
                    ask(page, send("kept"));
                    ask(page, Request::Stop(old.unwrap()));
                }
                "queue" if update["messages"] == json!(["kept"]) => {
                    let _ = go.send(());
                }
                // "kept" joins the second job, or makes a third.
                "blocks" => read |= update.to_string().contains(r#""text":"kept""#),
                "job_done" => {
                    done += 1;
                    if done == 1 {
                        ask(page, send("second"));
                    } else if read {
                        ask(page, Request::End);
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
    let out = scenario(script)
        .asking([send("first")])
        .run("attend-rewind", |update, page| {
            match update["type"].as_str().unwrap() {
                "job_done" => {
                    done += 1;
                    match done {
                        1 => ask(page, send("second")),
                        2 => {
                            ask(page, Request::Rewind(1));
                            ask(page, send("behind"));
                        }
                        _ => ask(page, Request::End),
                    }
                }
                "blocks" if update.to_string().contains("\"rewind\"") => {
                    ask(page, send("third"));
                }
                _ => {}
            }
        });
    assert_eq!(out.backs(), [json!(["behind"]), json!(["first"])]);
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
    let out =
        scenario(script)
            .asking([send("first")])
            .run("attend-far", |update, page| {
                match update["type"].as_str().unwrap() {
                    "job_done" => {
                        done += 1;
                        if done == 1 {
                            ask(page, Request::Rewind(99));
                        } else {
                            ask(page, Request::End);
                        }
                    }
                    "blocks" if !sent && update.to_string().contains("\"error\"") => {
                        sent = true;
                        ask(page, send("second"));
                    }
                    _ => {}
                }
            });
    assert_eq!(done, 2);
    assert!(!out.says("\"rewind\""));
}

#[test]
fn a_rewind_is_refused_while_the_agent_works_and_while_a_message_waits() {
    let (first, go) = gated("one");
    let script = Script::new().then(first).then(Reply::text("two"));
    let out = scenario(script)
        .asking([send("go")])
        .run("attend-busy", |update, page| {
            match update["type"].as_str().unwrap() {
                "job_began" => {
                    ask(page, Request::Rewind(1));
                    ask(page, send("x"));
                    ask(page, Request::Rewind(1));
                }
                "queue" if update["messages"] == json!(["x"]) => {
                    let _ = go.send(());
                }
                // "x" joins the job.
                "job_done" => ask(page, Request::End),
                _ => {}
            }
        });
    let whys = out.whys();
    assert!(whys[0].contains("still working"), "{whys:?}");
    assert!(whys[1].contains("waiting to be sent"), "{whys:?}");
    assert!(!out.says("\"rewind\""));
}

#[test]
fn a_rewind_behind_a_change_stays_behind_it() {
    let extra = workshop("attend-behind-extra");
    let script = Script::new().then(Reply::text("one"));
    let out = scenario(script)
        .asking([send("first")])
        .run("attend-behind", |update, page| {
            match update["type"].as_str().unwrap() {
                "job_done" => {
                    ask(page, add(1, &extra));
                    ask(page, Request::Rewind(1));
                }
                "blocks" if update.to_string().contains("\"rewind\"") => {
                    ask(page, Request::End);
                }
                _ => {}
            }
        });
    let change = out.line(BRIEF, out.line(BRIEF, 0) + 1);
    assert!(change < out.line("\"rewound\"", 0), "{}", out.log);
}

/// More lines than a batch of news holds, and words that may come as a job ends. The agent takes
/// what waits without the page, so the end may cut short a job begun; `Ended` settles that one.
#[test]
fn every_job_is_settled_before_the_next_begins() {
    let long = "a line\n".repeat(400);
    let script = (0..5).fold(Script::new(), |script, _| script.then(Reply::text(&long)));
    let (mut done, mut sent) = (0, false);
    let out =
        scenario(script)
            .asking([send("one")])
            .run("attend-long", |update, page| {
                match update["type"].as_str().unwrap() {
                    "blocks" if !sent && update.to_string().contains("a line") => {
                        sent = true;
                        ask(page, send("next"));
                    }
                    "job_done" => {
                        done += 1;
                        ask(
                            page,
                            if done < 3 {
                                send("again")
                            } else {
                                Request::End
                            },
                        );
                    }
                    _ => {}
                }
            });
    let kinds = out.kinds(&["job_began", "job_done"]);
    assert!(kinds.len() >= 6, "{kinds:?}");
    assert!(
        (kinds.chunks(2)).all(|two| ["job_began", "job_done"].starts_with(two)),
        "{kinds:?}"
    );
}

/// The outcomes, and the proof that the last list has of the first folder.
fn outcomes(out: &Outcome) -> (Vec<&str>, &Value) {
    let outcomes = (out.of("folder_changed").iter())
        .filter_map(|update| update["outcome"]["outcome"].as_str())
        .collect();
    let list = out.of("folders").pop().expect("a list");
    (outcomes, &list["folders"][0]["withdrawn"]["proof"])
}

#[test]
fn a_folder_taken_back_in_a_job_goes_when_it_is_over_and_the_agent_is_told() {
    let (first, go) = gated("one");
    let script = Script::new().then(first).then(Reply::text("two"));
    let mut go = Some(go);
    let out = scenario(script)
        .asking([send("go")])
        .run("attend-withdraw", |update, page| {
            match update["type"].as_str().unwrap() {
                "job_began" if go.is_some() => {
                    ask(page, take_back(1));
                    ask(page, send("after"));
                }
                "queue" if update["messages"] == json!(["after"]) => drop(go.take()),
                "folder_changed" => ask(page, Request::Rewind(9)),
                "job_done" if go.is_none() && update["job"] != json!(4) => ask(page, Request::End),
                _ => {}
            }
        });
    let kinds = out.kinds(&["job_done", "folder_changed", "job_began"]);
    assert_eq!(
        kinds[1..4],
        ["job_done", "folder_changed", "job_began"],
        "{kinds:?}"
    );
    // The profile of these tests reads everything.
    assert_eq!(outcomes(&out), (vec!["withdrawn"], &json!("reachable")));
    let brief = (out.log.split("\"briefed\":{\"text\"").last()).expect("told");
    assert!(brief.contains("still lets you read"), "{brief}");
}

/// A machine that answers `unmount` so, and counts how often it is asked.
fn machine(
    mut unmount: impl FnMut() -> Result<WithdrawalProof, UnmountError> + Send + 'static,
) -> (Mounts, Arc<Mutex<u32>>) {
    let asked = Arc::new(Mutex::new(0));
    let count = Arc::clone(&asked);
    let mounts = Mounts::for_test(
        |_| Ok(()),
        move |_, _| {
            *count.lock().unwrap() += 1;
            unmount()
        },
    );
    (mounts, asked)
}

#[test]
fn what_a_machine_proves_is_shown_once_and_its_refusals_leave_the_folder() {
    let mut answers = vec![
        Ok(WithdrawalProof::Vacated),
        Err(UnmountError::Busy("sleep".into())),
    ];
    let (mounts, asked) = machine(move || answers.pop().expect("asked twice"));
    let mut scenario = scenario(Script::new()).asking([take_back(1), take_back(2)]);
    scenario.mounts = Some(mounts);
    let mut lists = Vec::new();
    let out = scenario.run("attend-proof", |update, page| {
        match update["type"].as_str().unwrap() {
            "folders" => lists.push(update["folders"][0]["withdrawn"]["proof"].clone()),
            "folder_changed" if update["request"] == json!(2) => ask(page, Request::End),
            _ => {}
        }
    });
    assert_eq!(*asked.lock().unwrap(), 2);
    assert_eq!(
        outcomes(&out),
        (vec!["busy", "withdrawn"], &json!("vacated"))
    );
    assert_eq!(lists, [Value::Null, Value::Null, json!("vacated")]);
}

#[test]
fn a_change_that_a_machine_cannot_confirm_ends_the_conversation_and_says_so() {
    let (mounts, _) = machine(|| {
        Err(UnmountError::Ended {
            why: "no answer".into(),
            stop: StopEvidence::Unconfirmed {
                why: "no reply".into(),
            },
        })
    });
    let mut scenario = scenario(Script::new()).asking([take_back(1), send("after")]);
    scenario.mounts = Some(mounts);
    let out = scenario.run("attend-unconfirmed", |_, _| {});
    assert_eq!(outcomes(&out), (vec!["ended"], &Value::Null));
    assert_eq!(
        out.of("folder_changed")[0]["outcome"]["confirmed"],
        json!(false)
    );
    assert!(out.says("still within its reach"), "{:?}", out.updates);
    out.waits_or_is_back("after");
    assert_eq!(out.end, End::Failed);
}

/// Neither is the machine asked before the asking is certified, nor its answer shown before that is.
#[test]
fn a_disk_that_fails_leaves_the_folder_shown_as_shared() {
    for late in [false, true] {
        let (to, breaker) = mpsc::channel::<Box<dyn Fn() + Send>>();
        let (mounts, asked) = machine(move || {
            breaker.recv().unwrap()();
            Ok(WithdrawalProof::Removed)
        });
        let mut scenario = scenario(Script::new()).asking([take_back(1)]);
        scenario.mounts = Some(mounts);
        scenario.before = Box::new(move |host| {
            let fails = host.sync_breaker();
            if late {
                to.send(Box::new(fails)).unwrap();
            } else {
                fails();
            }
        });
        let out = scenario.run("attend-disk", |_, _| {});
        assert_eq!(*asked.lock().unwrap(), u32::from(late));
        assert_eq!(out.of("folder_changed"), Vec::<&Value>::new());
        assert_eq!(outcomes(&out).1, &Value::Null, "{:?}", out.updates);
        assert_eq!(out.end, End::Failed);
    }
}

#[test]
fn an_end_during_the_start_gives_the_words_back_and_ends_the_exarchate() {
    let out = scenario(Script::new())
        .asking([send("a"), Request::End, send("b")])
        .run("attend-early-end", |_, _| {});
    assert_eq!(out.backs(), [json!(["a"]), json!(["b"])]);
    assert_eq!(out.of("opening"), Vec::<&Value>::new());
    assert_eq!(out.end, End::ByUser);
}

#[test]
fn a_start_that_fails_says_why_and_gives_the_words_back() {
    let exarchate = OwnDir::for_test("attend-failed").unwrap();
    let failed = hear(
        &exarchate,
        vec![send("a")],
        None,
        || Err("no machine".into()),
        |_, _| {},
    );
    assert!(failed.says("no machine"));
    assert_eq!(
        (failed.end, failed.backs()),
        (End::Failed, vec![json!(["a"])])
    );
}

#[test]
fn a_panic_as_it_is_started_says_so_and_words_still_come_back() {
    let (page, heard) = mpsc::channel();
    ask(&page, send("a"));
    let mut said = String::new();
    let starting = || panic!("no thread");
    let end = converse(
        starting,
        &WORKSPACE,
        Location::Here(RuntimeMode::Host),
        &heard,
        |update| {
            said += &serde_json::to_string(&update).unwrap();
        },
    );
    assert!(said.contains("driver stopped unexpectedly"), "{said}");
    assert_eq!((end, words_in(&heard)), (End::Failed, vec!["a".into()]));
}

/// The words that a Stop or an Edit takes back come though the conversation is being ended.
#[test]
fn words_on_their_way_back_come_before_the_end() {
    let (first, go) = gated("one");
    let mut word = Some(send("x"));
    let out = scenario(Script::new().then(first))
        .asking([send("go")])
        .run("attend-back", |update, page| {
            match update["type"].as_str().unwrap() {
                // Once: an "x" read in time begins a job of its own.
                "job_began" => word.take().into_iter().for_each(|x| ask(page, x)),
                "queue" if update["messages"] == json!(["x"]) => {
                    ask(page, Request::Recall);
                    ask(page, Request::End);
                    let _ = go.send(());
                }
                _ => {}
            }
        });
    // Back, unless the agent had read it first; and then that is shown.
    let read = out.says(r#""kind":"prompt","text":"x""#);
    assert_eq!(
        out.backs().len() + usize::from(read),
        1,
        "{:?}",
        out.updates
    );
    assert_eq!(out.of("queue").last().unwrap()["messages"], json!([]));
}

/// Else it would be in the composer, and with the agent too once the conversation is reopened.
/// A change asked after the end is refused, and not lost without a word.
#[test]
fn a_message_that_waits_as_the_conversation_is_ended_stays_in_the_log() {
    let (first, go) = gated("one");
    let (mut word, mut go) = (Some(send("x")), Some(go));
    let out = scenario(Script::new().then(first))
        .asking([send("go")])
        .run("attend-end-queued", |update, page| {
            match update["type"].as_str().unwrap() {
                "job_began" => word.take().into_iter().for_each(|x| ask(page, x)),
                "queue" if update["messages"] == json!(["x"]) => {
                    ask(page, Request::End);
                    ask(page, take_back(1));
                    let go = go.take();
                    // Once the end has been told: the model answers nothing before.
                    thread::spawn(move || {
                        thread::sleep(Duration::from_millis(500));
                        drop(go);
                    });
                }
                _ => {}
            }
        });
    assert_eq!(out.end, End::ByUser);
    assert!(out.log.contains("\"text\":\"x\"") && !out.log.contains("\"withdrawn\""));
    assert_eq!(out.backs(), Vec::<Value>::new());
    assert!(out.says(r#""request":1,"outcome":{"outcome":"refused""#));
}

/// Neither settles the job that it ends.
#[test]
fn a_clear_or_a_close_in_a_job_from_elsewhere_ends_it() {
    for command in [AgentCommand::Clear, AgentCommand::Close] {
        let closes = matches!(command, AgentCommand::Close);
        let (first, go) = gated("one");
        let mut scenario = scenario(Script::new().then(first).then(Reply::text("two")));
        let (to, elsewhere) = mpsc::channel::<Box<dyn FnMut(AgentCommand) + Send>>();
        scenario.before = Box::new(move |host| {
            let mut act = host.another_window();
            // So that the exarchate goes on without the first session.
            act(AgentCommand::New { name: None });
            to.send(Box::new(act)).unwrap();
        });
        let (mut done, mut command, mut go) = (0, Some(command), Some(go));
        let out =
            scenario
                .asking([send("go")])
                .run("attend-elsewhere", |update, page| {
                    match update["type"].as_str().unwrap() {
                        "job_began" => {
                            if let Some(command) = command.take() {
                                elsewhere.recv().unwrap()(command);
                                drop(go.take());
                            }
                        }
                        "job_done" => {
                            done += 1;
                            match done {
                                1 => ask(page, send("late")),
                                _ => ask(page, Request::End),
                            }
                        }
                        "back" if closes => ask(page, Request::End),
                        _ => {}
                    }
                });
        assert_eq!(out.of("live").last().unwrap()["now"]["state"], "ready");
        let jobs = out.kinds(&["job_began", "job_done"]);
        if closes {
            assert_eq!(jobs, ["job_began", "job_done"]);
            assert_eq!(out.backs(), [json!(["late"])]);
            assert_eq!(out.whys(), [FINISHED]);
        } else {
            assert_eq!(jobs, ["job_began", "job_done", "job_began", "job_done"]);
        }
    }
}

#[test]
fn a_panic_in_a_change_ends_the_conversation_and_leaves_the_folders_as_they_were() {
    let extra = workshop("attend-panic-extra");
    let mut scenario = scenario(Script::new()).asking([add(1, &extra), send("after")]);
    scenario.product = &BROKEN;
    let out = scenario.run("attend-panic", |_, _| {});
    assert!(out.says("a change panics"), "{:?}", out.updates);
    let folders = out.of("folders");
    let left = folders.last().unwrap()["folders"].as_array().unwrap();
    assert_eq!(left.len(), 1, "{left:?}");
    out.waits_or_is_back("after");
    assert_eq!(out.end, End::Failed);
}

#[test]
fn a_panic_on_the_page_s_side_ends_the_exarchate_and_gives_the_words_back() {
    let mut once = true;
    let out = scenario(Script::new())
        .asking([send("kept")])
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
    let mut scenario = scenario(Script::new().then(reply)).asking([send("go")]);
    scenario.before = Box::new(move |host| to.send(Box::new(host.sync_breaker())).unwrap());
    let out = scenario.run("attend-unsynced", |update, page| {
        if update.to_string().contains("saved safely") {
            ask(page, send("late"));
        }
    });
    assert_eq!(out.backs(), [json!(["late"])]);
    assert!(out.whys()[0].contains("not sent"));
    assert!(out.says("saved safely"), "{:?}", out.updates);
    assert_eq!(out.of("job_done"), Vec::<&Value>::new());
    assert_eq!(out.end, End::Failed);
}

/// The sync that fails is the withdrawal's or one before it, and then nothing was taken back: "x"
/// comes back only if its own line is not certified either.
#[test]
fn words_taken_back_as_a_sync_fails_come_back_once_and_say_if_they_are_unsure() {
    let (to, breaker) = mpsc::channel::<Box<dyn Fn() + Send>>();
    let (first, go) = gated("one");
    let mut scenario = scenario(Script::new().then(first)).asking([send("go")]);
    scenario.before = Box::new(move |host| to.send(Box::new(host.sync_breaker())).unwrap());
    let mut go = Some(go);
    let out = scenario.run("attend-unsure", |update, page| {
        let queue = &update["messages"];
        if update["type"] == "job_began" {
            ask(page, send("x"));
        } else if *queue == json!(["x"]) {
            breaker.recv().unwrap()();
            ask(page, Request::Recall);
            // The exarchate hears of the failure once its model has answered.
            drop(go.take());
        }
    });
    if out.read("x") && out.says(r#""kind":"prompt","text":"x""#) {
        return;
    }
    if out.backs().is_empty() {
        assert!(!out.log.contains("\"withdrawn\""), "{}", out.log);
        out.waits_or_is_back("x");
    } else {
        assert_eq!(out.backs(), [json!(["x"])], "{:?}", out.updates);
        // One that was refused is sure.
        let unsure = (out.whys().iter()).any(|why| why.contains("cannot be confirmed"));
        assert_eq!(unsure, out.logged("x"), "{}", out.log);
    }
    assert_eq!(out.end, End::Failed);
}

#[test]
fn one_that_is_left_at_work_keeps_what_it_was_told_and_gives_back_what_it_was_not() {
    let (first, go) = gated("one");
    let mut left = false;
    let out = scenario(Script::new().then(first))
        .asking([send("first")])
        .run("attend-left", move |update, page| {
            // Until the window has gone.
            let _go = &go;
            if update["type"] == "job_began" && !std::mem::replace(&mut left, true) {
                ask(page, send("second"));
                ask(page, Request::Leave);
                ask(page, send("third"));
            }
        });
    assert_eq!(out.end, End::Left);
    assert_eq!(out.backs(), [json!(["third"])]);
    assert_eq!(out.whys(), [""; 0]);
    let _ = out.line("\"text\":\"second\"", 0);
    assert!(out.of("job_done").is_empty(), "{:?}", out.updates);
}

#[test]
fn one_that_is_left_as_it_starts_is_given_up_and_gives_its_words_back() {
    let out = scenario(Script::new())
        .asking([send("a"), Request::Leave])
        .run("attend-left-early", |_, _| {});
    assert_eq!((out.end, out.backs()), (End::Left, vec![json!(["a"])]));
    assert!(!out.read("a"));
}

/// Else it would end under the other windows that are on it.
#[test]
fn only_the_user_ends_one_elsewhere() {
    for by_user in [false, true] {
        let mut scenario = scenario(Script::new());
        let (far, said) = Far::until(|_| false);
        scenario.far = Some(far);
        let out = scenario.run("attend-far-end", |update, page| {
            if update["type"] == "opening" {
                assert!(by_user, "the page panics");
                ask(page, Request::End);
            }
        });
        let said = String::from_utf8(said.lock().unwrap().clone()).unwrap();
        assert_eq!(said.contains("{\"quit\":{}}"), by_user, "{said}");
        let end = if by_user { End::ByUser } else { End::Failed };
        assert_eq!(out.end, end, "{:?}", out.updates);
        assert_ne!(out.says("driver stopped unexpectedly"), by_user);
        let mut folders = out.of("folders").into_iter();
        assert!(folders.all(|update| update["folders"] == json!([])));
    }
}

#[test]
fn without_a_link_words_come_back_at_once_and_an_end_is_not_told() {
    let mut scenario = scenario(Script::new().then(Reply::text("one")));
    scenario.past = Some(("first", "job_settled"));
    let (far, _) = Far::until(|line| line.contains("user_prompt"));
    scenario.far = Some(far);
    let out = scenario.run("attend-unlinked", |update, page| {
        if update["type"] == "link" && !update["away"].is_null() {
            ask(page, send("x"));
            ask(page, Request::End);
        }
    });
    assert_eq!(out.of("opening"), Vec::<&Value>::new());
    assert_eq!(out.backs(), [json!(["x"])], "{:?}", out.updates);
    let whys = out.whys();
    assert!(whys[0].contains("no link"), "{whys:?}");
    assert!(whys[1].contains("not told to end"), "{whys:?}");
    assert_eq!(out.end, End::Left);
}

#[test]
fn one_elsewhere_with_another_session_is_left_before_any_words_are_sent() {
    let mut scenario = scenario(Script::new()).asking([send("x")]);
    scenario.spare.push(Script::new());
    scenario.before = Box::new(|host| {
        host.another_window()(AgentCommand::New { name: None });
        let log = host.dir().path().join("record.jsonl");
        let born = || {
            let log = std::fs::read_to_string(&log).unwrap();
            (log.matches("\"started\":{").count() == 2).then_some(())
        };
        eventually(Duration::from_secs(10), born).unwrap();
    });
    let (far, said) = Far::until(|_| false);
    scenario.far = Some(far);
    let out = scenario.run("attend-two", |_, _| {});
    let typed = ["exarch attach ral-test-attend-two", " --at 'box'"];
    let told = typed.iter().all(|words| out.says(words));
    assert!(told, "{:?}", out.updates);
    assert_eq!((out.end, out.backs()), (End::Failed, vec![json!(["x"])]));
    let said = String::from_utf8(said.lock().unwrap().clone()).unwrap();
    assert!(!said.contains("post"), "{said}");
}

#[test]
fn an_end_that_the_link_took_with_it_may_not_have_arrived() {
    let mut scenario = scenario(Script::new());
    let (far, _) = Far::until(|line| line.contains("\"gone\":["));
    scenario.far = Some(far);
    let out = scenario.run("attend-end-cut", |update, page| {
        if update["type"] == "opening" {
            ask(page, Request::End);
        }
    });
    assert!(
        out.whys()[0].contains("the list of box"),
        "{:?}",
        out.updates
    );
    assert_eq!(out.end, End::ByUser);
}

/// The certification that gives the words back comes while a later line waits for its own, and the
/// link goes with it.
#[test]
fn words_that_wait_behind_a_certification_come_back_though_the_link_is_cut() {
    let ((go, gate), (asked, asking)) = (mpsc::channel::<()>(), mpsc::channel());
    let first = Reply::text("one").meanwhile(move || {
        asked.send(()).unwrap();
        let _ = gate.recv();
    });
    let mut scenario = scenario(Script::new().then(first)).asking([send("go")]);
    let (to, holder) = mpsc::channel::<Box<dyn Fn(Box<dyn FnOnce() + Send>) + Send>>();
    scenario.before = Box::new(move |host| to.send(Box::new(host.sync_holder())).unwrap());
    // The line that posts "x", and the one that withdraws it.
    let (mut lines, mut posted, mut withdrawn) = (0, None, None);
    let ((saved, saving), (settled, settling)) = (mpsc::channel(), mpsc::channel());
    let (far, _) = Far::until(move |said| {
        let word: Value = serde_json::from_str(said).unwrap();
        lines += u64::from(word["sum"].is_string());
        if said.contains("\"text\":\"x\"") {
            posted = Some(lines);
        }
        if said.contains("\"withdrawn\"") {
            withdrawn = Some(lines);
        }
        if said.contains("\"job_settled\"") {
            let _ = settled.send(());
        }
        let certified = |line| word["certified"].as_u64() >= Some(line);
        if posted.take_if(|line| certified(*line)).is_some() {
            saved.send(()).unwrap();
        }
        withdrawn.is_some_and(certified)
    });
    scenario.far = Some(far);
    let (begun, beginning) = mpsc::channel();
    let (later, held) = mpsc::channel::<()>();
    let (mut go, mut hold, mut later) = (Some(go), Some((begun, settling, held)), Some(later));
    let out = scenario.run("attend-behind-cut", |update, page| {
        match update["type"].as_str().unwrap() {
            "job_began" => ask(page, send("x")),
            "queue" if update["messages"] == json!(["x"]) => {
                // Else an earlier sync would be held.
                asking.recv().unwrap();
                saving.recv().unwrap();
                let hold_sync = Arc::new(Mutex::new(holder.recv().unwrap()));
                let (again, (begun, settling, held)) =
                    (Arc::clone(&hold_sync), hold.take().unwrap());
                hold_sync.lock().unwrap()(Box::new(move || {
                    begun.send(()).unwrap();
                    let _ = settling.recv();
                    // Nor is the job's end certified while the words come back.
                    again.lock().unwrap()(Box::new(move || {
                        let _ = held.recv();
                    }));
                }));
                ask(page, Request::Recall);
            }
            // The withdrawal is read, and its sync has begun.
            "queue" if hold.is_none() && go.is_some() => {
                beginning.recv().unwrap();
                drop(go.take());
            }
            "link" if later.take().is_some() => ask(page, Request::Leave),
            _ => {}
        }
    });
    assert_eq!(out.of("job_done"), Vec::<&Value>::new());
    assert_eq!(out.backs(), [json!(["x"])], "{:?}", out.updates);
}
