//! The refusal arms of the session commands: each leaves the context as it
//! was and says so once.

use super::take;
use crate::agent::Agent;
use crate::agent::testkit::close_exchange;
use crate::bus::{Command, ContextRead, ContextRewrite};
use crate::record::{Control, Forensic, Memory, RECORD, Record, Transcript, recover};

/// A rewind forgets what the model was told of the turns it withdraws; a
/// refused one forgets nothing.
#[test]
fn rewind_takes_and_records_the_rewind_or_refusal_without_sync() {
    let mut session = Agent::for_test("system").unwrap();
    close_exchange(&mut session, "keep", "answer");
    close_exchange(&mut session, "rewind", "answer");
    let nudged = |session: &mut Agent| {
        let facts = crate::agent::nudge::Facts {
            must_reply: false,
            pinned: Some("pin".into()),
            quiet: true,
        };
        let body = &mut session.body;
        let finished = Ok(&crate::agent::outcome::Outcome::Complete);
        body.nudges.react(finished, &facts, &body.log).is_some()
    };
    assert!(nudged(&mut session));
    for (anchor, rewinds) in [(99, false), (3, true)] {
        let (post, syncs, commits) = take(
            &mut session,
            Command::ContextRewrite(ContextRewrite::Rewind(anchor)),
        );
        assert_eq!(syncs, 0);
        let [commit] = commits.as_slice() else {
            panic!("one rewind line: {commits:?}");
        };
        let records = commit.values();
        let [Record::Control(Control::Taken { posts }), outcome] = records.as_slice() else {
            panic!("rewind takes with its outcome: {records:?}");
        };
        assert!(posts.iter().copied().eq([post]));
        assert!(
            match outcome {
                Record::Forensic(Forensic::Error { text }) =>
                    !rewinds
                        && text.contains("there is no turn 99; the earliest turn that stands is 1"),
                Record::Transcript(Transcript::Rewound { anchor: 3 }) => rewinds,
                _ => false,
            },
            "{outcome:?}"
        );
        assert_eq!(nudged(&mut session), rewinds);
    }
    let rows = session.body.log.context().rows();
    assert!(rows.iter().map(|row| row.span.from()).eq([1, 2]));
}

/// The human's own name is taken, so the session cannot open: it says so and
/// adds no agent.
#[test]
fn a_failed_open_command_reports_and_opens_nothing() {
    let mut session = Agent::for_test("system").unwrap();
    let name = session.address().name().to_owned();
    let (post, syncs, commits) = take(
        &mut session,
        Command::ContextRead(ContextRead::Open {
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
    assert_eq!(session.fleet.log.living().len(), 1);
}
