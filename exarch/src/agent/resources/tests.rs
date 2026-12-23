use super::*;
use crate::agent::Agent;
use crate::agent::testkit::*;
use crate::bus::{Command, Read, Rewrite};
use ral_core::process::SessionScope;
use ral_core::test_access::cancel_worker_for_cleanup;

fn probe_rows(session: &Agent) -> Vec<ProbeRow> {
    resource_rows(
        &session.body,
        session.engine(),
        &session.fleet,
        session.mailbox.address(),
    )
    .expect("an identity engine never disconnects")
}

fn row<'a>(rows: &'a [ProbeRow], name: &str) -> &'a ProbeRow {
    rows.iter()
        .find(|r| r.name == name)
        .unwrap_or_else(|| panic!("the fold must emit a `{name}` row"))
}

/// The survey stands on its command's take, so a resumed view shows it again.
#[test]
fn context_survey_records_a_display_commit() {
    use crate::record::{Control, Display, Record, Span};

    let mut session = Agent::for_test("system").unwrap();
    close_exchange(&mut session, "one", "answer");
    let handle = session.address();
    let post = handle.command(Command::Read(Read::Context)).unwrap();
    handle.command(Command::Rewrite(Rewrite::Close)).unwrap();
    assert_eq!(session.run(), crate::record::Cause::Ended);
    assert_eq!(session.end(crate::record::Cause::Ended), [] as [String; 0]);
    let commits = crate::bus::commits(session.seam());
    let survey = commits.iter().find_map(|commit| match commit.values()[..] {
        [
            Record::Control(Control::Taken { posts }),
            Record::Display(Display::Context { rows }),
        ] if posts.iter().eq([&post]) => Some(rows),
        _ => None,
    });
    let rows = survey.expect("the survey and its take-up commit together");
    let spans = rows.iter().map(|row| (row.span, row.role));
    assert!(spans.eq([
        (Span::single(1), crate::record::Role::User),
        (Span::single(2), crate::record::Role::Assistant),
    ]));
}

/// A stopping worker counts against the running cap; the inbox is counted,
/// never drained; an idle source keeps its zero row.
#[test]
fn resource_rows_survey_the_agents_accumulators() {
    let held = HeldWorker::new("test-resources-hold");
    let builtins = held.builtins();
    let mut session = dressed_trunk(move |runtime| {
        runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS);
        runtime.install_captured_builtins(&builtins);
    });
    let _release = held.release_on_drop();
    let run = |session: &mut Agent, source: &str| {
        let ran = session.ral(&SessionScope::default().child(), source, 30);
        assert!(!ran.failed, "{}", ran.text);
    };
    run(
        &mut session,
        "spawn \"blocker\" { test-clear-block-forever }\n\
         let h_stop = spawn \"stopping\" { test-resources-hold }",
    );
    held.wait_entered();
    run(
        &mut session,
        "cancel $h_stop; let h_seven = spawn \"seven\" { return 7 }",
    );
    let reached = || {
        let rows = session.engine().read(|t| t.workers()).unwrap();
        let any = |state: fn(&WorkerState) -> bool| rows.iter().any(|w| state(&w.state));
        (any(|state| matches!(state, WorkerState::Running))
            && any(|state| matches!(state, WorkerState::Stopping))
            && any(|state| matches!(state, WorkerState::Ready(_))))
        .then_some(())
    };
    ral_core::test_helper::eventually(std::time::Duration::from_secs(10), reached)
        .expect("each worker reaches its state");

    let alone = probe_rows(&session);
    let before = row(&alone, "bindings.count").current;
    let idle = row(&alone, "agents.idle").current;
    assert_eq!(idle, crate::agent::fleet::HELPER_IDLE.as_secs());
    run(&mut session, "let probe_marker = 1");
    session.address().steer("hold".into(), None).unwrap();
    let peer = helper_of(&session.fleet, &session.mailbox, "peer");
    let note = |_| {
        let text = "fixture message".into();
        crate::record::NonEmpty::one(crate::record::Forensic::SystemNote { text }.into())
    };
    peer.mailbox
        .message(session.address(), "go on", note)
        .unwrap();
    let depths = session.address().source_depths();
    let record = session.run_dir().open(crate::record::RECORD).unwrap();
    let record_bytes = record.metadata().unwrap().len();
    let rows = probe_rows(&session);
    for (name, current) in [
        ("bindings.count", before + 1),
        ("workers.running", 2),
        ("workers.settled", 1),
        // Shell-only work has not entered the model's view.
        ("log.events", 0),
        ("disk.run_dir", record_bytes),
        ("inbox[user]", 1),
        ("inbox[message]", 1),
        ("inbox[agent]", 0),
    ] {
        assert_eq!(row(&rows, name).current, current, "{name}");
    }
    let running = row(&rows, "workers.running");
    assert_eq!(running.cap, Some(shell_eval::LIVE_WORKER_CAP as u64));
    let settled = row(&rows, "workers.settled").note.as_deref();
    assert!(settled.is_some_and(|note| note.contains("ral calls")));
    assert_eq!(session.address().source_depths(), depths);
    for entry in workers(&session) {
        cancel_worker_for_cleanup(&entry.handle);
    }
}

/// Only a known window freshly measured shows tokens, at the trigger that
/// forces an eviction; otherwise the bytes carry the cap `evict` falls back to.
#[test]
fn pressure_is_told_in_tokens_only_where_they_are_known() {
    let known = pressure_rows(Some(12_345), 4_096, Some(200_000));
    let tokens = row(&known, "context.tokens");
    assert_eq!(tokens.current, 12_345);
    assert_eq!(tokens.cap, Some(eviction_trigger(200_000)));
    assert_eq!(tokens.policy, Policy::Evict);
    assert!(tokens.note.as_deref().is_some_and(|n| n.contains("200000")));
    let bytes = row(&known, "log.bytes");
    assert_eq!((bytes.current, bytes.cap), (4_096, None));

    let unknown_window = probe_rows(&Agent::for_test("system").unwrap());
    for rows in [pressure_rows(None, 4_096, Some(200_000)), unknown_window] {
        assert!(!rows.iter().any(|r| r.name == "context.tokens"));
        let bytes = row(&rows, "log.bytes");
        assert_eq!(bytes.cap, Some(EVICT_THRESHOLD as u64));
        assert_eq!(bytes.policy, Policy::Evict);
    }
}
