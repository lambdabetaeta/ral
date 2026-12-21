//! A process-boundary resume through the host's real launch path.

use super::{WAIT, until_settled};
use crate::agent::{Admission, LaunchConfig, LaunchEngine};
use crate::app::{EXARCH, RunLock, Scratch};
use crate::host::{Host, Stage};
use crate::provider::scripted::{Reply, Script};
use crate::provider::{Provider, Toolset};
use crate::record::{self, Control, RECORD, Record, Transcript, recover};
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
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "host::tests::resume::resume_child",
            "--nocapture",
        ])
        .env("XDG_STATE_HOME", state.path())
        .env(CHILD_VAR, "1")
        .spawn()
        .unwrap();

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

#[test]
fn the_host_resumes_a_crashed_run_and_stages_the_interrupted_root() {
    let (_state, run) = crashed_run();
    let _lock = RunLock::try_existing(&run).unwrap();
    let mut tree = recover::scan(run.open_update(RECORD).unwrap(), &run).unwrap();
    let (kind, text) = Stage::Continue.seed();
    let plan = recover::admit_resume(
        &mut tree,
        recover::ResumeOptions {
            now: crate::app::now_unix_ms(),
            headless: false,
            allow_schedule: false,
            resume_on_reset: false,
            seed: Some((kind, text.into())),
        },
        crate::check_eligibility,
        crate::agent::recover::timer_successor,
    )
    .unwrap();
    let (host, staged) = Host::resume(
        LaunchConfig {
            admission: Admission::Free,
            ..launch_config(&run)
        },
        "system".into(),
        identity("resume-host"),
        &scripted(Script::new().then(Reply::text("continued"))),
        tree,
        plan,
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
    assert!(born.through >= seed.get(), "Born certifies the staged seed");
    assert_eq!(born.through, born.cursor.commit);
    let crate::port::Signal::Born(second, second_born) = host.feed().recv_timeout(WAIT).unwrap()
    else {
        panic!("the second root attaches before any owner attends");
    };
    assert_eq!(second, host.children()[1]);
    assert_eq!(second_born.name, "agent-1");
    assert_eq!(second_born.cursor, born.cursor);
    assert_eq!(second_born.through, born.through);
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
    let run = EXARCH
        .own(XdgKind::State)
        .and_then(|app| app.dir(CHILD_RUN))
        .unwrap();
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
