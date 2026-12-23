//! Role-indexed folds exhaustively match the bus; helpers are tracked by identity.
#![deny(clippy::wildcard_enum_match_arm)]

use crate::wire::{DesktopEvent, ReadoutDto, Severity, marks_dto};
use exarch::card::{Card, change_card, observation_display_card};
use exarch::port::{Born, Sink};
use exarch::provider::ProviderError;
use exarch::record::fault::Readout;
use exarch::record::{
    AgentId, Commit, Control, Display, Forensic, Record, Status, Transcript, Transient, Voice,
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
            verb: verb.verb().into(),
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
            dollars: usage.exact_dollars().filter(|_| !usage.unmetered),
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
            Record::Control(Control::SessionClosed) => match self.role(id) {
                Role::Trunk => Some(DesktopEvent::Boundary),
                Role::Helper => self.set_busy(id, false),
            },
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
                    ok: matches!(outcome, Status::Replied(())),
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
        match self.role(id) {
            Role::Trunk => None,
            Role::Helper => self.set_busy(id, true),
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
    use exarch::card::{Change, Mark};
    use exarch::failure::ServiceFailure;
    use exarch::port::Signal;
    use exarch::provider::{CancelSite, CutShort, Usage};
    use exarch::record::{AgentState, Cause, NonEmpty};
    use ral_core::data::datum::Datum as _;
    use ral_core::fact::Read;
    use ral_core::shell::runtime::{Observation, Observed, WriteOutcome};
    use serde_json::{Value, json};

    fn wire(event: Option<DesktopEvent>) -> Value {
        serde_json::to_value(event).unwrap()
    }

    /// What each role shows of `record`.
    fn shown(record: impl Into<Record>) -> [Value; 2] {
        let record = record.into();
        [Role::Trunk, Role::Helper].map(|role| wire(project(role, &record)))
    }

    #[test]
    fn only_the_trunks_human_messages_are_shown_without_their_preface() {
        let text = || "hello".to_owned();
        let prompt = |preface: Option<&str>| Transcript::UserPrompt {
            turn: 1,
            text: text(),
            voice: Voice::Human,
            preface: preface.map(str::to_owned),
        };
        let steering = Transcript::Steering {
            text: text(),
            voice: Voice::Human,
            preface: None,
        };
        // Steering joins a turn, so it is no anchor for a rewind.
        for (transcript, turn) in [
            (prompt(None), Some(1)),
            (prompt(Some("The folders shared with you")), Some(1)),
            (steering, None),
        ] {
            let human = json!({"type": "human", "text": "hello", "turn": turn});
            assert_eq!(shown(transcript), [human, Value::Null]);
        }
    }

    fn change(deferred: bool) -> Display {
        Display::Change {
            deferred,
            change: Change {
                path: "result.txt".into(),
                outcome: WriteOutcome::Committed,
                diff: None,
            },
        }
    }

    fn observation(deferred: bool) -> Display {
        let read = Observed::Read(Read {
            path: "source.txt".into(),
        });
        let site = ral_core::test_helper::site();
        Display::Observation {
            deferred,
            value: Observation::instant(site, None, read).encode(),
        }
    }

    /// A deferred fact has no call beside it to be read in, so it stands alone.
    #[test]
    fn a_helpers_facts_fold_into_the_dial_or_vanish_unless_deferred() {
        let bytes = vec![0xff, 0xfe];
        let call = Display::ToolCall {
            tool: "ral".into(),
            cmd: "ls".into(),
            summary: None,
        };
        let card = Display::Card {
            card: Card(vec![Mark::Raw { bytes }]),
        };
        for (fact, kinds, says) in [
            (call, ["tool_call", ""], "ls"),
            (card, ["card", "process_card"], "\u{fffd}\u{fffd}"),
            (change(false), ["card", "process_card"], "result.txt"),
            (change(true), ["card", "card"], "write result.txt committed"),
            (observation(false), ["process_card", ""], "source.txt"),
            (observation(true), ["card", "card"], "read source.txt"),
            (Display::Context { rows: vec![] }, ["process_card"; 2], ""),
        ] {
            let what = format!("{fact:?}");
            for (event, kind) in shown(fact).into_iter().zip(kinds) {
                assert_eq!(event["type"].as_str().unwrap_or_default(), kind, "{what}");
                let mut told = String::new();
                for mark in event["marks"].as_array().into_iter().flatten() {
                    told += mark["text"].as_str().unwrap_or_default();
                    for span in mark["spans"].as_array().into_iter().flatten() {
                        told += span["text"].as_str().unwrap();
                    }
                }
                told += event["cmd"].as_str().unwrap_or_default();
                assert!(kind.is_empty() || told.contains(says), "{event}");
            }
        }
    }

    #[test]
    fn a_stall_is_a_warning_beside_graded_provider_errors() {
        let terminal = || ProviderError::Terminal(ServiceFailure::new("an invalid URL"));
        let transient = ProviderError::Transient {
            cause: ServiceFailure::new("a silent stream"),
            attempts: 1,
        };
        let cut = |cause| ProviderError::Truncated {
            cause: Box::new(cause),
        };
        let stop_reason = "length".into();
        for (error, kind, severity) in [
            (terminal(), "provider_error", "bad"),
            (
                ProviderError::Cancelled(CancelSite::MidStream),
                "provider_error",
                "warn",
            ),
            (transient, "provider_error", "warn"),
            (
                cut(CutShort::OutputCap { stop_reason }),
                "provider_error",
                "warn",
            ),
            (cut(CutShort::Stalled(terminal())), "stalled", "warn"),
        ] {
            let [trunk, helper] = shown(Forensic::ProviderError { error });
            assert_eq!([&trunk["type"], &trunk["severity"]], [kind, severity]);
            assert_eq!(helper, Value::Null);
        }
    }

    #[test]
    fn a_helpers_errors_and_lost_engine_stay_in_the_log() {
        use ral_core::fact::{ConnectionClosed, ConnectionFailure, ProtocolPeer};
        let closed = ConnectionFailure::Closed(ConnectionClosed::Eof(ProtocolPeer::Engine));
        let replacing = Forensic::EngineReplacing {
            cause: ral_core::carrier::Disconnect::Lost(closed),
        };
        let error = Forensic::Error {
            text: "boom".into(),
        };
        for (fact, kind) in [(replacing, "warning"), (error, "error")] {
            let [trunk, helper] = shown(fact);
            assert_eq!(trunk["type"], kind);
            assert_eq!(helper, Value::Null);
        }
    }

    #[test]
    fn a_helper_shows_neither_boundaries_states_stop_reasons_nor_tokens() {
        for (signal, event) in [
            (
                Transient::Token("t".into()),
                json!({"type": "token", "text": "t"}),
            ),
            (
                Transient::State(AgentState::Ready),
                json!({"type": "state", "state": "ready"}),
            ),
            (
                Transient::StopReason("end_turn".into()),
                json!({"type": "stop_reason", "reason": "end_turn"}),
            ),
            (Transient::Boundary, json!({"type": "boundary"})),
        ] {
            assert_eq!(wire(transient(Role::Trunk, &signal)), event);
            assert_eq!(wire(transient(Role::Helper, &signal)), Value::Null);
        }
    }

    /// A router whose root, the first to be heard, is `ROOT`.
    fn router() -> Router {
        let mut router = Router::default();
        let token = router.route_transient(ROOT, &Transient::Token("hi".into()));
        assert_eq!(wire(token)["text"], "hi");
        router
    }

    const ROOT: AgentId = AgentId::new(7);
    const HELPER: AgentId = AgentId::new(8);
    const SIBLING: AgentId = AgentId::new(9);

    #[test]
    fn a_helpers_usage_counts_toward_the_one_bill_unless_unreported() {
        let mut router = router();
        for (unreported, input) in [(0, json!(7)), (1, Value::Null)] {
            let usage = Usage {
                input: 7,
                unreported,
                ..Usage::default()
            };
            let fact = Record::Forensic(Forensic::UsageDelta {
                usage,
                generation: None,
                provider: None,
            });
            for agent in [ROOT, HELPER] {
                assert_eq!(wire(router.route_fact(agent, &fact))["input"], input);
            }
        }
    }

    #[test]
    fn a_turn_on_a_plan_or_without_a_price_is_told_without_a_cost() {
        let mut router = router();
        for (unmetered, unpriced, dollars) in [
            (false, 0, json!(0.0)),
            (true, 0, Value::Null),
            (false, 1, Value::Null),
        ] {
            let usage = Usage {
                unmetered,
                unpriced,
                ..Usage::default()
            };
            let fact = Record::Forensic(Forensic::UsageDelta {
                usage,
                generation: None,
                provider: None,
            });
            assert_eq!(wire(router.route_fact(ROOT, &fact))["dollars"], dollars);
        }
    }

    #[test]
    fn a_finished_helper_is_named_with_its_outcome() {
        for (outcome, ok) in [
            (Status::Replied(()), true),
            (Status::Failed(Cause::Panicked("boom".into())), false),
        ] {
            let done = Record::Display(Display::SubagentDone {
                name: "letters".into(),
                outcome,
                elapsed_ms: 2_000,
            });
            let event = json!({
                "type": "helper_done", "name": "letters", "ok": ok, "elapsed_secs": 2.0
            });
            assert_eq!(wire(router().route_fact(ROOT, &done)), event);
        }
    }

    /// Each step says how many helpers are then busy, where that changed.
    #[test]
    fn helpers_are_busy_from_birth_or_work_until_ready_closed_or_dead() {
        type Step = fn(&mut Router, AgentId) -> Option<DesktopEvent>;
        const BORN: Step = Router::route_born;
        const WORKING: Step =
            |router, id| router.route_transient(id, &Transient::State(AgentState::AwaitingModel));
        const READY: Step =
            |router, id| router.route_transient(id, &Transient::State(AgentState::Ready));
        const CLOSED: Step =
            |router, id| router.route_fact(id, &Record::Control(Control::SessionClosed));
        const DIED: Step = |router, id| {
            let died = Transient::Died {
                reason: Cause::Ended,
                failures: vec![],
            };
            router.route_transient(id, &died)
        };
        let mut router = router();
        for (step, (act, agent, busy)) in [
            (BORN, ROOT, None),
            (BORN, HELPER, Some(1)),
            (BORN, HELPER, None),
            (BORN, SIBLING, Some(2)),
            (READY, HELPER, Some(1)),
            (READY, HELPER, None),
            (WORKING, HELPER, Some(2)),
            (WORKING, HELPER, None),
            (CLOSED, HELPER, Some(1)),
            (DIED, HELPER, None),
            (DIED, SIBLING, Some(0)),
            (DIED, SIBLING, None),
            (DIED, ROOT, None),
        ]
        .into_iter()
        .enumerate()
        {
            let expected = busy.map(|busy: u32| json!({"type": "helpers", "busy": busy}));
            assert_eq!(
                wire(act(&mut router, agent)),
                json!(expected),
                "step {step}"
            );
        }
        // The root's close ends its stream without waiting for its death.
        assert_eq!(wire(CLOSED(&mut router, ROOT)), json!({"type": "boundary"}));
    }

    #[test]
    fn a_line_is_one_ordered_batch_and_an_unshown_one_is_none() {
        let mut batches = Vec::new();
        let mut narrator = Narrator::new(|events| batches.push(json!(events)));
        let error = |text: &str| Record::Forensic(Forensic::Error { text: text.into() });
        let lines = [
            NonEmpty {
                first: error("first"),
                rest: vec![error("second")],
            },
            NonEmpty::one(Record::Control(Control::Cleared)),
            NonEmpty::one(Record::Transcript(Transcript::Rewound { anchor: 1 })),
        ];
        for (number, records) in (1..).zip(lines) {
            let line = Commit::placeholder(ROOT, number - 1, number, records);
            narrator.accept(Signal::Commit(NonEmpty::one(line)));
        }
        narrator.transient(HELPER, &Transient::Token("helper prose".into()));
        assert_eq!(
            batches,
            [
                json!([
                    {"type": "error", "message": "first"},
                    {"type": "error", "message": "second"},
                ]),
                json!([{"type": "rewound", "turn": 1}]),
            ]
        );
    }
}
