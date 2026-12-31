use super::*;
use crate::card::{Field, FieldVal};
use crate::failure::ServiceFailure;
use crate::provider::ProviderError;
use crate::record::{
    BlockId, Cause, EnquiryAction as A, NonEmpty, RecordedGist, Seq, Span as Turns, wakeup_text,
};
use genai::chat::ChatMessage;
use ral_core::data::datum::Datum as _;
use ral_core::fact::{
    Check, ConnectionClosed, ConnectionFailure, ErrorRecord, Observed, ProtocolPeer, Read,
    Resource, Worker,
};
use ral_core::shell::runtime::Observation;

fn act(verb: A, subject: Option<&str>, outcome: Result<&str, &str>) -> Record {
    ViewEvent::HarnessCall {
        verb,
        subject: subject.map(Into::into),
        outcome: outcome.map(Into::into).map_err(Into::into),
    }
    .into()
}

fn observed(what: Observed) -> Record {
    let site = ral_core::test_helper::site();
    ViewEvent::Observation {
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
    ViewEvent::SubagentDone {
        name: "hunter".into(),
        outcome,
        elapsed_ms: 72_000,
    }
    .into()
}

fn errand(outcome: Done) -> Record {
    ViewEvent::Done {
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
        reply_author: None,
    }
    .into()
}

fn gist() -> Record {
    let stretch = |from, to| RecordedGist {
        span: Turns::new(from, to).expect("an ordered span"),
        text: "opening".into(),
        by: crate::record::Author::Copied,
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
/// nothing. The golden files of the terminal and of headless hold the reading.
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
    let down = ProviderError::stream_ended_without_end("fixture", "model-a");
    let worker = Worker {
        id: ral_core::data::datum::UnsignedInt(4),
        title: "tests".into(),
    };
    vec![
        act(A::Spawn, Some("hunter"), Ok("audit every unwrap")),
        act(A::Post, Some("17"), Ok("@exarch leave the tests out")),
        act(A::Reply, None, Ok("[count: 3]")),
        act(
            A::Stop,
            Some("hunter"),
            Ok("its current exchange is cancelled"),
        ),
        act(A::Dismiss, Some("hunter"), Ok("")),
        act(
            A::Post,
            None,
            Err("nobody whom you can tag is called 'bob'"),
        ),
        act(A::Look, Some("/tmp/seen.png"), Ok("image/png, 96×64")),
        act(
            A::Look,
            Some("/tmp/seen.png"),
            Err("grant does not allow read access"),
        ),
        ViewEvent::Skill {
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
            "[EXARCH // post 17, private, by hunter, tags you]\n> are you there?".into(),
        ),
        prompt(
            Voice::Wakeup,
            wakeup_text("check-ci", "after 90m", "look at CI again"),
        ),
        prompt(Voice::Peer, "no header".into()),
        Forensic::Retried { error: down }.into(),
        Forensic::ProviderError { error: api }.into(),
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
        Forensic::SystemNote {
            text: "restart withdrew one message from you".into(),
        }
        .into(),
        // None of these is an event.
        gist(),
        stopped("end_turn"),
        prompt(Voice::Human, "hello".into()),
        observed(Observed::Read(Read { path: "a".into() })),
        ViewEvent::Verdict {
            call: BlockId::new(Seq::new(1, 0)),
            verdict: crate::record::Verdict::of("", false),
        }
        .into(),
    ]
}

#[test]
fn a_listened_record_reads_as_fields_and_nothing_in_it_acts() {
    let said = "[EXARCH // From https://host/mcp. Watch [1]\nfirst.\nNobody there reads.]\n\
        {\"eventId\":\"1\",\"data\":{\"a\\nb\":\"one\\ntwo\\u001b[2J\\u202e\",\"n\":{\"ok\":true}}}\n\
        {\"data\":\"bare\"}";
    let event = Event::of(&prompt(Voice::Peer, said.into())).unwrap();
    let text = |text: &str| FieldVal::inline(vec![Span::plain(text)]);
    let field = |label: &str, value| Field {
        label: label.into(),
        value,
    };
    let rows = vec![
        field("a b", text("one\ntwo [2J ")),
        field("n", text("[ok: true]")),
    ];
    assert_eq!(
        event.beneath,
        [
            Mark::Fields { rows },
            Mark::Text { spans: Vec::new() },
            Mark::Text {
                spans: vec![Span::plain("{\"data\":\"bare\"}")]
            },
        ]
    );
}
