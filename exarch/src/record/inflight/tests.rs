use super::*;
use crate::bus::surface_notice;
use crate::card::Diff;
use crate::failure::{AgentFailure, ExarchFailure, RecordingFailure};
use crate::record::{
    Authored, Birth, BirthKind, Cause, Forensic, LocalRow, LocalTranscript, ModelSelection,
    NonEmpty, RECORD, Seq, SideRow, Started, Status, commit_line, notice, parse_line,
};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum as _;
use ral_core::fact::{
    Check, Command, CommandOrigin, Done, ErrorRecord, Grep, IoCause, IoKind, IoLeaf, Observation,
    Observed, OsFailure, Read, Reason, Resource, Worker, WorkerId,
};
use ral_core::own::OwnDir;
use ral_core::path::Visibility;
use ral_core::process::CancelCause;
use ral_core::protocol::RecordedGrants;
use ral_core::shell::runtime::DoneEvent;
use std::io::{Seek as _, SeekFrom, Write as _};
use std::iter::successors;
use std::time::Duration;
use strum::VariantArray as _;

fn seen(what: Observed) -> SideRow {
    ViewEvent::Observation {
        value: Observation {
            site: ral_core::test_helper::site(),
            start: 0,
            end: 0,
            dir: "/work".into(),
            principal: None,
            what,
        }
        .encode(),
        deferred: false,
    }
    .into()
}

fn read(path: &str) -> SideRow {
    seen(Observed::Read(Read { path: path.into() }))
}

fn change(path: &str, outcome: WriteOutcome, diff: Option<Diff>) -> SideRow {
    ViewEvent::Change {
        change: Change {
            path: path.into(),
            outcome,
            diff,
        },
        deferred: false,
    }
    .into()
}

// The one construction of an act's row.
fn enquiry(verb: EnquiryAction, subject: Option<&str>, failed: bool) -> SideRow {
    let outcome = if failed {
        Err(String::new())
    } else {
        Ok(String::new())
    };
    ViewEvent::HarnessCall {
        verb,
        subject: subject.map(Into::into),
        outcome,
    }
    .into()
}

const ACTOR: AgentId = AgentId::new(0);

/// `agent`'s side rows on a line of their own.
fn local(agent: AgentId, rows: impl IntoIterator<Item = SideRow>) -> Line {
    let rows = rows.into_iter().map(|row| LocalRow::Authored(row.into()));
    Line::Local {
        agent,
        rows: NonEmpty::collect(rows).expect("a line holds a row"),
    }
}

fn rows(records: impl IntoIterator<Item = SideRow>) -> Line {
    local(ACTOR, records)
}

fn answer(lines: impl IntoIterator<Item = Line>, restarted: bool) -> String {
    let dir = OwnDir::for_test("in-flight").unwrap();
    let dispatch = Line::Local {
        agent: ACTOR,
        rows: NonEmpty::one(LocalRow::Authored(Authored::Transcript(
            LocalTranscript::ToolDispatched { id: "run".into() },
        ))),
    };
    let seal = |line: Line| {
        let mut bytes = commit_line(&line);
        let (sum, _) = parse_line(&bytes).expect("a written line unseals");
        bytes.push(b'\n');
        (sum, bytes)
    };
    let (sum, head) = seal(dispatch);
    let locus = Locus {
        seq: Seq::new(1, 0),
        bytes: 0..head.len() as u64,
        sum,
    };
    let mut file = dir.write_new(RECORD, &head, Visibility::Private).unwrap();
    let mut end = Cursor {
        commit: 1,
        end: head.len() as u64,
    };
    let _ = file.seek(SeekFrom::End(0)).unwrap();
    for (_, line) in lines.into_iter().map(seal) {
        file.write_all(&line).unwrap();
        end.commit += 1;
        end.end += line.len() as u64;
    }
    evidence(
        &mut file,
        &dir.path().join(RECORD),
        end,
        &BTreeMap::from([(ACTOR, locus)]),
        restarted,
    )
    .unwrap()
    .remove(&ACTOR)
    .unwrap()
}

fn act_lines(restarted: bool) -> String {
    use EnquiryAction as A;
    let child = Some(AgentId::new(23));
    let mut told = String::new();
    let mut next = Some(A::Spawn);
    while let Some(act) = next {
        let (subject, born);
        (subject, born, next) = match act {
            A::Spawn => (Some("hunter"), child, Some(A::New)),
            A::New => (Some("scratch"), child, Some(A::Branch)),
            A::Branch => (Some("fork"), child, Some(A::Stop)),
            A::Stop => (Some("hunter"), None, Some(A::Dismiss)),
            A::Dismiss => (Some("hunter"), None, Some(A::Message)),
            A::Message => (Some("hunter"), None, Some(A::Schedule)),
            A::Schedule => (Some("check-ci"), None, Some(A::Unschedule)),
            A::Unschedule => (Some("check-ci"), None, Some(A::Reply)),
            A::Reply => (None, None, Some(A::Pin)),
            A::Pin => (Some("two\r\nlines"), None, Some(A::Unpin)),
            A::Unpin => (Some("plan"), None, Some(A::Gist)),
            A::Gist => (Some("4–18"), None, Some(A::Look)),
            A::Look => (Some("/tmp/seen.png"), None, Some(A::McpCall)),
            A::McpCall => (
                Some("'search' at https://mcp.example.com/mcp"),
                None,
                Some(A::Config),
            ),
            A::Config => (Some("your global config.ral"), None, Some(A::Give)),
            A::Give => (Some("poster.pdf"), None, None),
        };
        writeln!(told, "{}", act_line(act, subject, born, restarted)).unwrap();
    }
    told
}

fn witnessed(restarted: bool) -> String {
    let command = |status| {
        let argv = ["test".into(), "a b".into()];
        let io = ral_core::fact::AuditIo::default();
        let origin = CommandOrigin::External;
        seen(Observed::Command(Command::new(
            "cargo", argv, status, origin, io, None,
        )))
    };
    let fields = BTreeMap::from(
        [("op", "read"), ("path", "/etc/shadow")].map(|(k, v)| (k.into(), v.into())),
    );
    let effects = [
        read("readme"),
        read("readme"),
        command(0),
        command(101),
        seen(Observed::Grep(Grep {
            scope: "src".into(),
            pattern: "unwrap".into(),
        })),
        seen(Observed::Check(Check::new(Resource::Fs, fields))),
        seen(Observed::Worker(Worker {
            id: ral_core::data::datum::UnsignedInt(4),
            title: "tests".into(),
        })),
        change(
            "edited\r\nfile",
            WriteOutcome::Committed,
            Some(Diff::between("old\n", "new\nadded\n")),
        ),
        change("opaque", WriteOutcome::Committed, None),
        change("aborted", WriteOutcome::Aborted, None),
        change("failed", WriteOutcome::Failed, None),
        enquiry(EnquiryAction::Schedule, Some("check-ci"), false),
        enquiry(EnquiryAction::Message, Some("bob"), true),
        enquiry(EnquiryAction::Reply, None, true),
    ];
    // Neither of these is a witness.
    let none = [
        ViewEvent::Observation {
            value: FOValue::Unit,
            deferred: false,
        }
        .into(),
        Forensic::Cancelled.into(),
    ];
    answer([rows(none), rows(effects)], restarted)
}

fn born(restarted: bool) -> String {
    let sibling = AgentId::new(9);
    let birth = Line::Decision(Decision::Birth(Birth {
        child: AgentId::new(23),
        actor: ACTOR,
        started: Started {
            name: "newborn".into(),
            selected: ModelSelection::for_test("test"),
            grants: RecordedGrants::default(),
            began: None,
        },
        kind: BirthKind::Helper {
            task: "task".into(),
            memory: crate::record::Memory::Amnemon,
        },
        system: "system".into(),
        rows: vec![enquiry(EnquiryAction::Spawn, Some("newborn"), false)],
    }));
    let lines = [
        local(sibling, [read("not the actor's observation")]),
        birth,
        local(
            sibling,
            [enquiry(
                EnquiryAction::Message,
                Some("not the actor's"),
                false,
            )],
        ),
        rows([
            enquiry(EnquiryAction::Pin, Some("plan"), false),
            enquiry(EnquiryAction::Reply, None, false),
        ]),
    ];
    answer(lines, restarted)
}

/// Effects of both kinds count against the limit; acts do not.
fn capped() -> String {
    let second = [
        change("last", WriteOutcome::Committed, None),
        read("omitted-witness"),
        enquiry(EnquiryAction::Schedule, Some("paper"), false),
    ];
    let first = (0..WITNESS_LIMIT - 1).map(|n| read(&format!("witness-{n}")));
    answer([rows(first), rows(second)], false)
}

fn surface_notices() -> String {
    let after = |outcome: &Done| match outcome {
        Done::Ok(()) => Some(Done::Err(ErrorRecord {
            frame: "cargo".into(),
            message: "exited with status 101".into(),
            status: std::num::NonZeroU8::MIN,
            site: ral_core::test_helper::site(),
        })),
        Done::Err(_) => Some(Done::Exited(3)),
        Done::Exited(_) => Some(Done::Stopped(CancelCause::VARIANTS[0])),
        Done::Stopped(cause) => CancelCause::VARIANTS
            .iter()
            .skip_while(|&v| v != cause)
            .nth(1)
            .map(|&next| Done::Stopped(next))
            .or_else(|| Some(Done::Panic("index out of bounds".into()))),
        Done::Panic(_) => None,
    };
    successors(Some(Done::Ok(())), after)
        .map(|outcome| {
            let (id, title) = (WorkerId(4), "tests".into());
            surface_notice(Some(&DoneEvent {
                id,
                title,
                elapsed_ms: 47_000,
                outcome,
            }))
        })
        .fold(surface_notice(None) + "\n", |told, line| {
            told + &line + "\n"
        })
}

fn status_notices() -> String {
    let after = |status: &Status<()>| match status {
        Status::Replied(()) => Some(Status::Failed(Cause::NoReply)),
        Status::Failed(_) => Some(Status::Stopped),
        Status::Stopped => None,
    };
    successors(Some(Status::Replied(())), after)
        .map(|status| notice("hunter", &status, Duration::from_secs(72)) + "\n")
        .collect()
}

fn refusals() -> String {
    use AgentFailure as F;
    let name = || String::from("hunter");
    let lost = || RecordingFailure::Recording {
        record: "log".into(),
        stage: crate::failure::RecordingStage::Sync,
        cause: IoCause::new(IoLeaf::Os(OsFailure {
            kind: IoKind::PermissionDenied,
            raw: None,
            detail: None,
        })),
    };
    let after = |failure: &F| {
        Some(match failure {
            F::NoFuel => F::NameMalformed("bad name".into()),
            F::NameMalformed(_) => F::NameTaken(name()),
            F::NameTaken(_) => F::UnknownProviderRole {
                name: "fast".into(),
                offered: Vec::new(),
            },
            F::UnknownProviderRole { offered, .. } if offered.is_empty() => {
                F::UnknownProviderRole {
                    name: "fast".into(),
                    offered: vec!["small".into(), "strong".into()],
                }
            }
            F::UnknownProviderRole { .. } => F::NotDescendant(name()),
            F::NotDescendant(_) => F::NotOwned(name()),
            F::NotOwned(_) => F::SelfMessage(name()),
            F::SelfMessage(_) => F::NoLiveAgent(name()),
            F::NoLiveAgent(_) => F::Ended(name()),
            F::Ended(_) => F::Resting {
                name: name(),
                parent: "main".into(),
            },
            F::Resting { .. } => F::NoReturnRecipient,
            F::NoReturnRecipient => F::AlreadyReplied,
            F::AlreadyReplied => F::AskedAgain,
            F::AskedAgain => F::AtRest,
            F::AtRest => F::Listener,
            F::Listener => F::Listens(name()),
            F::Listens(_) => F::NotStarted(CancelCause::Interrupted),
            F::NotStarted(_) => F::ReplyPending(name()),
            F::ReplyPending(_) => F::ReplyAbsent(name()),
            F::ReplyAbsent(_) => F::ReplyStopped(name()),
            F::ReplyStopped(_) => F::ReplyFailed {
                name: name(),
                cause: Box::new(Cause::NoReply),
            },
            F::ReplyFailed { .. } => F::ReplyUnavailable {
                name: name(),
                cause: lost(),
            },
            F::ReplyUnavailable { .. } => F::QueuedUnsynced {
                name: name(),
                cause: lost(),
            },
            F::QueuedUnsynced { .. } => F::ListenGrant("`allow` is silent about env".into()),
            F::ListenGrant(_) => F::Unproposed("it says that already".into()),
            F::Unproposed(_) => return None,
        })
    };
    successors(Some(F::NoFuel), after)
        .map(|failure| {
            let reason = Reason::host(&ExarchFailure::Agent(failure));
            ral_core::Error::new(reason).plain() + "\n"
        })
        .collect()
}

/// Every word here is read by the model: a change to words.txt changes what it is told.
#[test]
fn the_words_the_model_reads() {
    let told = [
        ("act_line", act_lines(false)),
        ("act_line, restarted", act_lines(true)),
        ("evidence", witnessed(false)),
        ("evidence, restarted", witnessed(true)),
        ("evidence of a birth", born(false)),
        ("evidence of a birth, restarted", born(true)),
        ("evidence past the limit", capped()),
        ("evidence of nothing", answer([], false)),
        ("evidence of nothing, restarted", answer([], true)),
        ("surface_notice", surface_notices()),
        ("notice", status_notices()),
        ("refusals", refusals()),
    ]
    .map(|(title, section)| format!("## {title}\n{}\n", section.trim_end()))
    .join("\n");
    assert_eq!(told, include_str!("words.txt"));
}
