use super::*;
use crate::card::{Diff, FieldVal};
use crate::failure::ServiceFailure;
use crate::provider::ProviderError;
use crate::record::AgentId;
use crate::record::{
    BlockId, Cause, EnquiryAction as A, NonEmpty, Seq, Span as Turns, Stretch, message_text,
    wakeup_text,
};
use genai::chat::ChatMessage;
use ral_core::data::datum::Datum as _;
use ral_core::fact::{
    Check, ConnectionClosed, ConnectionFailure, ErrorRecord, Observed, ProtocolPeer, Read,
    Resource, Worker,
};
use ral_core::shell::runtime::Observation;
use std::fmt::Write as _;

fn act(verb: A, subject: Option<&str>, outcome: Result<&str, &str>) -> Record {
    Display::HarnessCall {
        verb,
        subject: subject.map(Into::into),
        outcome: outcome.map(Into::into).map_err(Into::into),
    }
    .into()
}

fn observed(what: Observed) -> Record {
    let site = ral_core::test_helper::site();
    Display::Observation {
        value: Observation::instant(site, "/work".into(), None, what).encode(),
        deferred: false,
    }
    .into()
}

fn prompt(voice: Voice, text: String) -> Record {
    Transcript::UserPrompt {
        turn: 1,
        text,
        voice,
    }
    .into()
}

fn helper(outcome: Status<()>) -> Record {
    Display::SubagentDone {
        name: "hunter".into(),
        outcome,
        elapsed_ms: 72_000,
    }
    .into()
}

fn errand(outcome: Done) -> Record {
    Display::Done {
        id: 4,
        title: "tests".into(),
        elapsed_ms: 47_000,
        outcome,
    }
    .into()
}

fn stopped(reason: &str) -> Record {
    Transcript::AssistantMessage {
        turn: 1,
        message: ChatMessage::assistant(""),
        stop_reason: Some(reason.into()),
        thinker: None,
    }
    .into()
}

fn gist(by: Author) -> Record {
    let stretch = |from, to| Stretch {
        span: Turns::new(from, to).expect("an ordered span"),
        text: "opening".into(),
        by,
    };
    Transcript::Gisted {
        gists: NonEmpty {
            first: stretch(4, 9),
            rest: vec![stretch(10, 18)],
        },
    }
    .into()
}

fn fields() -> std::collections::BTreeMap<String, String> {
    [("op", "read"), ("path", "/etc/shadow")]
        .map(|(k, v)| (k.into(), v.into()))
        .into()
}

/// One record for each row of what a record reads as, and some that read as
/// nothing.
pub(crate) fn table() -> Vec<Record> {
    let lost = || {
        ral_core::carrier::Disconnect::Lost(ConnectionFailure::Closed(ConnectionClosed::Eof(
            ProtocolPeer::Engine,
        )))
    };
    let failed = ErrorRecord {
        frame: "cargo".into(),
        message: "exited with status 101".into(),
        status: std::num::NonZeroU8::MIN,
        site: ral_core::test_helper::site(),
    };
    let api = ProviderError::Api {
        model: "model-a".into(),
        cause: ServiceFailure {
            message: "HTTP 401".into(),
            status: Some(401),
            body: None,
        },
    };
    let stall = ProviderError::Truncated {
        cause: Box::new(crate::provider::CutShort::Stalled(ProviderError::Terminal(
            ServiceFailure::new("a silent stream"),
        ))),
    };
    let worker = Worker {
        id: ral_core::data::datum::UnsignedInt(4),
        title: "tests".into(),
    };
    vec![
        act(A::Spawn, Some("hunter"), Ok("audit every unwrap")),
        act(A::Message, Some("hunter"), Ok("leave the tests out")),
        act(A::Reply, None, Ok("[count: 3]")),
        act(
            A::Stop,
            Some("hunter"),
            Ok("its current exchange is cancelled"),
        ),
        act(A::Dismiss, Some("hunter"), Ok("")),
        act(A::Message, Some("bob"), Err("no live agent named 'bob'")),
        act(A::Look, Some("/tmp/seen.png"), Ok("image/png, 96×64")),
        act(
            A::Look,
            Some("/tmp/seen.png"),
            Err("grant does not allow read access"),
        ),
        Display::Skill {
            name: "exarch-sandbox".into(),
        }
        .into(),
        observed(Observed::Worker(worker)),
        observed(Observed::Check(Check::new(Resource::Fs, fields()))),
        helper(Status::Replied(())),
        helper(Status::Stopped),
        helper(Status::Failed(Cause::NoReply)),
        errand(Done::Ok(())),
        errand(Done::Panic("index out of bounds".into())),
        errand(Done::Err(failed)),
        prompt(
            Voice::Peer,
            message_text(AgentId::new(1), "hunter", "are you there?"),
        ),
        prompt(
            Voice::Wakeup,
            wakeup_text("check-ci", "after 90m", "look at CI again"),
        ),
        prompt(Voice::Peer, "no header".into()),
        Forensic::ProviderError { error: api }.into(),
        Forensic::ProviderError { error: stall }.into(),
        Forensic::Error {
            text: "unknown command".into(),
        }
        .into(),
        Forensic::TeardownFailed {
            failure: "still running".into(),
        }
        .into(),
        Forensic::EngineDisconnected { cause: lost() }.into(),
        Forensic::EngineReplacing { cause: lost() }.into(),
        Forensic::Cancelled.into(),
        stopped("content_filter"),
        Transcript::Rewound { anchor: 3 }.into(),
        Transcript::Cleared.into(),
        gist(Author::Copied),
        Forensic::SystemNote {
            text: "restart withdrew one message from you".into(),
        }
        .into(),
        // None of these is an event.
        gist(Author::Agent),
        stopped("end_turn"),
        prompt(Voice::Human, "hello".into()),
        observed(Observed::Read(Read { path: "a".into() })),
        Display::Verdict {
            call: BlockId::new(Seq::new(1, 0)),
            verdict: crate::record::Verdict::of("", false),
        }
        .into(),
    ]
}

fn read(record: &Record) -> String {
    let Some(event) = Event::of(record) else {
        return "-".into();
    };
    let joined = |spans: &[Span]| {
        spans
            .iter()
            .map(|span| span.text.as_str())
            .collect::<String>()
    };
    let mut line = format!("{} {}", event.sign.glyph(), joined(&event.head));
    for mark in &event.beneath {
        let beneath = match mark {
            Mark::Text { spans } => joined(spans),
            Mark::Fields { rows } => (rows.iter())
                .map(|row| {
                    let value = match &row.value {
                        FieldVal::Inline(spans) => joined(spans),
                        FieldVal::Readout(readout) => readout.plain(),
                    };
                    format!("{}={value}", row.label)
                })
                .collect::<Vec<_>>()
                .join("; "),
            Mark::Measure(_)
            | Mark::Diff {
                path: _,
                diff: Diff { .. },
            }
            | Mark::Raw { .. } => {
                panic!("no event has this beneath: {mark:?}")
            }
        };
        write!(line, " | {}", beneath.replace('\n', "\\n")).expect("writing to a String");
    }
    if let Some(remedy) = event.remedy {
        write!(line, " ! {remedy:?}").expect("writing to a String");
    }
    line
}

#[test]
fn what_each_record_reads_as() {
    let told: String = table().iter().map(|record| read(record) + "\n").collect();
    assert_eq!(told, include_str!("events.txt"));
}
