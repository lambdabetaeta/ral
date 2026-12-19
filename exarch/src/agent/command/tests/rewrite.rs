//! The refusal arms of the session commands: each leaves the context as it
//! was and says so once.

use super::{line, take};
use crate::agent::Agent;
use crate::agent::testkit::{close_exchange, ral_call};
use crate::bus::{Command, Emitter, Read, Rewrite};
use crate::record::{AgentLog, Control, Forensic, Memory, Record, Transcript, Voice};
use genai::chat::{ChatMessage, ContentPart};

fn emitter(session: &Agent) -> (Emitter, crate::bus::BusReceiver) {
    let (tx, rx) = crate::bus::channel();
    (Emitter::new(tx, session.id()), rx)
}

fn owe_a_tool_result(session: &mut Agent) {
    let log = &mut session.body.log;
    log.append_user("unfinished".into(), None, Voice::Human, None)
        .unwrap();
    log.append_assistant(
        ChatMessage::assistant(vec![ContentPart::ToolCall(ral_call("owed", "pwd"))]),
        None,
    )
    .unwrap();
}

#[test]
fn a_refused_clear_reports_after_its_take_without_sync() {
    use crate::bus::Signal;
    let mut session = Agent::for_test("system").unwrap();
    owe_a_tool_result(&mut session);
    let handle = session.handle();
    let clear = handle.command(Command::Rewrite(Rewrite::Clear)).unwrap();
    let close = handle.command(Command::Rewrite(Rewrite::Close)).unwrap();
    let recorder = session.recorder();
    let before = recorder.sync_count();
    let (emit, rx) = emitter(&session);
    let _teardown = session.run(&emit);
    let commits: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|signal| match signal {
            Signal::Commit(_, commit) => Some(commit),
            _ => None,
        })
        .collect();
    let [taken, refusal, take_close, closed, ended] = commits.as_slice() else {
        panic!("clear must take before reporting its refusal: {commits:?}");
    };
    for (commit, post) in [(taken, clear), (take_close, close)] {
        assert!(
            matches!(line(commit).as_slice(), [Record::Control(Control::Taken { posts })]
            if posts.iter().copied().eq([post]))
        );
    }
    assert!(
        matches!(line(refusal).as_slice(), [Record::Forensic(Forensic::Error { text })] if text.starts_with("clear failed:"))
    );
    assert!(matches!(
        line(closed).as_slice(),
        [Record::Forensic(Forensic::SessionClosed)]
    ));
    assert!(matches!(
        line(ended).as_slice(),
        [Record::Forensic(Forensic::SessionEnded)]
    ));
    assert_eq!(recorder.sync_count(), before);
}

#[test]
fn evict_sheds_the_older_context_once_the_session_is_ready() {
    let mut session = Agent::for_test("system").unwrap();
    for n in 0..4 {
        close_exchange(
            &mut session,
            &format!("question {n} {}", "x".repeat(2000)),
            &"y".repeat(2000),
        );
    }
    let before = session.body.log.context().history_bytes();
    let (emit, _rx) = emitter(&session);
    let (post, syncs, commits) = take(&mut session, Command::Rewrite(Rewrite::Evict), &emit);
    assert_eq!(syncs, 0);
    let [commit] = commits.as_slice() else {
        panic!("one evict line: {commits:?}");
    };
    assert!(matches!(line(commit).as_slice(), [
        Record::Control(Control::Taken { posts }), Record::Transcript(Transcript::Evicted(_)),
    ] if posts.iter().copied().eq([post])));
    assert!(session.body.log.context().history_bytes() < before);
}

#[test]
fn evict_without_a_cut_or_while_owing_a_result_takes_without_sync() {
    for owed in [false, true] {
        let mut session = Agent::for_test("system").unwrap();
        if owed {
            owe_a_tool_result(&mut session);
        }
        let (emit, _rx) = emitter(&session);
        let (post, syncs, commits) = take(&mut session, Command::Rewrite(Rewrite::Evict), &emit);
        assert_eq!(syncs, 0);
        let [commit] = commits.as_slice() else {
            panic!("one evict line: {commits:?}");
        };
        let records = line(commit);
        let [Record::Control(Control::Taken { posts }), tail @ ..] = records.as_slice() else {
            panic!("eviction must take: {records:?}");
        };
        assert!(posts.iter().copied().eq([post]));
        if owed {
            assert!(
                matches!(tail, [Record::Forensic(Forensic::Error { text })] if text.contains("tool results are pending"))
            );
        } else {
            assert!(tail.is_empty(), "there is nothing to evict");
        }
    }
}

#[test]
fn rewind_takes_and_records_the_rewind_or_refusal_without_sync() {
    let mut session = Agent::for_test("system").unwrap();
    close_exchange(&mut session, "keep", "answer");
    close_exchange(&mut session, "rewind", "answer");
    let (emit, _rx) = emitter(&session);
    for anchor in [99, 3] {
        let (post, syncs, commits) = take(
            &mut session,
            Command::Rewrite(Rewrite::Rewind(anchor)),
            &emit,
        );
        assert_eq!(syncs, 0);
        let [commit] = commits.as_slice() else {
            panic!("one rewind line: {commits:?}");
        };
        let records = line(commit);
        let [Record::Control(Control::Taken { posts }), outcome] = records.as_slice() else {
            panic!("rewind takes with its outcome: {records:?}");
        };
        assert!(posts.iter().copied().eq([post]));
        if anchor == 99 {
            assert!(
                matches!(outcome, Record::Forensic(Forensic::Error { text }) if text.contains("turn 99"))
            );
        } else {
            assert!(matches!(
                outcome,
                Record::Transcript(Transcript::Rewound { anchor: 3 })
            ));
        }
    }
}

/// The human's own name is taken, so the session cannot open: it says so and
/// adds no agent.
#[test]
fn a_hatch_that_cannot_open_a_session_reports_and_opens_nothing() {
    let mut session = Agent::for_test("system").unwrap();
    let sessions = session.fleet.launch.sessions_root.clone();
    let (emit, _rx) = emitter(&session);
    let name = session.handle().0.name.clone();
    let (post, syncs, commits) = take(
        &mut session,
        Command::Read(Read::Hatch {
            memory: Memory::Amnemon,
            name: Some(name),
        }),
        &emit,
    );
    assert_eq!(syncs, 0);
    let [taken, refusal] = commits.as_slice() else {
        panic!("take, then refusal: {commits:?}");
    };
    assert!(
        matches!(line(taken).as_slice(), [Record::Control(Control::Taken { posts })]
        if posts.iter().copied().eq([post]))
    );
    assert!(
        matches!(line(refusal).as_slice(), [Record::Forensic(Forensic::Error { text })]
        if text.contains("could not open a session"))
    );
    assert_eq!(AgentLog::human_children(&sessions).unwrap().len(), 1);
    assert_eq!(session.fleet.registry.live().len(), 1);
}
