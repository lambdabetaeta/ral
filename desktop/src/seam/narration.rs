//! Role-indexed folds exhaustively match the bus; helpers are tracked by identity.
#![deny(clippy::wildcard_enum_match_arm)]

use crate::wire::{DesktopEvent, ReadoutDto, Severity, marks_dto};
use exarch::card::{Card, change_card, observation_display_card};
use exarch::port::Sink;
use exarch::provider::ProviderError;
use exarch::record::fault::Readout;
use exarch::record::{
    AgentId, Born, Commit, Display, Forensic, Record, Settlement, Transcript, Transient, Voice,
    context_rows_card,
};
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Trunk,
    Helper,
}

fn process_card(card: Card) -> DesktopEvent {
    DesktopEvent::ProcessCard {
        marks: marks_dto(card),
    }
}

fn standalone_card(card: Card) -> DesktopEvent {
    DesktopEvent::Card {
        marks: marks_dto(card),
    }
}

fn provider_error_severity(record: &ProviderError) -> Severity {
    match record {
        ProviderError::Api { .. }
        | ProviderError::Overflow { .. }
        | ProviderError::Terminal(_)
        | ProviderError::Credential(_)
        | ProviderError::Unavailable(_) => Severity::Bad,
        ProviderError::Cancelled(_)
        | ProviderError::Transient { .. }
        | ProviderError::Refused(_)
        | ProviderError::Truncated { .. } => Severity::Warn,
    }
}

/// Only the trunk's human messages and rewinds reach the transcript.
fn project_transcript(role: Role, transcript: &Transcript) -> Option<DesktopEvent> {
    match transcript {
        Transcript::UserPrompt {
            text,
            turn,
            voice: Voice::Human,
            ..
        } if role == Role::Trunk => Some(DesktopEvent::Human {
            text: text.clone(),
            turn: Some(*turn),
        }),
        Transcript::Steering {
            text,
            voice: Voice::Human,
            ..
        } if role == Role::Trunk => Some(DesktopEvent::Human {
            text: text.clone(),
            turn: None,
        }),
        Transcript::Rewound { anchor } if role == Role::Trunk => {
            Some(DesktopEvent::Rewound { turn: *anchor })
        }
        Transcript::UserPrompt { .. }
        | Transcript::Steering { .. }
        | Transcript::System { .. }
        | Transcript::Import { .. }
        | Transcript::Inherited { .. }
        | Transcript::AssistantMessage { .. }
        | Transcript::ToolDispatched { .. }
        | Transcript::ToolResult(_)
        | Transcript::Evicted(_)
        | Transcript::Rewound { .. }
        | Transcript::Cleared => None,
    }
}

fn display(role: Role, display: &Display) -> Option<DesktopEvent> {
    match display {
        Display::Observation {
            value,
            deferred: true,
        } => observation_display_card(value).map(standalone_card),
        Display::ToolCall { .. }
        | Display::HarnessCall { .. }
        | Display::Observation {
            deferred: false, ..
        } if role == Role::Helper => None,
        Display::Change {
            change,
            deferred: false,
        } if role == Role::Helper => Some(process_card(change_card(change))),
        Display::Card { card } if role == Role::Helper => Some(process_card(card.clone())),
        Display::ToolCall { tool, cmd, summary } => Some(DesktopEvent::ToolCall {
            tool: tool.clone(),
            cmd: cmd.clone(),
            summary: summary.clone(),
        }),
        Display::HarnessCall {
            verb,
            subject,
            payload,
            failed,
        } => Some(DesktopEvent::HarnessCall {
            verb: verb.clone(),
            subject: subject.clone(),
            payload: payload.clone(),
            failed: *failed,
        }),
        Display::Observation {
            value,
            deferred: false,
        } => observation_display_card(value).map(process_card),
        Display::Change { change, .. } => Some(standalone_card(change_card(change))),
        Display::Card { card } => Some(standalone_card(card.clone())),
        Display::Context { rows } => Some(process_card(context_rows_card(rows))),
        Display::Done { .. }
        | Display::Thinking { .. }
        | Display::Answer { .. }
        | Display::Verdict { .. }
        | Display::SubagentDone { .. } => None,
    }
}

fn forensic(role: Role, forensic: &Forensic) -> Option<DesktopEvent> {
    match forensic {
        Forensic::Error { .. }
        | Forensic::ProviderError { .. }
        | Forensic::EngineReplacing { .. }
            if role == Role::Helper =>
        {
            None
        }
        // An unreported turn carries no figures; the stall readout says what happened.
        Forensic::UsageDelta { usage, .. } if usage.unreported == 0 => Some(DesktopEvent::Usage {
            input: usage.input,
            output: usage.output,
            dollars: usage.dollars,
            unmetered: usage.unmetered,
        }),
        Forensic::EngineReplacing { cause } => Some(DesktopEvent::Warning {
            message: format!(
                "the ral engine was lost ({}): {cause} — replacing",
                cause.code()
            ),
        }),
        Forensic::Error { text } => Some(DesktopEvent::Error {
            message: text.clone(),
        }),
        Forensic::ProviderError { error } => Some(match error.stall_cause() {
            Some(cause) => {
                DesktopEvent::Stalled(ReadoutDto::new(Readout::stall(cause), Severity::Warn))
            }
            None => DesktopEvent::ProviderError(ReadoutDto::new(
                Readout::fatal(error),
                provider_error_severity(error),
            )),
        }),
        Forensic::Cancelled
        | Forensic::Nudge { .. }
        | Forensic::SystemNote { .. }
        | Forensic::HarnessResult { .. }
        | Forensic::Pin { .. }
        | Forensic::Reap { .. }
        | Forensic::Prune { .. }
        | Forensic::Unpin { .. }
        | Forensic::SessionEnded
        | Forensic::SessionClosed
        | Forensic::EngineDisconnected { .. }
        | Forensic::TeardownFailed { .. }
        | Forensic::Retried { .. }
        | Forensic::UsageDelta { .. }
        | Forensic::TurnStarted { .. } => None,
    }
}

fn project(role: Role, record: &Record) -> Option<DesktopEvent> {
    match record {
        Record::Transcript(transcript) => project_transcript(role, transcript),
        Record::Control(_) => None,
        Record::Display(record) => display(role, record),
        Record::Forensic(record) => forensic(role, record),
    }
}

fn transient(role: Role, t: &Transient) -> Option<DesktopEvent> {
    match t {
        Transient::Token(_)
        | Transient::State(_)
        | Transient::StopReason(_)
        | Transient::Boundary
            if role == Role::Helper =>
        {
            None
        }
        Transient::Token(text) => Some(DesktopEvent::Token { text: text.clone() }),
        Transient::State(state) => Some(DesktopEvent::State {
            state: (*state).into(),
        }),
        Transient::StopReason(reason) => Some(DesktopEvent::StopReason {
            reason: reason.clone(),
        }),
        Transient::Resources { card, .. } => Some(process_card(card.clone())),
        // Plumbing faults have no durable copy.
        Transient::Fault { text } | Transient::Elided { text } => Some(DesktopEvent::Error {
            message: text.clone(),
        }),
        Transient::Boundary => Some(DesktopEvent::Boundary),
        Transient::Thinking(_)
        | Transient::Pin { .. }
        | Transient::Unpin { .. }
        | Transient::ExchangeEnded
        | Transient::Died { .. } => None,
    }
}

#[derive(Default)]
struct Router {
    // The trunk signals before any helper can be spawned.
    root: Option<AgentId>,
    busy: BTreeSet<AgentId>,
}

impl Router {
    fn role(&mut self, id: AgentId) -> Role {
        if id == *self.root.get_or_insert(id) {
            Role::Trunk
        } else {
            Role::Helper
        }
    }

    fn route_fact(&mut self, id: AgentId, fact: &Record) -> Option<DesktopEvent> {
        match fact {
            Record::Display(Display::SubagentDone {
                name,
                outcome,
                elapsed_ms,
            }) => {
                #[allow(
                    clippy::cast_precision_loss,
                    reason = "elapsed-ms display precision; far below f64's mantissa"
                )]
                let elapsed_secs = *elapsed_ms as f64 / 1000.0;
                Some(DesktopEvent::HelperDone {
                    name: name.clone(),
                    ok: *outcome == Settlement::Replied,
                    elapsed_secs,
                })
            }
            Record::Transcript(_)
            | Record::Control(_)
            | Record::Display(_)
            | Record::Forensic(_) => project(self.role(id), fact),
        }
    }

    fn route_born(&mut self, id: AgentId) -> Option<DesktopEvent> {
        if self.root == Some(id) {
            None
        } else {
            self.set_busy(id, true)
        }
    }

    fn route_transient(&mut self, id: AgentId, t: &Transient) -> Option<DesktopEvent> {
        let role = self.role(id);
        if role == Role::Helper {
            match t {
                Transient::State(state) => return self.set_busy(id, state.pending()),
                Transient::Died { .. } => return self.set_busy(id, false),
                Transient::Token(_)
                | Transient::Thinking(_)
                | Transient::Boundary
                | Transient::StopReason(_)
                | Transient::Resources { .. }
                | Transient::Pin { .. }
                | Transient::Unpin { .. }
                | Transient::Fault { .. }
                | Transient::Elided { .. }
                | Transient::ExchangeEnded => {}
            }
        }
        transient(role, t)
    }

    fn set_busy(&mut self, id: AgentId, pending: bool) -> Option<DesktopEvent> {
        let changed = if pending {
            self.busy.insert(id)
        } else {
            self.busy.remove(&id)
        };
        changed.then(|| DesktopEvent::Helpers {
            busy: u32::try_from(self.busy.len()).expect("busy helper count exceeds u32::MAX"),
        })
    }
}

pub(crate) struct Narrator<F> {
    emit: F,
    router: Router,
}

impl<F: FnMut(Vec<DesktopEvent>)> Narrator<F> {
    pub(crate) fn new(emit: F) -> Self {
        Self {
            emit,
            router: Router::default(),
        }
    }

    fn send_one(&mut self, event: Option<DesktopEvent>) {
        if let Some(event) = event {
            (self.emit)(vec![event]);
        }
    }
}

impl<F: FnMut(Vec<DesktopEvent>)> Sink for Narrator<F> {
    fn commit(&mut self, id: AgentId, commit: &Commit) {
        let events: Vec<_> = commit
            .records()
            .iter()
            .filter_map(|rec| self.router.route_fact(id, rec.value()))
            .collect();
        if !events.is_empty() {
            (self.emit)(events);
        }
    }

    fn born(&mut self, id: AgentId, _born: &Born) {
        let event = self.router.route_born(id);
        self.send_one(event);
    }

    fn transient(&mut self, id: AgentId, t: &Transient) {
        let event = self.router.route_transient(id, t);
        self.send_one(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::MarkDto;
    use exarch::card::Mark;
    use exarch::record::AgentState;
    use ral_core::data::datum::Datum as _;
    use ral_core::fact::Done;
    use ral_core::fact::{Read, Worker};
    use ral_core::shell::runtime::{Observation, Observed};

    fn observation_wire(what: Observed) -> ral_core::data::FOValue {
        Observation::instant(ral_core::test_helper::site(), None, what).encode()
    }

    /// Only a prompt that opened a turn is a rewind anchor; steering joins one.
    #[test]
    fn a_trunk_human_prompt_projects_as_human_with_the_turn_it_opened() {
        for (transcript, opened) in [
            (
                Transcript::UserPrompt {
                    turn: 1,
                    text: "hello".into(),
                    voice: Voice::Human,
                    preface: None,
                },
                Some(1),
            ),
            (
                Transcript::Steering {
                    text: "hello".into(),
                    voice: Voice::Human,
                    preface: None,
                },
                None,
            ),
        ] {
            assert!(matches!(
                project(Role::Trunk, &Record::Transcript(transcript)),
                Some(DesktopEvent::Human { text, turn }) if text == "hello" && turn == opened
            ));
        }
    }

    #[test]
    fn a_prompts_preface_never_reaches_the_window() {
        let prompt = Transcript::UserPrompt {
            turn: 1,
            text: "hello".into(),
            voice: Voice::Human,
            preface: Some("The folders shared with you".into()),
        };
        assert!(matches!(
            project(Role::Trunk, &Record::Transcript(prompt)),
            Some(DesktopEvent::Human { text, .. }) if text == "hello"
        ));
    }

    #[test]
    fn a_helper_prompt_projects_nothing() {
        for transcript in [
            Transcript::UserPrompt {
                turn: 1,
                text: "hello".into(),
                voice: Voice::Human,
                preface: None,
            },
            Transcript::Steering {
                text: "hello".into(),
                voice: Voice::Human,
                preface: None,
            },
        ] {
            assert!(project(Role::Helper, &Record::Transcript(transcript)).is_none());
        }
    }

    #[test]
    fn a_helpers_own_card_collapses_to_process_card() {
        let card = Card(vec![]);
        let record = Record::Display(Display::Card { card });
        let Some(DesktopEvent::ProcessCard { marks }) = project(Role::Helper, &record) else {
            panic!("a helper's own deliberate card still stays inside the dial");
        };
        assert!(marks.is_empty());
    }

    #[test]
    fn raw_with_invalid_utf8_projects_to_lossy_text() {
        let bytes = vec![0xff, 0xfe];
        let expected = String::from_utf8_lossy(&bytes).into_owned();
        let card = Card(vec![Mark::Raw { bytes }]);
        let Some(DesktopEvent::Card { marks }) =
            project(Role::Trunk, &Record::Display(Display::Card { card }))
        else {
            panic!("expected a Card event");
        };
        let [MarkDto::Raw { text }] = marks.as_slice() else {
            panic!("expected exactly one Raw mark");
        };
        assert_eq!(*text, expected);
    }

    #[test]
    fn context_and_a_lone_observation_both_collapse_to_process_card() {
        let context = Record::Display(Display::Context { rows: Vec::new() });
        let observation = Record::Display(Display::Observation {
            deferred: false,
            value: observation_wire(Observed::Worker(Worker {
                id: ral_core::shell::runtime::WorkerId(1),
                title: "watch build".to_string(),
            })),
        });
        for record in [context, observation] {
            let Some(DesktopEvent::ProcessCard { marks }) = project(Role::Trunk, &record) else {
                panic!("expected a ProcessCard event for {record:?}");
            };
            assert!(!marks.is_empty(), "every one of these renders some ink");
        }
    }

    #[test]
    fn a_helpers_observation_reaches_the_window_not_at_all() {
        let observation = Record::Display(Display::Observation {
            deferred: false,
            value: observation_wire(Observed::Read(Read {
                path: "src/lib.rs".to_string(),
            })),
        });
        assert!(project(Role::Helper, &observation).is_none());
    }

    #[test]
    fn deferred_worker_evidence_stands_alone_for_both_roles() {
        let observation = Display::Observation {
            deferred: true,
            value: observation_wire(Observed::Read(Read {
                path: "source.txt".into(),
            })),
        };
        let change = Display::Change {
            deferred: true,
            change: exarch::card::Change {
                path: "result.txt".into(),
                outcome: ral_core::shell::runtime::WriteOutcome::Committed,
                diff: None,
            },
        };
        for (fact, text) in [
            (observation, "read source.txt"),
            (change, "write result.txt committed"),
        ] {
            let record = Record::Display(fact);
            for role in [Role::Trunk, Role::Helper] {
                let Some(DesktopEvent::Card { marks }) = project(role, &record) else {
                    panic!("expected a standalone card for {record:?}");
                };
                let [MarkDto::Text { spans }] = marks.as_slice() else {
                    panic!("expected one text mark for {record:?}");
                };
                assert_eq!(
                    spans
                        .iter()
                        .map(|span| span.text.as_str())
                        .collect::<String>(),
                    text
                );
            }
        }
    }

    #[test]
    fn a_settled_background_block_reaches_the_window_not_at_all() {
        assert!(
            project(
                Role::Trunk,
                &Record::Display(Display::Done {
                    id: None,
                    title: "building".into(),
                    elapsed_ms: None,
                    outcome: Done::Ok(()),
                })
            )
            .is_none()
        );
    }

    #[test]
    fn the_first_signal_seen_names_the_root_whatever_its_id() {
        let mut router = Router::default();
        let Some(DesktopEvent::Token { text }) =
            router.route_transient(AgentId::new(7), &Transient::Token("hi".into()))
        else {
            panic!("the first signal, from whatever id, is the root's own");
        };
        assert_eq!(text, "hi");
    }

    #[test]
    fn a_helpers_token_and_state_are_dropped_but_its_process_card_folds_in() {
        let mut router = Router::default();
        router.route_transient(AgentId::new(0), &Transient::Token("root warms up".into()));

        assert!(
            router
                .route_transient(
                    AgentId::new(1),
                    &Transient::Token("a helper's prose".into())
                )
                .is_none()
        );

        let context = Record::Display(Display::Context { rows: Vec::new() });
        let Some(DesktopEvent::ProcessCard { marks }) =
            router.route_fact(AgentId::new(1), &context)
        else {
            panic!("a helper's structural facts still fold into the dial");
        };
        assert!(
            !marks.is_empty(),
            "a context survey always renders some ink"
        );
    }

    fn wire(event: Option<DesktopEvent>) -> serde_json::Value {
        serde_json::to_value(event.expect("an event")).expect("serialisable event")
    }

    fn stalled(cause: ProviderError) -> ProviderError {
        ProviderError::Truncated {
            cause: Box::new(exarch::provider::CutShort::Stalled(cause)),
        }
    }

    fn service_failure(cause: exarch::failure::ServiceCause) -> exarch::failure::ServiceFailure {
        exarch::failure::ServiceFailure {
            service: "fixture-service".into(),
            operation: exarch::failure::ServiceOperation::Chat,
            context: Vec::new(),
            cause: Box::new(cause),
        }
    }

    fn terminal_provider_error() -> ProviderError {
        ProviderError::Terminal(service_failure(exarch::failure::ServiceCause::Url(
            exarch::failure::ProviderUrlFailure::InvalidPort,
        )))
    }

    #[test]
    fn a_stall_is_a_warning_beside_graded_provider_errors() {
        use exarch::failure::{
            CredentialCause, CredentialFailure, CredentialService, GenaiFailure,
            RetryableProviderCause, ServiceCause, StreamTimeoutKind,
        };
        use exarch::provider::{CancelSite, CutShort};

        let response = || {
            service_failure(ServiceCause::Genai(GenaiFailure::HttpError {
                status: 400,
                canonical_reason: "Bad Request".into(),
                body: "no".into(),
                headers: Vec::new(),
            }))
        };
        let api = || ProviderError::Api {
            model: "m".into(),
            cause: response(),
        };
        let overflow = ProviderError::Overflow {
            model: "m".into(),
            provider: None,
            sent: None,
            limit: None,
            listed: None,
            cause: Box::new(response()),
        };
        let transient = ProviderError::Transient {
            cause: RetryableProviderCause::Service(service_failure(ServiceCause::StreamTimeout(
                StreamTimeoutKind::Read,
            ))),
            attempts: 1,
        };
        let cut = ProviderError::Truncated {
            cause: Box::new(CutShort::OutputCap {
                stop_reason: "length".into(),
            }),
        };
        let graded = [
            (api(), "provider_error", "bad"),
            (overflow, "provider_error", "bad"),
            (terminal_provider_error(), "provider_error", "bad"),
            (
                ProviderError::Credential(CredentialFailure {
                    account: "fixture-account".into(),
                    service: CredentialService::Codex,
                    cause: CredentialCause::Removed,
                }),
                "provider_error",
                "bad",
            ),
            (
                ProviderError::Cancelled(CancelSite::MidStream),
                "provider_error",
                "warn",
            ),
            (transient, "provider_error", "warn"),
            (cut, "provider_error", "warn"),
            (stalled(api()), "stalled", "warn"),
        ];
        for (error, tag, severity) in graded {
            let value = wire(forensic(Role::Trunk, &Forensic::ProviderError { error }));
            assert_eq!(value["type"], tag);
            assert_eq!(value["severity"], severity);
        }
    }

    #[test]
    fn a_helpers_errors_stay_in_the_log_and_the_trunks_reach_the_window() {
        let error = Forensic::Error {
            text: "boom".into(),
        };
        let provider = Forensic::ProviderError {
            error: terminal_provider_error(),
        };
        assert!(forensic(Role::Helper, &error).is_none());
        assert!(forensic(Role::Helper, &provider).is_none());
        assert_eq!(
            wire(forensic(Role::Trunk, &error)),
            serde_json::json!({ "type": "error", "message": "boom" })
        );
    }

    #[test]
    fn engine_replacing_warns_only_for_the_trunk() {
        use ral_core::fact::{ConnectionClosed, ProtocolPeer};
        let replacing = Forensic::EngineReplacing {
            cause: ral_core::carrier::Disconnect::Closed(ConnectionClosed::Eof(
                ProtocolPeer::Engine,
            )),
        };
        assert!(forensic(Role::Helper, &replacing).is_none());
        assert!(matches!(
            forensic(Role::Trunk, &replacing),
            Some(DesktopEvent::Warning { .. })
        ));
    }

    #[test]
    fn a_helper_shows_neither_boundaries_states_stop_reasons_nor_tokens() {
        let transients = [
            Transient::Token("t".into()),
            Transient::State(AgentState::Ready),
            Transient::StopReason("end_turn".into()),
            Transient::Boundary,
        ];
        let trunk = transients
            .iter()
            .map(|t| wire(transient(Role::Trunk, t)))
            .collect::<Vec<_>>();
        assert_eq!(
            trunk,
            [
                serde_json::json!({ "type": "token", "text": "t" }),
                serde_json::json!({ "type": "state", "state": "ready" }),
                serde_json::json!({ "type": "stop_reason", "reason": "end_turn" }),
                serde_json::json!({ "type": "boundary" }),
            ]
        );
        assert!(
            transients
                .iter()
                .all(|t| transient(Role::Helper, t).is_none())
        );
    }

    #[test]
    fn a_helper_shows_no_tool_calls_and_its_change_becomes_a_process_card() {
        let call = Record::Display(Display::ToolCall {
            tool: "ral".into(),
            cmd: "ls".into(),
            summary: None,
        });
        let harness = Record::Display(Display::HarnessCall {
            verb: "v".into(),
            subject: None,
            payload: "p".into(),
            failed: false,
        });
        for record in [&call, &harness] {
            assert!(project(Role::Trunk, record).is_some());
            assert!(project(Role::Helper, record).is_none());
        }

        let change = Record::Display(Display::Change {
            deferred: false,
            change: exarch::card::Change {
                path: "a.txt".into(),
                outcome: ral_core::shell::runtime::WriteOutcome::Committed,
                diff: None,
            },
        });
        let (mut trunk, helper) = (
            wire(project(Role::Trunk, &change)),
            wire(project(Role::Helper, &change)),
        );
        assert_eq!(trunk["type"], "card");
        assert_eq!(helper["type"], "process_card");
        trunk["type"] = helper["type"].clone();
        assert_eq!(trunk, helper);
    }

    #[test]
    fn an_unreported_usage_routes_to_no_event() {
        let mut router = Router::default();
        router.route_transient(AgentId::new(0), &Transient::State(AgentState::Ready));
        let usage = exarch::provider::Usage {
            unreported: 1,
            ..exarch::provider::Usage::default()
        };
        let fact = Record::Forensic(Forensic::UsageDelta {
            usage,
            generation: None,
            provider: None,
        });
        for id in [0, 1] {
            assert!(router.route_fact(AgentId::new(id), &fact).is_none());
        }
    }

    #[test]
    fn a_helpers_usage_still_counts_toward_the_one_bill() {
        let mut router = Router::default();
        router.route_transient(AgentId::new(0), &Transient::State(AgentState::Ready));

        let usage = exarch::provider::Usage {
            input: 7,
            output: 3,
            cache_creation: None,
            cache_read: None,
            dollars: 0.125,
            unmetered: false,
            unreported: 0,
        };
        let fact = Record::Forensic(Forensic::UsageDelta {
            usage,
            generation: None,
            provider: None,
        });
        let Some(DesktopEvent::Usage { input, .. }) = router.route_fact(AgentId::new(1), &fact)
        else {
            panic!("a helper's usage must still reach the window");
        };
        assert_eq!(input, 7);
    }

    fn busy_count(event: Option<DesktopEvent>) -> Option<u32> {
        let DesktopEvent::Helpers { busy } = event? else {
            panic!("expected a Helpers event");
        };
        Some(busy)
    }

    fn ready_router() -> Router {
        let mut router = Router::default();
        router.route_transient(AgentId::new(7), &Transient::State(AgentState::Ready));
        router
    }

    #[test]
    fn births_and_deaths_count_each_helper_once() {
        let mut router = ready_router();
        let first = AgentId::new(8);
        let second = AgentId::new(9);
        assert!(router.route_born(AgentId::new(7)).is_none());
        assert_eq!(busy_count(router.route_born(first)), Some(1));
        assert!(router.route_born(first).is_none());
        assert_eq!(busy_count(router.route_born(second)), Some(2));
        assert_eq!(
            busy_count(router.route_transient(first, &Transient::Died { failures: vec![] })),
            Some(1)
        );
        assert!(
            router
                .route_transient(first, &Transient::Died { failures: vec![] })
                .is_none()
        );
        assert_eq!(
            busy_count(router.route_transient(second, &Transient::Died { failures: vec![] })),
            Some(0)
        );
        assert!(
            router
                .route_transient(AgentId::new(7), &Transient::Died { failures: vec![] })
                .is_none()
        );
    }

    #[test]
    fn ready_settles_a_resident_helper_before_it_dies() {
        let mut router = ready_router();
        let helper = AgentId::new(8);
        assert_eq!(busy_count(router.route_born(helper)), Some(1));
        assert_eq!(
            busy_count(router.route_transient(helper, &Transient::State(AgentState::Ready))),
            Some(0)
        );
        assert!(
            router
                .route_transient(helper, &Transient::Died { failures: vec![] })
                .is_none()
        );
    }

    #[test]
    fn repeated_states_emit_only_changes_to_the_busy_set() {
        let mut router = ready_router();
        let helper = AgentId::new(8);
        let ready = Transient::State(AgentState::Ready);
        assert!(router.route_transient(helper, &ready).is_none());
        for _ in 0..2 {
            assert_eq!(
                busy_count(
                    router.route_transient(helper, &Transient::State(AgentState::AwaitingModel))
                ),
                Some(1)
            );
            for state in [
                AgentState::AwaitingModel,
                AgentState::Evaluating,
                AgentState::Evicting,
                AgentState::WaitingOnAgents,
            ] {
                assert!(
                    router
                        .route_transient(helper, &Transient::State(state))
                        .is_none()
                );
            }
            assert_eq!(busy_count(router.route_transient(helper, &ready)), Some(0));
            assert!(router.route_transient(helper, &ready).is_none());
        }
    }

    #[test]
    fn two_helpers_settle_in_either_order() {
        for order in [[8, 9], [9, 8]] {
            let mut router = ready_router();
            for (id, expected) in [(8, 1), (9, 2)] {
                assert_eq!(
                    busy_count(router.route_born(AgentId::new(id))),
                    Some(expected)
                );
            }
            for (id, expected) in order.into_iter().zip([1, 0]) {
                assert_eq!(
                    busy_count(
                        router.route_transient(
                            AgentId::new(id),
                            &Transient::State(AgentState::Ready)
                        )
                    ),
                    Some(expected)
                );
                assert!(
                    router
                        .route_transient(AgentId::new(id), &Transient::Died { failures: vec![] })
                        .is_none()
                );
            }
        }
    }

    #[test]
    fn a_second_conversation_routes_its_nonzero_root_through_the_callback() {
        for root in [0, 7] {
            let mut batches = Vec::new();
            let mut narrator = Narrator::new(|events| batches.push(events));
            narrator.transient(AgentId::new(root), &Transient::Token("root prose".into()));
            narrator.transient(
                AgentId::new(root + 1),
                &Transient::Token("helper prose".into()),
            );
            let [events] = batches.as_slice() else {
                panic!("only the root's transient sends a batch");
            };
            assert!(
                matches!(events.as_slice(), [DesktopEvent::Token { text }] if text == "root prose")
            );
        }
    }

    #[test]
    fn a_worker_line_sends_one_ordered_batch_and_rewind_stays_in_feed_order() {
        use exarch::app::{SYNOD, Scratch};
        use exarch::host::{Host, LaunchConfig, LaunchEngine};
        use exarch::port::{Command, Rewrite, Signal};
        use exarch::provider::scripted::{Reply, Script};
        use exarch::provider::{Provider, ToolCall, Toolset};
        use exarch::record::Control;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let dir = ral_core::own::OwnDir::for_test("narration-batch").unwrap();
        let config = LaunchConfig {
            tools: Toolset::offered(false),
            ..LaunchConfig::for_test(&dir)
        };
        let engine = LaunchEngine::Identity {
            scratch: Arc::new(Scratch::for_test(SYNOD, "narration-batch").unwrap()),
            cwd: ral_core::host::cwd().unwrap(),
            grants: ral_core::authority::policy::GrantStack::default(),
            terminal: ral_core::io::terminal::TerminalState::default(),
        };
        let script = Script::new()
            .then(Reply::tool_calls(vec![ToolCall {
                call_id: "cards".into(),
                fn_name: "ral".into(),
                fn_arguments: serde_json::json!({
                    "description": "show two cards",
                    "command": concat!(
                        "let h = spawn 'two cards' {\n",
                        "  exarch-surface `card [`raw [bytes: 'first']]\n",
                        "  exarch-surface `card [`raw [bytes: 'second']]\n",
                        "}\n",
                        "await $h",
                    ),
                }),
                thought_signatures: None,
            }]))
            .then(Reply::text("done"));
        let host = Host::start(
            config,
            engine,
            Arc::new(Provider::scripted("test-model", script)),
            ral_core::protocol::RecordedGrants::default(),
        )
        .unwrap();
        let root = host.children()[0];
        let port = host.port();
        port.submit(root, "show cards".into(), None).unwrap();
        assert!(host.release(root));

        let mut batches = Vec::new();
        {
            let mut narrator = Narrator::new(|events| batches.push(events));
            let deadline = Instant::now() + Duration::from_secs(10);
            let recv = || {
                host.feed()
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .expect("the scripted root should publish its cards, settlement and rewind")
            };
            let (mut cards, mut settled) = (false, false);
            while !(cards && settled) {
                let signal = recv();
                if let Signal::Commit(id, line) = &signal
                    && *id == root
                {
                    for record in line.records() {
                        cards |= matches!(record.value(), Record::Display(Display::Card { .. }));
                        settled |=
                            matches!(record.value(), Record::Control(Control::JobSettled { .. }));
                    }
                }
                narrator.accept(signal);
            }

            port.command(root, Command::Rewrite(Rewrite::Rewind(1)))
                .unwrap();
            loop {
                let signal = recv();
                let rewound = matches!(&signal, Signal::Commit(id, line) if *id == root && line.records().iter().any(|record|
                    matches!(record.value(), Record::Transcript(Transcript::Rewound { .. }))));
                narrator.accept(signal);
                if rewound {
                    break;
                }
            }
        }
        assert_eq!(host.end(), Vec::<String>::new());

        let visible: Vec<_> = batches
            .iter()
            .filter(|events| {
                events.iter().any(|event| {
                    matches!(
                        event,
                        DesktopEvent::Human { .. }
                            | DesktopEvent::Card { .. }
                            | DesktopEvent::Rewound { .. }
                    )
                })
            })
            .map(Vec::as_slice)
            .collect();
        assert!(matches!(visible.as_slice(), [
            [DesktopEvent::Human { text, turn: Some(1) }],
            [DesktopEvent::Card { marks: first }, DesktopEvent::Card { marks: second }],
            [DesktopEvent::Rewound { turn: 1 }],
        ] if text == "show cards"
            && matches!(first.as_slice(), [MarkDto::Raw { text }] if text == "first")
            && matches!(second.as_slice(), [MarkDto::Raw { text }] if text == "second")
        ));
    }

    #[test]
    fn a_diff_mark_reaches_the_window_with_its_path_as_written() {
        let mut router = Router::default();
        let card = Card(vec![Mark::Diff {
            path: "/work/Repo/src/lib.rs".into(),
            diff: exarch::card::Diff {
                hunks: vec![],
                added: 0,
                removed: 0,
            },
        }]);
        let trunk = router.route_fact(AgentId::new(0), &Record::Display(Display::Card { card }));
        let change = Display::Change {
            deferred: false,
            change: exarch::card::Change {
                path: "letter.txt".into(),
                outcome: ral_core::shell::runtime::WriteOutcome::Committed,
                diff: Some(exarch::card::Diff {
                    hunks: vec![],
                    added: 0,
                    removed: 0,
                }),
            },
        };
        let helper = router.route_fact(AgentId::new(1), &Record::Display(change));
        let (
            Some(DesktopEvent::Card { marks: trunk }),
            Some(DesktopEvent::ProcessCard { marks: helper }),
        ) = (trunk, helper)
        else {
            panic!("a trunk card and a helper's process card");
        };
        let diff_path = |marks: &[MarkDto]| {
            marks.iter().find_map(|mark| {
                if let MarkDto::Diff { path, .. } = mark {
                    Some(path.clone())
                } else {
                    None
                }
            })
        };
        assert_eq!(diff_path(&trunk).as_deref(), Some("/work/Repo/src/lib.rs"));
        assert_eq!(diff_path(&helper).as_deref(), Some("letter.txt"));
    }

    #[test]
    fn subagent_done_becomes_a_named_helper_done_whatever_its_outcome() {
        let mut router = Router::default();
        router.route_transient(AgentId::new(0), &Transient::State(AgentState::Ready));

        let done = |outcome| {
            Record::Display(Display::SubagentDone {
                name: "letters".to_string(),
                outcome,
                elapsed_ms: 2_000,
            })
        };
        let Some(DesktopEvent::HelperDone {
            name,
            ok,
            elapsed_secs,
        }) = router.route_fact(AgentId::new(0), &done(Settlement::Replied))
        else {
            panic!("expected a HelperDone event");
        };
        assert_eq!(name, "letters");
        assert!(ok);
        assert!((elapsed_secs - 2.0).abs() < f64::EPSILON);

        let Some(DesktopEvent::HelperDone { ok, .. }) = router.route_fact(
            AgentId::new(0),
            &done(Settlement::Failed {
                reason: exarch::record::ChildFailure::Panicked("boom".into()),
            }),
        ) else {
            panic!("expected a HelperDone event");
        };
        assert!(!ok);
    }

    #[test]
    fn report_fire_clear_and_resume_lines_project_no_event() {
        use exarch::record::{Control, Record};
        use serde_json::json;

        let selected = exarch::provider::Selected::for_test("m");
        let post = json!({"voice": "wakeup", "text": "wake"});
        let schedule = json!({
            "prompt": "wake", "trigger": "after 1s", "next_unix_ms": 1000, "fires": 1,
            "origin": "agent"
        });
        let lines = [
            (
                "report",
                vec![
                    json!({"status": {"status": {"failed": {"panicked": "ended"}}}}),
                    json!({"unscheduled": {"label": "wake"}}),
                    json!({"withdrawn": {"posts": [2, 3]}}),
                ],
            ),
            (
                "recurring fire",
                vec![
                    json!({"posted": post}),
                    json!({"scheduled": {"label": "wake", "schedule": schedule}}),
                ],
            ),
            (
                "terminal fire",
                vec![
                    json!({"posted": post}),
                    json!({"unscheduled": {"label": "wake"}}),
                ],
            ),
            (
                "clear",
                vec![
                    json!({"withdrawn": {"posts": [2, 3]}}),
                    json!({"unscheduled": {"label": "one"}}),
                    json!({"unscheduled": {"label": "two"}}),
                ],
            ),
            (
                "resume",
                vec![
                    json!({"session_resumed": {"selected": selected, "returns": true, "at_unix_ms": 1}}),
                    json!({"withdrawn": {"posts": [2, 3]}}),
                    json!({"job_settled": {"job": 1, "stopped": false}}),
                    json!({"unscheduled": {"label": "wake"}}),
                ],
            ),
        ];
        for (name, controls) in lines {
            let mut records: Vec<Record> = controls
                .into_iter()
                .map(|value| {
                    Record::Control(
                        serde_json::from_value::<Control>(value).expect("production control shape"),
                    )
                })
                .collect();
            if name == "resume" {
                records.push(Record::Forensic(Forensic::SystemNote {
                    text: "the restart withdrew two queued inputs".into(),
                }));
            }
            for role in [Role::Trunk, Role::Helper] {
                let events = records
                    .iter()
                    .filter_map(|record| project(role, record))
                    .count();
                assert_eq!(events, 0, "{name}");
            }
        }
    }
}
