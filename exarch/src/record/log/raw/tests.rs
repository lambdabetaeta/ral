//! Log lines round-trip if valid and are rejected otherwise.

use super::super::PhysicalLine;
use super::*;
use crate::card::{self, Card, Change, Diff, Field, FieldVal, FileDiff, Hunk, Mark, Measure};
use crate::card::{RawBytes, Readout};
use crate::card::{Row, Seg, Tag};
use crate::failure::{
    CredentialCause, CredentialFailure, CredentialStoreOperation, RecordingFailure, RefreshFailure,
    RefreshOutcome, RefreshTokenField, ServiceFailure,
};
use crate::policy::Profile;
use crate::provider::{Limit, ProviderError, Refusal, Tuning, UpstreamList, Usage};
use crate::record::tests::{DEEP, listening, on_a_tiny_stack, post_line};
use crate::record::*;
use crate::schedule::Cron;
use genai::ModelIden;
use genai::adapter::AdapterKind;
use genai::chat::{
    Binary, ChatMessage, ContentPart, CustomPart, MessageContent, MessageOptions, ToolCall,
    ToolResponse,
};
use ral_core::authority::grant::freeze::{PathBase, WrittenPath};
use ral_core::authority::grant::value::{Grant, Side, Target};
use ral_core::carrier::Disconnect;
use ral_core::data::FOValue;
use ral_core::fact::{
    ConnectionClosed, ConnectionFailure, DecodeCause, DecodeFailure, Done, ErrorFact, IoCause,
    IoLeaf, JsonInputFailure, ProtocolPeer, Reason, StateFailure, WriteOutcome,
};
use ral_core::path::CwdPath;
use ral_core::protocol::{Fault, RecordedGrants};
use std::time::Duration;

fn reads_back(line: &Line) {
    let (_, bytes) = seal(0, line);
    let back = PhysicalLine::parse(1, 0..bytes.len() as u64, &bytes)
        .unwrap_or_else(|error| panic!("{line:?}: {error:?}"));
    assert_eq!(format!("{:?}", back.line()), format!("{line:?}"));
}

fn line_of(row: LocalRow) -> Line {
    Line::Local {
        agent: AgentId::new(7),
        rows: NonEmpty::one(row),
    }
}

/// Lines of every shape the log holds.
pub(crate) fn sample_lines() -> Vec<Line> {
    let rows = local_rows().into_iter().map(line_of);
    decisions()
        .into_iter()
        .map(Line::Decision)
        .chain(rows)
        .collect()
}

fn says(parts: Vec<ContentPart>) -> ChatMessage {
    ChatMessage::assistant(MessageContent::from_parts(parts))
        .with_options(MessageOptions::default())
}

fn assistant(message: ChatMessage) -> LocalTranscript {
    LocalTranscript::AssistantMessage {
        turn: u64::MAX,
        message,
        stop_reason: Some("stop".into()),
        reply_author: None,
    }
}

fn custom(model_iden: Option<ModelIden>) -> ContentPart {
    ContentPart::Custom(CustomPart {
        model_iden,
        data: serde_json::json!({"x": [true, null, "text", u64::MAX, 1.5]}),
    })
}

#[test]
fn record_json_a_part_that_names_its_model_reads_back() {
    let model = ModelIden::new(AdapterKind::OpenAI, r#"a "b""#);
    reads_back(&line_of(
        Authored::Transcript(assistant(says(vec![custom(Some(model))]))).into(),
    ));
}

fn sandbox() -> Sandbox {
    let place = |sub: &str| WrittenPath {
        base: PathBase::Cwd,
        payload: sub.into(),
    };
    let read = |file: &str, grant| crate::policy::CapabilityFile {
        path: file.into(),
        uses: vec!["/used.ral".into()],
        grant,
        before: Vec::new(),
    };
    let bed = Grant {
        allow: Side {
            write: ral_core::authority::grant::value::listed([place("bed")]),
            ..Side::default()
        },
        ..Grant::default()
    };
    let programs = Grant {
        allow: Side {
            run: ral_core::authority::grant::value::listed([Target::Name("jq".into())]),
            ..Side::default()
        },
        ..Grant::default()
    };
    Sandbox {
        cwd: CwdPath::new(if cfg!(windows) { "C:/w" } else { "/w" }.into()).unwrap(),
        base: "read-only".into(),
        extend: Some(Box::new(read("/x.ral", bed))),
        restrict: vec![read("/r.ral", programs)],
    }
}

fn add(all: &mut Vec<LocalRow>, rows: impl IntoIterator<Item = impl Into<LocalRow>>) {
    all.extend(rows.into_iter().map(Into::into));
}

#[test]
fn every_local_row_reads_back() {
    for row in local_rows() {
        reads_back(&line_of(row));
    }
}

/// A field that says nothing is left out, so a line written before it reads back.
#[test]
fn an_empty_field_is_not_written() {
    let briefed = line_of(
        LocalControl::Briefed(Brief {
            brief: "b".into(),
            folders: Vec::new(),
            outcome: None,
            profile: None,
        })
        .into(),
    );
    let lasting = line_of(
        LocalControl::Briefed(Brief {
            brief: "b".into(),
            folders: vec![recorded_folder(None)],
            outcome: None,
            profile: None,
        })
        .into(),
    );
    let start = decisions().swap_remove(0);
    let Decision::Start {
        started,
        tools,
        place,
        system,
        ..
    } = start
    else {
        panic!("the first decision founds");
    };
    let start = Line::Decision(Decision::Start {
        started,
        tools,
        place,
        returns: false,
        machine: false,
        system,
    });
    let empty: [(Line, &[&str]); 3] = [
        (briefed, &["folders", "outcome", "profile"]),
        (lasting, &["withdrawn", "outcome", "profile"]),
        (start, &["returns", "machine"]),
    ];
    for (line, fields) in empty {
        let (_, bytes) = seal(0, &line);
        let text = String::from_utf8_lossy(&bytes);
        for field in fields {
            assert!(!text.contains(&format!("\"{field}\":")), "{text}");
        }
        reads_back(&line);
    }
}

#[test]
fn every_decision_reads_back() {
    for decision in decisions() {
        reads_back(&Line::Decision(decision));
    }
}

fn local_rows() -> Vec<LocalRow> {
    let mut all = Vec::new();
    let parts = vec![
        ContentPart::Text("text".into()),
        ContentPart::Binary(Binary::from_base64("image/png", "AA==", None)),
        ContentPart::Binary(Binary::from_url("image/png", "url", Some("name".into()))),
        ContentPart::ToolCall(ToolCall {
            call_id: "id".into(),
            fn_name: "fn".into(),
            fn_arguments: serde_json::json!({"z": u64::MAX, "a": null}),
            thought_signatures: Some(vec!["signature".into()]),
        }),
        ContentPart::ToolResponse(ToolResponse::new("id", "result")),
        ContentPart::ThoughtSignature("thought".into()),
        ContentPart::ReasoningContent("reasoning".into()),
        custom(None),
    ];
    let gists = NonEmpty::one(RecordedGist {
        span: Span::new(1, u64::MAX).unwrap(),
        text: "gist".into(),
        by: Author::Agent,
    });
    add(
        &mut all,
        [
            LocalTranscript::System { text: "s".into() },
            LocalTranscript::UserPrompt {
                turn: 1,
                text: "prompt".into(),
                voice: Voice::Human,
            },
            LocalTranscript::Steering {
                text: "steer".into(),
                voice: Voice::Relay,
            },
            assistant(says(parts)),
            LocalTranscript::ToolDispatched { id: "call".into() },
            LocalTranscript::ToolResult(ToolResult {
                id: "call".into(),
                content: "result".into(),
            }),
            LocalTranscript::Gisted { gists },
            LocalTranscript::Folded { from: 0 },
            LocalTranscript::Notice { text: "n".into() },
            LocalTranscript::Briefed { text: "b".into() },
            LocalTranscript::Looked {
                path: "p".into(),
                picture: picture(),
            },
            LocalTranscript::Attached(picture()),
            LocalTranscript::Rewound { anchor: 1 },
        ]
        .map(Authored::Transcript),
    );

    let commands = [
        AgentCommand::New { name: None },
        AgentCommand::Branch {
            name: Some("other".into()),
        },
        AgentCommand::Context,
        AgentCommand::Status {
            window: Some(u64::MAX),
        },
        AgentCommand::Clear,
        AgentCommand::Rewind(3),
        AgentCommand::Model(PickByName {
            account: "openrouter".into(),
            model: "m".into(),
            via: None,
            tuning: Tuning::initial(),
        }),
        AgentCommand::Folder(FolderChange::Share {
            folder: "/f".into(),
            read_only: true,
        }),
        AgentCommand::Folder(FolderChange::Withdraw {
            folder: 0,
            survivors: Survivors::Spare,
        }),
    ];
    let heard = LocalSender::Server {
        cursor: Some("c".into()),
    };
    let answer = LocalSender::Answer { done: false };
    let senders = [LocalSender::Human, LocalSender::Surface, heard, answer]
        .into_iter()
        .chain(commands.map(LocalSender::Command));
    add(
        &mut all,
        senders.map(|sender| {
            // A person's alone brings pictures.
            let pictures = match sender {
                LocalSender::Human => vec![picture()],
                LocalSender::Surface
                | LocalSender::Server { .. }
                | LocalSender::Command(_)
                | LocalSender::Answer { .. } => Vec::new(),
            };
            LocalControl::Posted(LocalPost {
                sender,
                text: "text".into(),
                pictures,
            })
        }),
    );
    let scheduled = |origin| LocalControl::Scheduled {
        label: "wake".into(),
        schedule: Schedule {
            prompt: "prompt".into(),
            trigger: "tomorrow".into(),
            cron: Some(Cron::parse("* * * * *").unwrap()),
            next_unix_ms: 0,
            fires: u64::MAX,
            origin,
        },
    };
    add(
        &mut all,
        [
            LocalControl::JobOpened,
            LocalControl::JobSettled {
                job: JobId(1),
                stopped: true,
            },
            LocalControl::Stopped,
            LocalControl::Taken {
                posts: NonEmpty::one(PostId(1)),
            },
            LocalControl::Withdrawn {
                posts: NonEmpty::one(PostId(2)),
            },
            scheduled(ScheduleOrigin::Agent),
            scheduled(ScheduleOrigin::ProviderReset),
            LocalControl::Unscheduled {
                label: "wake".into(),
            },
            LocalControl::ModelChanged {
                selected: ModelSelection::for_test("m"),
            },
            LocalControl::Pinned {
                key: "tasks".into(),
                card: Some(Card(vec![Mark::heading("tasks 0/1")])),
            },
            LocalControl::Pinned {
                key: "tasks".into(),
                card: None,
            },
            LocalControl::Proposed(Some(Box::new(crate::record::Proposal {
                model: "m".into(),
                of: crate::record::ConfigFile::Global,
                file: "config.ral".into(),
                was: "was".into(),
                text: "text".into(),
                does: vec!["does".into()],
                rationale: "why".into(),
            }))),
            LocalControl::WindowNarrowed {
                model: "m".into(),
                context_window: u64::MAX,
            },
            LocalControl::EngineMade(crate::record::RemoteEngine::for_test()),
            LocalControl::Sandboxed(sandbox()),
            LocalControl::Asked {
                window: "c".repeat(Token::LEN).parse().unwrap(),
                action: 1,
            },
        ],
    );
    add(&mut all, briefs().map(LocalControl::Briefed));
    add(
        &mut all,
        displays()
            .into_iter()
            .map(SideRow::Display)
            .map(Authored::Side),
    );
    add(
        &mut all,
        forensics()
            .into_iter()
            .map(SideRow::Forensic)
            .map(Authored::Side),
    );
    all
}

fn recorded_folder(withdrawn: Option<Proof>) -> RecordedFolder {
    RecordedFolder {
        name: "f".into(),
        folder: "/f".into(),
        read_only: true,
        withdrawn,
    }
}

/// One with no outcome, and one of each outcome; the first, with each proof, is stored.
fn briefs() -> [Brief; 8] {
    let ended = |unseen: Option<&str>, adding: Option<&str>| FolderOutcome::Ended {
        why: "w".into(),
        unseen: unseen.map(Into::into),
        adding: adding.map(Into::into),
    };
    let proofs = [Proof::Gone, Proof::Vacated, Proof::Readable].map(Some);
    [
        (
            proofs.map(recorded_folder).to_vec(),
            Some(FolderOutcome::Withdrawn(0)),
        ),
        (vec![recorded_folder(None)], None),
        (Vec::new(), Some(FolderOutcome::Shared(0))),
        (Vec::new(), Some(FolderOutcome::Refused("r".into()))),
        (
            Vec::new(),
            Some(FolderOutcome::Busy {
                folder: 0,
                by: "b".into(),
            }),
        ),
        (Vec::new(), Some(ended(None, None))),
        (Vec::new(), Some(ended(Some("u"), Some("/a")))),
        (Vec::new(), None),
    ]
    .map(|(folders, outcome)| Brief {
        brief: "b".into(),
        // One sample with a profile, for the stored shape.
        profile: (folders.len() > 1).then_some(Profile::ReadOnly),
        folders,
        outcome,
    })
}

/// A stored picture, not one decoded from a file, so that no encoder is in the sample.
fn picture() -> crate::record::Picture {
    let stored = serde_json::json!({"format": "png", "width": 32, "height": 32, "data": "AA=="});
    serde_json::from_value(stored).unwrap()
}

fn fault() -> Fault {
    Fault {
        reason: Reason::State(Box::new(StateFailure::NoEnquiryHandler)),
        context: Some("context".into()),
        hints: vec!["hint".into()],
    }
}

fn causes() -> [Cause; 5] {
    [
        Cause::Ended,
        Cause::ProviderStopped("content filter: blocked".into()),
        Cause::Restarted,
        Cause::Refused(fault()),
        Cause::Panicked("evidence".into()),
    ]
}

fn statuses<V: Clone>(value: V) -> impl Iterator<Item = Status<V>> {
    [Status::Replied(value), Status::Stopped]
        .into_iter()
        .chain(causes().map(Status::Failed))
}

fn card() -> Card {
    let row = |tag, emph| Row {
        tag,
        segs: vec![Seg {
            emph,
            text: "text".into(),
        }],
    };
    let readout = Readout {
        value: i64::MAX,
        max: Some(i64::MAX),
        unit: Some("bytes".into()),
    };
    Card(vec![
        Mark::Text {
            spans: vec![
                card::Span::new(card::Role::Strong, "title"),
                card::Span::plain("x"),
            ],
        },
        Mark::Measure(Measure {
            label: "count".into(),
            readout: readout.clone(),
        }),
        Mark::Fields {
            rows: [FieldVal::inline(vec![]), FieldVal::Readout(readout)]
                .map(|value| Field {
                    label: "field".into(),
                    value,
                })
                .into(),
        },
        Mark::Diff(FileDiff {
            path: "file".into(),
            diff: Diff {
                hunks: vec![Hunk {
                    old: 1,
                    new: 2,
                    rows: vec![
                        row(Tag::Context, false),
                        row(Tag::Del, false),
                        row(Tag::Add, true),
                    ],
                }],
                added: 4,
                removed: 1,
            },
        }),
        Mark::Raw {
            bytes: RawBytes(vec![0, 255]),
        },
    ])
}

fn displays() -> Vec<ViewEvent> {
    let done = |outcome| ViewEvent::Done {
        id: u64::MAX,
        title: "done".into(),
        elapsed_ms: 1,
        outcome,
    };
    let error = ErrorFact::new(fault().reason, "op".into(), ral_core::test_helper::site());
    let mut displays = vec![
        ViewEvent::Thinking { text: "t".into() },
        ViewEvent::ToolCall {
            tool: "ral".into(),
            cmd: "cmd".into(),
            summary: None,
        },
        ViewEvent::HarnessCall {
            verb: EnquiryAction::Pin,
            subject: Some("s".into()),
            outcome: Err("p".into()),
        },
        ViewEvent::Skill {
            name: "skill".into(),
        },
        ViewEvent::Verdict {
            call: BlockId::new(Seq::new(1, 0)),
            verdict: Verdict {
                lines: u32::MAX,
                failed: false,
            },
        },
        ViewEvent::Observation {
            value: FOValue::Float {
                value: ral_core::data::Finite::new(1.5).unwrap(),
            },
            deferred: false,
        },
        ViewEvent::Change {
            change: Change {
                path: "file".into(),
                outcome: WriteOutcome::Failed,
                diff: None,
            },
            deferred: true,
        },
        ViewEvent::Card { card: card() },
        ViewEvent::Readout { card: card() },
        done(Done::Ok(())),
        done(Done::Err(error.record())),
    ];
    displays.extend(statuses(()).map(|outcome| ViewEvent::SubagentDone {
        name: "child".into(),
        outcome,
        elapsed_ms: u64::MAX,
    }));
    displays
}

fn service() -> ServiceFailure {
    ServiceFailure {
        message: "told".into(),
        status: Some(u16::MAX),
        body: Some("body".into()),
    }
}

fn provider_errors() -> Vec<ProviderError> {
    let at = "2026-11-10T03:00:00Z".parse().unwrap();
    let refused = |resets_at| Refusal::held(Limit::Allowance, resets_at, at, "service", "model");
    vec![
        ProviderError::Unavailable(RecordingFailure::Refused("refused".into())),
        ProviderError::Cancelled,
        ProviderError::Transient {
            cause: service(),
            attempts: u32::MAX,
        },
        ProviderError::Refused(refused(None)),
        ProviderError::Refused(refused(Some(at))),
        ProviderError::Api {
            model: "m".into(),
            cause: service(),
        },
        ProviderError::Overflow {
            model: "m".into(),
            provider: Some("upstream".into()),
            sent: Some(u64::MAX),
            limit: Some(0),
            listed: None,
            cause: Box::new(service()),
        },
        ProviderError::Truncated {
            stop_reason: "length".into(),
        },
        ProviderError::Terminal(service()),
    ]
    .into_iter()
    .chain(credential_causes().into_iter().map(|cause| {
        ProviderError::Credential(CredentialFailure {
            account: "a".into(),
            service: "codex".into(),
            cause,
        })
    }))
    .collect()
}

fn credential_causes() -> Vec<CredentialCause> {
    let refreshed = [
        RefreshFailure::TimedOut(Duration::from_secs(30)),
        RefreshFailure::Service("refused".into()),
        RefreshFailure::Expired("expired".into()),
        RefreshFailure::Response {
            status: 200,
            cause: JsonInputFailure::Decode(DecodeFailure::new(DecodeCause::MissingField(
                "access_token".into(),
            ))),
        },
        RefreshFailure::MissingToken(RefreshTokenField::Access),
        RefreshFailure::EmptyToken(RefreshTokenField::Id),
        RefreshFailure::InvalidExpiry(u64::MAX),
        RefreshFailure::ExpiryOverflow {
            now: u64::MAX,
            seconds: 1,
        },
    ]
    .into_iter()
    .map(|cause| CredentialCause::Refresh {
        outcome: RefreshOutcome::Ambiguous,
        cause,
    });
    [
        CredentialCause::OwnerPanicked,
        CredentialCause::OwnerStopped,
        CredentialCause::Removed,
        CredentialCause::UnresolvedRotation,
        CredentialCause::Store {
            operation: CredentialStoreOperation::Read,
            cause: IoCause::new(IoLeaf::Torn),
        },
        CredentialCause::LeaseTimedOut,
        CredentialCause::PreparationDeadline,
    ]
    .into_iter()
    .chain(refreshed)
    .collect()
}

fn forensics() -> Vec<Forensic> {
    let lost = ConnectionFailure::Closed(ConnectionClosed::Eof(ProtocolPeer::Engine));
    let mut forensics = vec![
        Forensic::EngineDisconnected {
            cause: Disconnect::Refused(fault()),
        },
        Forensic::EngineReplacing {
            cause: Disconnect::Lost(lost),
        },
        Forensic::TeardownFailed {
            failure: "evidence".into(),
        },
        Forensic::TurnStarted {
            turn: u64::MAX,
            tuning: Tuning::initial(),
            via: Some(UpstreamList::parse("upstream").unwrap()),
        },
        Forensic::UsageDelta {
            usage: Usage::default(),
            generation: Some("generation".into()),
            provider: None,
        },
        Forensic::Cancelled,
        Forensic::Error { text: "e".into() },
        Forensic::Nudge {
            cause: "nudge".into(),
            spent: Some(RepairBudget { used: 1, max: 2 }),
        },
        Forensic::SystemNote { text: "n".into() },
        Forensic::Reap {
            title: "worker".into(),
            cause: "retention".into(),
        },
        Forensic::Prune {
            names: vec!["binding".into()],
            idle_calls: vec![u64::MAX],
        },
    ];
    for error in provider_errors() {
        forensics.push(Forensic::Retried {
            error: error.clone(),
        });
        forensics.push(Forensic::ProviderError { error });
    }
    forensics
}

fn decisions() -> Vec<Decision> {
    let id = AgentId::new;
    let started = Started {
        name: "agent".into(),
        selected: ModelSelection::for_test("m"),
        grants: RecordedGrants::seal(ral_core::authority::policy::GrantStack::root()),
        began: None,
    };
    let row = || vec![SideRow::Forensic(Forensic::Cancelled)];
    let report = || Some((id(0), "report".to_owned()));
    let birth = |kind| {
        Decision::Birth(Birth {
            child: id(1),
            actor: id(0),
            started: started.clone(),
            kind,
            system: "s".into(),
            rows: row(),
        })
    };
    let fire = |next_unix_ms, wakeup| Decision::Fire {
        agent: id(0),
        label: "wake".into(),
        booking: 1,
        next_unix_ms,
        wakeup,
    };
    let mut decisions = vec![
        Decision::Start {
            started: started.clone(),
            tools: true,
            place: None,
            returns: true,
            machine: true,
            system: "s".into(),
        },
        birth(BirthKind::Helper {
            task: "task".into(),
            memory: Memory::Mnemon,
        }),
        birth(BirthKind::Listener(Box::new(listening("c")))),
        birth(BirthKind::New { command: PostId(2) }),
        birth(BirthKind::Branch { command: PostId(2) }),
        post_line(id(1), vec![id(0)], row()),
        Decision::Close {
            target: id(1),
            closed: vec![id(2)],
            report: Some((Cause::Ended, (id(0), "report".into()))),
        },
        Decision::Dismiss {
            by: Dismisser::Person {
                window: "c".repeat(Token::LEN).parse().unwrap(),
                action: 3,
            },
            target: id(1),
            below: vec![id(2)],
            report: report(),
        },
        Decision::Dismiss {
            by: Dismisser::Agent {
                agent: id(0),
                rows: row(),
            },
            target: id(1),
            below: vec![],
            report: None,
        },
        Decision::Clear {
            owner: id(0),
            command: PostId(5),
            closed: vec![],
            withdrawn: vec![PostId(6)],
        },
        Decision::Rebind {
            owner: id(0),
            system: "s".into(),
            closed: vec![],
            withdrawn: vec![],
        },
        fire(None, None),
        fire(Some(9), Some((ScheduleOrigin::ProviderReset, "due".into()))),
        Decision::Stage(NonEmpty::one((id(0), SeedKind::Continue, "go".into()))),
        Decision::Open {
            agent: id(0),
            turn: 2,
            interrupted: true,
            imported: vec![PostId(1)],
            discarded: vec![],
            reserved: Some(PostId(7)),
            note: "resumed".into(),
            received: "sent".into(),
            pictures: vec![picture()],
            rows: row(),
            report: report(),
        },
    ];
    let nested = FOValue::List {
        items: vec![FOValue::Unit].into(),
    };
    decisions.extend(statuses(nested).map(|status| Decision::Pay {
        agent: id(1),
        settles: Some((JobId(1), true)),
        rows: row(),
        status,
        report: report(),
        posting: None,
    }));
    decisions
}

/// How the line sealing `body` is refused: its path, and why.
fn refused(body: &str) -> String {
    let line = sealed_fixture(body.as_bytes());
    let parsed = PhysicalLine::parse(2, 0..line.len() as u64, &line);
    let Err(Unsealed::Records(failure)) = parsed else {
        panic!("{body}: {parsed:?}");
    };
    failure.to_string()
}

/// A body holding `rows`, one agent's local line.
fn local(rows: &str) -> String {
    format!(r#"{{"at_unix_ms":0,"line":{{"local":{{"agent":0,"rows":[{rows}]}}}}}}"#)
}

#[test]
fn a_refused_line_names_the_path_and_the_rule() {
    let line = |line: &str| format!(r#"{{"at_unix_ms":0,"line":{line}}}"#);
    let decision = |decision: &str| line(&format!(r#"{{"decision":{decision}}}"#));
    let control = |row: &str| local(&format!(r#"{{"control":{row}}}"#));
    let transcript = |row: &str| local(&format!(r#"{{"authored":{{"transcript":{row}}}}}"#));
    let side = |row: &str| local(&format!(r#"{{"authored":{{"side":{row}}}}}"#));
    let forensic = |row: &str| side(&format!(r#"{{"forensic":{row}}}"#));
    let mark = |mark: &str| side(&format!(r#"{{"display":{{"card":{{"card":[{mark}]}}}}}}"#));
    let custom = |data: &str| {
        transcript(&format!(
            r#"{{"assistant_message":{{"turn":1,"message":{{"role":"Assistant","parts":[{{"custom":{{"data":{data}}}}}]}}}}}}"#
        ))
    };
    for (body, told) in [
        (
            transcript(
                r#"{"gisted":{"gists":[{"span":{"from":2,"to":1},"text":"t","by":"agent"}]}}"#,
            ),
            r#"field "line": tag "local": field "rows": element 0: tag "authored": tag "transcript": tag "gisted": field "gists": element 0: field "span": turn span starts at 2 after its end 1"#,
        ),
        (
            forensic(r#"{"turn_started":{"turn":1,"tuning":{},"via":["a","a"]}}"#),
            r#"field "line": tag "local": field "rows": element 0: tag "authored": tag "side": tag "forensic": tag "turn_started": field "via": upstream "a" is given twice"#,
        ),
        (
            forensic(
                r#"{"provider_error":{"error":{"refused":{"limit":"rate","received":"nonsense"}}}}"#,
            ),
            r#"field "line": tag "local": field "rows": element 0: tag "authored": tag "side": tag "forensic": tag "provider_error": field "error": tag "refused": field "received": failed to parse four digit integer as year: invalid digit, expected 0-9 but got n"#,
        ),
        (
            forensic(r#"{"engine_replacing":{"cause":[{"int":"x"}]}}"#),
            r#"field "line": tag "local": field "rows": element 0: tag "authored": tag "side": tag "forensic": tag "engine_replacing": field "cause": element 0: tag "int": expected JSON number, got string"#,
        ),
        (
            forensic(r#"{"engine_replacing":{"cause":[{"int":3}]}}"#),
            r#"field "line": tag "local": field "rows": element 0: tag "authored": tag "side": tag "forensic": tag "engine_replacing": field "cause": expected one of the tags "refused", "lost", got the integer 3"#,
        ),
        (
            local(""),
            r#"field "line": tag "local": field "rows": expected at least one element, got none"#,
        ),
        (
            custom(r#"{"$serde_json::private::RawValue":"1","later":2}"#),
            r#"field "line": tag "local": field "rows": element 0: tag "authored": tag "transcript": tag "assistant_message": field "message": field "parts": element 0: tag "custom": field "data": expected a length of exactly 1, got 2"#,
        ),
        (
            custom(r#"{"$serde_json::private::RawValue":"["}"#),
            r#"field "line": tag "local": field "rows": element 0: tag "authored": tag "transcript": tag "assistant_message": field "message": field "parts": element 0: tag "custom": field "data": EOF while parsing a list at line 1 column 1"#,
        ),
        (
            r#"{"at_unix_ms":0,"other":0}"#.into(),
            r#"unknown field "other"; expected "at_unix_ms", "line""#,
        ),
        (
            decision(r#"{"clear":{"other":0}}"#),
            r#"field "line": tag "decision": tag "clear": unknown field "other"; expected "owner", "command", "closed", "withdrawn" (did you mean "owner"?)"#,
        ),
        (
            mark(r#"{"diff":{"path":"p","diff":{"hunks":[{"other":0}]}}}"#),
            r#"field "line": tag "local": field "rows": element 0: tag "authored": tag "side": tag "display": tag "card": field "card": element 0: tag "diff": field "diff": field "hunks": element 0: unknown field "other"; expected "old", "new", "rows""#,
        ),
        (
            mark(r#"{"raw":{"other":0}}"#),
            r#"field "line": tag "local": field "rows": element 0: tag "authored": tag "side": tag "display": tag "card": field "card": element 0: tag "raw": unknown field "other"; expected "bytes""#,
        ),
        (
            forensic(r#"{"provider_error":{"error":{"api":{"other":0}}}}"#),
            r#"field "line": tag "local": field "rows": element 0: tag "authored": tag "side": tag "forensic": tag "provider_error": field "error": tag "api": unknown field "other"; expected "model", "cause""#,
        ),
        (
            r#"{"at_unix_ms":0,"at_unix_ms":1}"#.into(),
            r#"field "at_unix_ms" given twice"#,
        ),
        (
            line(r#"{"commit":{}}"#),
            r#"field "line": unknown tag "commit"; expected "decision", "local""#,
        ),
        (
            decision(r#"{"retire":{}}"#),
            r#"field "line": tag "decision": unknown tag "retire"; expected "start_35", "birth", "post", "pay", "close", "dismiss", "clear", "rebind", "fire", "stage", "open""#,
        ),
        (
            local(r#"{"record":{}}"#),
            r#"field "line": tag "local": field "rows": element 0: unknown tag "record"; expected "control", "authored""#,
        ),
        (
            control(r#"{"session_started":{}}"#),
            r#"field "line": tag "local": field "rows": element 0: tag "control": unknown tag "session_started"; expected "job_opened", "job_settled", "stopped", "posted", "taken", "withdrawn", "scheduled", "unscheduled", "model_changed", "pinned", "proposed", "briefed", "window_narrowed", "engine_made", "sandboxed", "asked""#,
        ),
        (
            transcript(r#"{"resumed":{}}"#),
            r#"field "line": tag "local": field "rows": element 0: tag "authored": tag "transcript": unknown tag "resumed"; expected "system", "user_prompt", "steering", "notice", "briefed", "assistant_message", "tool_dispatched", "tool_result", "looked", "attached", "gisted", "folded", "rewound""#,
        ),
        (
            control(r#"{"posted":{"sender":{"agent":{"from":1}},"text":""}}"#),
            r#"field "line": tag "local": field "rows": element 0: tag "control": tag "posted": field "sender": unknown tag "agent"; expected "human", "surface", "server", "command", "answer""#,
        ),
        (
            control(r#"{"posted":{"sender":{"command":{"rewind":"3"}},"text":""}}"#),
            r#"field "line": tag "local": field "rows": element 0: tag "control": tag "posted": field "sender": tag "command": tag "rewind": expected JSON number, got string"#,
        ),
        (
            control(r#"{"taken":{"posts":[]}}"#),
            r#"field "line": tag "local": field "rows": element 0: tag "control": tag "taken": field "posts": expected at least one element, got none"#,
        ),
        ("[]".into(), "expected JSON object, got array"),
        (
            r#"{"at_unix_ms":0}"#.into(),
            r#"missing required field "line""#,
        ),
    ] {
        assert_eq!(refused(&body), told, "{body}");
    }
}

#[test]
fn a_deep_datum_before_a_refused_row_does_not_overflow() {
    on_a_tiny_stack(|| {
        let deep = format!(r#"[{}"unit"]"#, r#"{"list":1},"#.repeat(DEEP));
        let first = format!(
            r#"{{"authored":{{"side":{{"display":{{"observation":{{"value":{deep},"deferred":false}}}}}}}}}}"#
        );
        let second = r#"{"authored":{"transcript":{"gisted":{"gists":[{"span":{"from":2,"to":1},"text":"t","by":"agent"}]}}}}"#;
        assert_eq!(
            refused(&local(&format!("{first},{second}"))),
            r#"field "line": tag "local": field "rows": element 1: tag "authored": tag "transcript": tag "gisted": field "gists": element 0: field "span": turn span starts at 2 after its end 1"#
        );
    });
}
