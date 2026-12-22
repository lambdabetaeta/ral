//! A process-boundary resume through the host's real launch path.

use super::{WAIT, until_settled};
use crate::agent::testkit::{self, ral_call};
use crate::agent::{Admission, Agent, LaunchConfig, LaunchEngine};
use crate::app::{EXARCH, RunLock, Scratch};
use crate::host::{Host, Stage};
use crate::provider::scripted::{Reply, Script};
use crate::provider::{Provider, Toolset};
use crate::record::{self, AgentId, Control, RECORD, Record, SeedKind, Transcript, recover};
use ral_core::own::{OwnDir, TestDir};
use ral_core::path::XdgKind;
use ral_core::protocol::RecordedGrants;
use std::io::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

const CHILD_VAR: &str = "EXARCH_RESUME_CHILD";
const CHILD_RUN: &str = "child-run";

fn scripted(script: Script) -> Arc<Provider> {
    Arc::new(Provider::scripted("test-model", script))
}

fn launch_config(run: &OwnDir) -> LaunchConfig {
    LaunchConfig {
        tools: Toolset::offered(false),
        ..LaunchConfig::for_test(run)
    }
}

fn identity(tag: &str) -> LaunchEngine {
    LaunchEngine::Identity {
        scratch: Arc::new(Scratch::for_test(EXARCH, tag).unwrap()),
        cwd: ral_core::host::cwd().unwrap(),
        grants: ral_core::authority::policy::GrantStack::default(),
        terminal: ral_core::io::terminal::TerminalState::default(),
    }
}

fn crashed_run() -> (TestDir, OwnDir) {
    let state = OwnDir::for_test("resume-state").unwrap();
    let run = state
        .make_dir(EXARCH.name())
        .unwrap()
        .create_dir(CHILD_RUN)
        .unwrap();
    let mut child = child_test("resume_child", &state).spawn().unwrap();

    let deadline = Instant::now() + WAIT;
    let record = run.path().join(RECORD);
    let mut ready = false;
    while Instant::now() < deadline && child.try_wait().unwrap().is_none() {
        if std::fs::read_to_string(&record).is_ok_and(|text| text.contains("crash prompt")) {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let killed = child.kill();
    let status = child.wait();
    assert!(
        ready,
        "the child did not record its held prompt; kill: {killed:?}; exit: {status:?}"
    );
    (state, run)
}

/// This module's test `name` alone, in a process of its own over `state`.
fn child_test(name: &str, state: &OwnDir) -> std::process::Command {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "--exact",
            &format!("host::tests::resume::{name}"),
            "--nocapture",
        ])
        .env("XDG_STATE_HOME", state.path())
        .env(CHILD_VAR, "1");
    child
}

fn child_run() -> OwnDir {
    EXARCH
        .own(XdgKind::State)
        .and_then(|app| app.dir(CHILD_RUN))
        .unwrap()
}

#[test]
fn the_host_resumes_a_crashed_run_and_stages_the_interrupted_root() {
    let (_state, run) = crashed_run();
    let _lock = RunLock::try_existing(&run).unwrap();
    let mut tree = recover::scan(run.open_update(RECORD).unwrap(), &run).unwrap();
    let (kind, text) = Stage::Continue.seed();
    let options = recover::ResumeOptions {
        now: crate::app::now_unix_ms(),
        headless: false,
        resume_on_reset: false,
        seed: Some((kind, text.into())),
    };
    let admitted = crate::admit_resume(&mut tree, &options).unwrap();
    let (host, staged) = Host::resume(
        LaunchConfig {
            admission: Admission::Free,
            ..launch_config(&run)
        },
        "system".into(),
        identity("resume-host"),
        &scripted(Script::new().then(Reply::text("continued"))),
        tree,
        admitted,
        &options,
    )
    .unwrap();
    let [(root, seed)] = staged[..] else {
        panic!("one root must be staged")
    };
    let crate::port::Signal::Born(id, born) = host.feed().recv_timeout(WAIT).unwrap() else {
        panic!("the first event is the root birth")
    };
    assert_eq!(id, root);
    assert_eq!(host.children().len(), 2);
    assert!(born.parent.is_none());
    assert!(born.resumed.unwrap().bytes > 0);
    assert!(
        born.cursor.commit >= seed.get(),
        "Born covers the staged seed"
    );
    host.fleet
        .log
        .emitter(root)
        .assert_synced_through(born.cursor.commit);
    let crate::port::Signal::Born(second, second_born) = host.feed().recv_timeout(WAIT).unwrap()
    else {
        panic!("the second root attaches before any owner attends");
    };
    assert_eq!(second, host.children()[1]);
    assert_eq!(second_born.name, "agent-1");
    assert_eq!(second_born.cursor, born.cursor);
    let live = until_settled(&host);
    assert!(live.iter().any(|row| matches!(row, Record::Control(Control::Taken { posts }) if posts.first == seed && posts.rest.is_empty())));
    assert!(live.iter().any(|row| matches!(row, Record::Transcript(Transcript::UserPrompt { voice: record::Voice::Harness, text, .. }) if text == "Carry on where you left off.")));
    assert!(live.iter().any(|row| matches!(row, Record::Display(record::Display::Answer { text }) if text == "continued")));
    assert_eq!(host.end(), [] as [std::string::String; 0]);

    let records = record::read_records(&run.path().join(RECORD)).unwrap();
    assert!(records.iter().any(|row| matches!(row, Record::Display(record::Display::Answer { text }) if text == "before kill")));
    assert!(
        records
            .iter()
            .any(|row| matches!(row, Record::Transcript(Transcript::Import { .. })))
    );
}

#[test]
fn a_resume_whose_record_grew_after_the_scan_stages_nothing() {
    let (_state, run) = crashed_run();
    let _lock = RunLock::try_existing(&run).unwrap();
    let mut tree = recover::scan(run.open_update(RECORD).unwrap(), &run).unwrap();
    let options = recover::ResumeOptions {
        now: crate::app::now_unix_ms(),
        headless: false,
        resume_on_reset: false,
        seed: Some((SeedKind::Prompt, "never staged".into())),
    };
    let admitted = crate::admit_resume(&mut tree, &options).unwrap();
    run.append(RECORD).unwrap().write_all(b"{").unwrap();
    let bytes = run.read(RECORD).unwrap();
    let error = Host::resume(
        launch_config(&run),
        "system".into(),
        identity("resume-grown"),
        &scripted(Script::new()),
        tree,
        admitted,
        &options,
    )
    .err()
    .expect("a grown record is not written over");
    assert!(
        error.to_string().contains("submission not staged"),
        "{error}"
    );
    assert_eq!(run.read(RECORD).unwrap(), bytes);
}

#[cfg(unix)]
#[test]
fn a_stop_between_preflight_and_commit_leaves_the_record_unchanged() {
    let (state, run) = crashed_run();
    // A tear, so that even the truncation `commit` opens with would show.
    run.append(RECORD).unwrap().write_all(b"{").unwrap();
    let bytes = run.read(RECORD).unwrap();
    let output = child_test("stopped_resume_child", &state).output().unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{output:?}"
    );
    assert_eq!(run.read(RECORD).unwrap(), bytes);
}

/// A delivered signal is process-wide, so only a child of its own may raise one.
#[cfg(unix)]
#[test]
fn stopped_resume_child() {
    if std::env::var_os(CHILD_VAR).is_none() {
        return;
    }
    let run = child_run();
    let _lock = RunLock::try_existing(&run).unwrap();
    let mut tree = recover::scan(run.open_update(RECORD).unwrap(), &run).unwrap();
    assert!(tree.tear.is_some());
    let options = recover::ResumeOptions {
        now: crate::app::now_unix_ms(),
        headless: false,
        resume_on_reset: false,
        seed: Some((SeedKind::Prompt, "never staged".into())),
    };
    let admitted = crate::admit_resume(&mut tree, &options).unwrap();
    crate::boot::face_process_signals(&ral_core::io::terminal::TerminalState::default());
    assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0, "raise SIGTERM");
    let error = Host::resume(
        launch_config(&run),
        "system".into(),
        identity("resume-stopped"),
        &scripted(Script::new()),
        tree,
        admitted,
        &options,
    )
    .err()
    .expect("a stopped launch writes nothing");
    let message = error.to_string();
    assert!(
        message.contains("a shutdown signal stopped the launch")
            && message.contains("submission not staged"),
        "{message}"
    );
}

fn root_rows(run: &OwnDir) -> Vec<String> {
    let tree = recover::scan(run.open_update(RECORD).unwrap(), run).unwrap();
    tree.snapshot(AgentId::new(0))
        .unwrap()
        .records()
        .unwrap()
        .map(|row| serde_json::to_string(row.unwrap().value()).unwrap())
        .collect()
}

#[test]
fn a_lost_helper_without_a_debt_leaves_no_word_and_stays_readable() {
    let run = OwnDir::for_test("lost-helper").unwrap();
    let lock = RunLock::try_acquire(&run).unwrap();
    let config = || LaunchConfig {
        admission: Admission::Free,
        ..launch_config(&run)
    };
    let mut root = Agent::born_for_test(
        config(),
        "system".into(),
        identity("lost-helper"),
        scripted(Script::new().then(Reply::text("noted"))),
    )
    .unwrap();
    let mut child = testkit::marshalled_child(&root, "scout", "`inherit");
    testkit::set_provider(
        &mut child,
        scripted(
            Script::new()
                .then(Reply::tool_calls(vec![ral_call(
                    "reply",
                    "exarch-agents `reply 'found it'",
                )]))
                .then(Reply::text("replied")),
        ),
    );
    // Launched into the root's nursery, so that the root takes its report.
    let _ = testkit::launch_child(&mut root, child, None);
    let host = testkit::host(root);
    let _ = until_settled(&host);
    assert_eq!(host.end(), [] as [std::string::String; 0]);
    let before = root_rows(&run);

    let mut tree = recover::scan(run.open_update(RECORD).unwrap(), &run).unwrap();
    let options = recover::ResumeOptions {
        now: crate::app::now_unix_ms(),
        headless: false,
        resume_on_reset: false,
        seed: None,
    };
    let admitted = crate::admit_resume(&mut tree, &options).unwrap();
    // Another model than the helper's, and no script left to reopen it on.
    let provider = Arc::new(Provider::scripted(
        "other-model",
        Script::new()
            .then(Reply::tool_calls(vec![
                ral_call("read", "exarch-agents `read 'scout'"),
                ral_call("list", "exarch-agents `list"),
            ]))
            .then(Reply::text("looked")),
    ));
    let (host, _) = Host::resume(
        config(),
        "system".into(),
        identity("lost-helper-resume"),
        &provider,
        tree,
        admitted,
        &options,
    )
    .unwrap();
    let after = root_rows(&run);
    assert!(
        after[before.len()..]
            .iter()
            .all(|row| !row.contains("scout")),
        "{after:?}"
    );

    host.port()
        .submit(host.children()[0], "look".into(), None)
        .unwrap();
    let records = until_settled(&host);
    let result = |wanted: &str| {
        records
            .iter()
            .find_map(|row| match row {
                Record::Transcript(Transcript::ToolResult(result)) if result.id == wanted => {
                    Some(result.content.as_str())
                }
                _ => None,
            })
            .expect("the call has a result")
    };
    assert!(result("read").contains("found it"), "{}", result("read"));
    assert!(!result("list").contains("scout"), "{}", result("list"));
    assert_eq!(host.end(), [] as [std::string::String; 0]);
    drop(lock);
}

#[test]
fn scan_refuses_a_foreign_final_record_instead_of_quarantining_it() {
    let run = OwnDir::for_test("foreign-record").unwrap();
    let (host, _) = Host::start(
        launch_config(&run),
        "system".into(),
        identity("foreign-record"),
        scripted(Script::new()),
        RecordedGrants::default(),
        None,
    )
    .unwrap();
    assert_eq!(host.end(), [] as [std::string::String; 0]);
    let commit =
        serde_json::json!({"at_unix_ms":0,"records":[{"agent":0,"record":{"FutureClass":{}}}]})
            .to_string();
    let sum = &blake3::hash(commit.as_bytes()).to_hex()[..16];
    writeln!(
        run.append(RECORD).unwrap(),
        r#"{{"sum":"{sum}","commit":{commit}}}"#
    )
    .unwrap();
    assert!(recover::scan(run.open_update(RECORD).unwrap(), &run).is_err());
}

#[test]
fn resume_child() {
    if std::env::var_os(CHILD_VAR).is_none() {
        return;
    }
    let run = child_run();
    let _lock = RunLock::try_acquire(&run).unwrap();
    let (host, _) = Host::start(
        launch_config(&run),
        "system".into(),
        identity("resume-child"),
        scripted(Script::new().then(Reply::text("before kill"))),
        RecordedGrants::default(),
        None,
    )
    .unwrap();
    let root = host.children()[0];
    host.port()
        .submit(root, "before the kill".into(), None)
        .unwrap();
    assert!(host.release(root));
    let _ = until_settled(&host);
    super::open_unnamed(&host, "agent-1");
    host.port()
        .submit(root, "crash prompt".into(), None)
        .unwrap();
    loop {
        std::thread::park();
    }
}
