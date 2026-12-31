//! A process-boundary resume through the host's real launch path.

use super::{WAIT, begun, until_settled};
use crate::agent::testkit::{self, ral_call};
use crate::agent::{Agent, LaunchConfig, LaunchEngine};
use crate::app::{EXARCH, ExarchateLock, Scratch};
use crate::host::{Host, Stage};
use crate::provider::scripted::{Reply, Script};
use crate::provider::{Provider, Toolset};
use crate::record::{self, AgentId, Control, RECORD, Record, SeedKind, Transcript, recover};
use ral_core::own::{OwnDir, TestDir};
use ral_core::path::XdgKind;
use ral_core::process::SessionScope;
use ral_core::protocol::RecordedGrants;
use std::io::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

const CHILD_VAR: &str = "EXARCH_RESUME_CHILD";
const CHILD_DIR: &str = "child-exarchate";

fn scripted(script: Script) -> Arc<Provider> {
    Arc::new(Provider::scripted("test-model", script))
}

fn launch_config(dir: &OwnDir) -> LaunchConfig {
    LaunchConfig {
        tools: Toolset::offered(false),
        ..LaunchConfig::for_test(dir)
    }
}

fn identity(tag: &str) -> LaunchEngine {
    LaunchEngine::for_test(Arc::new(Scratch::for_test(EXARCH, tag).unwrap()))
}

fn crashed_exarchate() -> (TestDir, OwnDir) {
    let state = OwnDir::for_test("resume-state").unwrap();
    let dir = state
        .make_dir(EXARCH.name())
        .unwrap()
        .create_dir(CHILD_DIR)
        .unwrap();
    let mut child = child_test("resume_child", &state).spawn().unwrap();

    let deadline = Instant::now() + WAIT;
    let record = dir.path().join(RECORD);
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
    (state, dir)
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
        // The child is killed, so its test scratch must lie in what the parent removes.
        .env("TMPDIR", state.path())
        .env(CHILD_VAR, "1");
    #[cfg(unix)]
    ral_core::test_helper::heeding_signals(&mut child);
    child
}

fn child_run() -> OwnDir {
    EXARCH
        .own(XdgKind::State)
        .and_then(|app| app.dir(CHILD_DIR))
        .unwrap()
}

#[test]
fn the_host_resumes_a_crashed_exarchate_and_stages_the_interrupted_root() {
    let (_state, dir) = crashed_exarchate();
    let _lock = ExarchateLock::try_existing(&dir).unwrap();
    let mut tree = recover::scan(dir.open_update(RECORD).unwrap(), &dir).unwrap();
    let (kind, text) = Stage::Continue.seed();
    let options = recover::ResumeOptions {
        now: crate::app::now_unix_ms(),
        headless: false,
        resume_on_reset: false,
        seed: Some((kind, text.into())),
        shells: crate::record::recover::OldShellStatus::Here,
    };
    let admitted = crate::exarchates::admit_resume(&mut tree, &options).unwrap();
    let (host, staged) = Host::resume(
        launch_config(&dir),
        "system".into(),
        identity("resume-host"),
        Some(&scripted(Script::new().then(Reply::text("continued")))),
        tree,
        admitted,
        &options,
    )
    .unwrap();
    let [(root, seed)] = staged[..] else {
        panic!("one root must be staged")
    };
    assert_eq!(host.children().len(), 2);
    for child in host.children() {
        assert!(
            testkit::seen(&host.fleet.exarchate, child).is_some(),
            "born"
        );
        let address = host.fleet.exarchate.address(child).unwrap();
        assert!(address.parent().is_none(), "a root");
    }
    assert_eq!(host.children()[0], root);
    assert!(host.resumed()[&root].bytes > 0);
    host.fleet
        .exarchate
        .emitter(root)
        .assert_synced_through(seed.get());
    let second = host.children()[1];
    assert_eq!(
        host.fleet.exarchate.address(second).unwrap().name(),
        "agent-1"
    );
    let live = until_settled(&host, begun(&host));
    assert!(live.iter().any(|row| matches!(row, Record::Control(Control::Taken { posts }) if posts.first == seed && posts.rest.is_empty())));
    assert!(live.iter().any(|row| matches!(row, Record::Transcript(Transcript::UserPrompt { voice: record::Voice::Relay, text, .. }) if text == "Carry on where you left off.")));
    assert!(live.iter().any(|row| testkit::answers(row, "continued")));
    assert_eq!(host.end(), [] as [std::string::String; 0]);

    let records = record::read_records(&dir.path().join(RECORD)).unwrap();
    assert!(
        records
            .iter()
            .any(|row| testkit::answers(row, "before kill"))
    );
    assert!(
        records
            .iter()
            .any(|row| matches!(row, Record::Transcript(Transcript::Resumed { .. })))
    );
}

#[test]
fn a_resume_whose_record_grew_after_the_scan_stages_nothing() {
    let dir = OwnDir::for_test("grown-record").unwrap();
    let _lock = ExarchateLock::try_acquire(&dir).unwrap();
    let (host, _) = Host::start(
        launch_config(&dir),
        "system".into(),
        identity("grown-record"),
        scripted(Script::new()),
        RecordedGrants::default(),
        None,
    )
    .unwrap();
    assert_eq!(host.end(), [] as [std::string::String; 0]);
    let mut tree = recover::scan(dir.open_update(RECORD).unwrap(), &dir).unwrap();
    let options = recover::ResumeOptions {
        now: crate::app::now_unix_ms(),
        headless: false,
        resume_on_reset: false,
        seed: Some((SeedKind::Prompt, "never staged".into())),
        shells: crate::record::recover::OldShellStatus::Here,
    };
    let admitted = crate::exarchates::admit_resume(&mut tree, &options).unwrap();
    dir.append(RECORD).unwrap().write_all(b"{").unwrap();
    let bytes = dir.read(RECORD).unwrap();
    let error = Host::resume(
        launch_config(&dir),
        "system".into(),
        identity("resume-grown"),
        Some(&scripted(Script::new())),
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
    assert_eq!(dir.read(RECORD).unwrap(), bytes);
}

#[cfg(unix)]
#[test]
fn a_stop_between_preflight_and_commit_leaves_the_record_unchanged() {
    let (state, dir) = crashed_exarchate();
    // A tear, so that even the truncation `commit` opens with would show.
    dir.append(RECORD).unwrap().write_all(b"{").unwrap();
    let bytes = dir.read(RECORD).unwrap();
    let output = child_test("stopped_resume_child", &state).output().unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{output:?}"
    );
    assert_eq!(dir.read(RECORD).unwrap(), bytes);
}

/// A delivered signal is process-wide, so only a child of its own may raise one.
#[cfg(unix)]
#[test]
fn stopped_resume_child() {
    if std::env::var_os(CHILD_VAR).is_none() {
        return;
    }
    let dir = child_run();
    let _lock = ExarchateLock::try_existing(&dir).unwrap();
    let mut tree = recover::scan(dir.open_update(RECORD).unwrap(), &dir).unwrap();
    assert!(tree.tear().is_some());
    let options = recover::ResumeOptions {
        now: crate::app::now_unix_ms(),
        headless: false,
        resume_on_reset: false,
        seed: Some((SeedKind::Prompt, "never staged".into())),
        shells: crate::record::recover::OldShellStatus::Here,
    };
    let admitted = crate::exarchates::admit_resume(&mut tree, &options).unwrap();
    let terminal = ral_core::io::terminal::TerminalState::default();
    let heard = crate::boot::face_process_signals(&terminal).expect("face signals");
    assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0, "raise SIGTERM");
    let mut config = launch_config(&dir);
    config.stop = ral_core::process::Scope::clone(&heard);
    let error = Host::resume(
        config,
        "system".into(),
        identity("resume-stopped"),
        Some(&scripted(Script::new())),
        tree,
        admitted,
        &options,
    )
    .err()
    .expect("a stopped launch writes nothing");
    let message = error.to_string();
    assert!(
        message.contains("the launch was stopped") && message.contains("submission not staged"),
        "{message}"
    );
}

fn root_rows(dir: &OwnDir) -> Vec<String> {
    let tree = recover::scan(dir.open_update(RECORD).unwrap(), dir).unwrap();
    tree.records(AgentId::new(0))
        .unwrap()
        .map(|row| format!("{:?}", row.unwrap().value()))
        .collect()
}

#[test]
fn a_lost_helper_without_a_debt_leaves_no_word_and_stays_readable() {
    let dir = OwnDir::for_test("lost-helper").unwrap();
    let lock = ExarchateLock::try_acquire(&dir).unwrap();
    let config = || launch_config(&dir);
    let mut root = Agent::born_for_test(
        config(),
        "system".into(),
        identity("lost-helper"),
        scripted(Script::new()),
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
    // Launched as the root's, so that the root takes its report.
    let _ = testkit::launch_child(&root, child, None);
    // A script has the answer before the restart.
    let taken = root.ral(&SessionScope::default(), "exarch-agents `await 'scout'", 10);
    assert!(taken.text.contains("found it"), "{}", taken.text);
    assert_eq!(testkit::host(root).end(), [] as [std::string::String; 0]);
    let before = root_rows(&dir);

    let mut tree = recover::scan(dir.open_update(RECORD).unwrap(), &dir).unwrap();
    let options = recover::ResumeOptions {
        now: crate::app::now_unix_ms(),
        headless: false,
        resume_on_reset: false,
        seed: None,
        shells: crate::record::recover::OldShellStatus::Here,
    };
    let admitted = crate::exarchates::admit_resume(&mut tree, &options).unwrap();
    // Another model than the helper's, and no script left to reopen it on.
    let provider = Arc::new(Provider::scripted(
        "other-model",
        Script::new()
            .then(Reply::tool_calls(vec![
                ral_call("await", "exarch-agents `await 'scout'"),
                ral_call("list", "exarch-agents `list"),
            ]))
            .then(Reply::text("looked")),
    ));
    let (host, _) = Host::resume(
        config(),
        "system".into(),
        identity("lost-helper-resume"),
        Some(&provider),
        tree,
        admitted,
        &options,
    )
    .unwrap();
    let after = root_rows(&dir);
    assert!(
        after[before.len()..]
            .iter()
            .all(|row| !row.contains("scout")),
        "{after:?}"
    );

    host.fleet()
        .exarchate
        .address(host.children()[0])
        .unwrap()
        .say("look")
        .unwrap();
    let records = until_settled(&host, begun(&host));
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
    assert!(result("await").contains("found it"), "{}", result("await"));
    assert!(!result("list").contains("scout"), "{}", result("list"));
    assert_eq!(host.end(), [] as [std::string::String; 0]);
    drop(lock);
}

#[test]
fn resume_child() {
    if std::env::var_os(CHILD_VAR).is_none() {
        return;
    }
    let dir = child_run();
    let _lock = ExarchateLock::try_acquire(&dir).unwrap();
    let (host, _) = Host::start(
        launch_config(&dir),
        "system".into(),
        identity("resume-child"),
        scripted(Script::new().then(Reply::text("before kill"))),
        RecordedGrants::default(),
        None,
    )
    .unwrap();
    let root = host.children()[0];
    host.fleet()
        .exarchate
        .address(root)
        .unwrap()
        .say("before the kill")
        .unwrap();
    let _ = until_settled(&host, begun(&host));
    let second = super::open_unnamed(&host, "agent-1");
    // A bar in the idle second root's hand keeps the next prompt pending.
    let _bar = host.fleet().exarchate.bar(second.id());
    host.fleet()
        .exarchate
        .address(root)
        .unwrap()
        .say("crash prompt")
        .unwrap();
    loop {
        std::thread::park();
    }
}
