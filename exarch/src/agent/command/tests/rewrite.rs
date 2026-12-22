//! The refusal arms of the session commands: each leaves the context as it
//! was and says so once.

use super::{clear_then_close, take};
use crate::agent::Agent;
use crate::agent::testkit::{close_exchange, ral_call};
use crate::bus::{Command, Read, Rewrite};
use crate::record::{
    Commit, Control, Forensic, Memory, RECORD, Record, Transcript, Voice, recover,
};
use genai::chat::{ChatMessage, ContentPart};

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
fn a_refused_clear_reports_on_its_take_line_without_its_own_sync() {
    let mut session = Agent::for_test("system").unwrap();
    owe_a_tool_result(&mut session);
    let (refusal, syncs) = clear_then_close(session);
    assert!(
        matches!(&refusal.values()[1..], [Record::Forensic(Forensic::Error { text })] if text.starts_with("cannot clear:"))
    );
    assert_eq!(syncs, [refusal.number() + 1], "only the close pays S6");
}

/// Returns /evict's single, unsynced take-and-outcome line.
fn evict_line(session: &mut Agent) -> Commit {
    let (post, syncs, mut commits) = take(session, Command::Rewrite(Rewrite::Evict));
    assert_eq!(syncs, 0);
    let (Some(commit), None) = (commits.pop(), commits.pop()) else {
        panic!("one evict line");
    };
    assert!(
        matches!(commit.values().first(), Some(Record::Control(Control::Taken { posts }))
        if posts.iter().copied().eq([post])),
        "eviction must take first"
    );
    commit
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
    let commit = evict_line(&mut session);
    assert!(matches!(
        &commit.values()[1..],
        [Record::Transcript(Transcript::Evicted(_))]
    ));
    assert!(session.body.log.context().history_bytes() < before);
}

#[test]
fn evict_without_a_cut_only_takes() {
    let mut session = Agent::for_test("system").unwrap();
    assert_eq!(evict_line(&mut session).values().len(), 1);
}

#[test]
fn evict_while_owing_a_result_is_refused() {
    let mut session = Agent::for_test("system").unwrap();
    owe_a_tool_result(&mut session);
    assert!(matches!(
        &evict_line(&mut session).values()[1..],
        [Record::Forensic(Forensic::Error { text })] if text.contains("tool results are pending")
    ));
}

#[test]
fn rewind_takes_and_records_the_rewind_or_refusal_without_sync() {
    let mut session = Agent::for_test("system").unwrap();
    close_exchange(&mut session, "keep", "answer");
    close_exchange(&mut session, "rewind", "answer");
    for anchor in [99, 3] {
        let (post, syncs, commits) = take(&mut session, Command::Rewrite(Rewrite::Rewind(anchor)));
        assert_eq!(syncs, 0);
        let [commit] = commits.as_slice() else {
            panic!("one rewind line: {commits:?}");
        };
        let records = commit.values();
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
    let name = session.address().name().to_owned();
    let (post, syncs, commits) = take(
        &mut session,
        Command::Read(Read::Hatch {
            memory: Memory::Amnemon,
            name: Some(name),
        }),
    );
    assert_eq!(syncs, 0);
    let [refusal] = commits.as_slice() else {
        panic!("one take-and-refusal line: {commits:?}");
    };
    assert!(matches!(refusal.values().as_slice(), [
        Record::Control(Control::Taken { posts }), Record::Forensic(Forensic::Error { text }),
    ] if posts.iter().copied().eq([post]) && text.contains("could not open a session")));
    let dir = session.run_dir();
    let saved = recover::scan(dir.open(RECORD).unwrap(), dir).unwrap();
    assert!(
        saved
            .replay
            .forest()
            .iter()
            .map(|(id, _)| id)
            .eq([session.id()])
    );
    assert_eq!(session.fleet.registry.live().len(), 1);
}
