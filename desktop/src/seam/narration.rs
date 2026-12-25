//! What the page draws of a run: the slices of the root and its helpers, folded by role, and of
//! the present the root's unfinished answer and state and how many helpers are at work.
#![deny(clippy::wildcard_enum_match_arm)]

use crate::wire::{DesktopEvent, ReadoutDto, Severity, marks_dto};
use exarch::card::{Card, change_card, observation_display_card};
use exarch::provider::{ProviderError, StopReason, notable_stop};
use exarch::record::fault::Readout;
use exarch::record::{
    AgentId, AgentState, Commit, Control, Display, Forensic, Record, Status, Transcript, Voice,
    context_rows_card,
};
use exarch::window::Window;
use std::collections::BTreeSet;

pub(crate) struct Picture {
    root: AgentId,
    helpers: BTreeSet<AgentId>,
    busy: u32,
    state: Option<AgentState>,
    /// The page's copy of the root's unfinished answer.
    open: String,
    /// Something has been drawn since `open` was said, which may have hidden it.
    hidden: bool,
}

impl Picture {
    pub(crate) fn new(root: AgentId) -> Self {
        Self {
            root,
            helpers: BTreeSet::new(),
            busy: 0,
            state: None,
            open: String::new(),
            hidden: false,
        }
    }

    pub(crate) fn born(&mut self, agent: AgentId) {
        if agent != self.root {
            let _ = self.helpers.insert(agent);
        }
    }

    pub(crate) fn slice(&mut self, commit: &Commit) -> Vec<DesktopEvent> {
        let role = if commit.agent() == self.root {
            Role::Trunk
        } else {
            Role::Helper
        };
        let events: Vec<_> = (commit.records().iter())
            .flat_map(|row| [stop_reason(role, row.value()), project(role, row.value())])
            .flatten()
            .collect();
        self.drawn(&events);
        events
    }

    fn drawn(&mut self, events: &[DesktopEvent]) {
        if events
            .iter()
            .any(|e| matches!(e, DesktopEvent::Token { .. }))
        {
            self.open.clear();
        }
        // Each event may end the page's "thinking" mark.
        if !events.is_empty() {
            self.hidden = true;
            let _ = self.state.take_if(|state| state.pending());
        }
    }

    /// What of the present has changed on the page.
    pub(crate) fn present(&mut self, window: &Window) -> Vec<DesktopEvent> {
        let mut events = Vec::new();
        let works = |&&helper: &&AgentId| {
            window.lives(helper)
                && (window.present(helper)).is_some_and(|now| now.vitals.state.pending())
        };
        let busy = u32::try_from(self.helpers.iter().filter(works).count())
            .expect("busy helper count exceeds u32::MAX");
        if busy != self.busy {
            self.busy = busy;
            self.hidden = true;
            events.push(DesktopEvent::Helpers { busy });
        }
        if let Some(now) = window.present(self.root) {
            events.extend(self.grown(now.answer.text()));
            events.extend(self.told(now.vitals.state));
        }
        events
    }

    fn grown(&mut self, answer: &str) -> Option<DesktopEvent> {
        let hidden = std::mem::take(&mut self.hidden) && !answer.is_empty();
        if answer == self.open && !hidden {
            return None;
        }
        let (keep, add) = (answer.strip_prefix(&self.open))
            .map_or((0, answer), |add| (self.open.encode_utf16().count(), add));
        let event = DesktopEvent::Open {
            keep: u32::try_from(keep).expect("unfinished answer exceeds u32::MAX"),
            text: add.to_owned(),
        };
        answer.clone_into(&mut self.open);
        Some(event)
    }

    fn told(&mut self, state: AgentState) -> Option<DesktopEvent> {
        (self.state.replace(state) != Some(state)).then(|| DesktopEvent::State {
            state: state.into(),
        })
    }
}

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
        | ProviderError::TooLarge { .. }
        | ProviderError::Terminal(_)
        | ProviderError::Credential(_)
        | ProviderError::Unavailable(_) => Severity::Bad,
        ProviderError::Cancelled
        | ProviderError::Transient { .. }
        | ProviderError::Refused(_)
        | ProviderError::Truncated { .. } => Severity::Warn,
    }
}

/// The word owed on why the trunk's reply stopped, ahead of its `Boundary`.
fn stop_reason(role: Role, record: &Record) -> Option<DesktopEvent> {
    let Record::Transcript(Transcript::AssistantMessage {
        stop_reason: Some(raw),
        ..
    }) = record
    else {
        return None;
    };
    (role == Role::Trunk).then(|| notable(raw)).flatten()
}

fn notable(raw: &str) -> Option<DesktopEvent> {
    notable_stop(&StopReason::from(raw.to_owned())).then(|| DesktopEvent::StopReason {
        reason: raw.to_owned(),
    })
}

/// Of the transcript, only the trunk's human messages, rewinds and reply ends are drawn.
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
        Transcript::AssistantMessage { .. } if role == Role::Trunk => Some(DesktopEvent::Boundary),
        Transcript::UserPrompt { .. }
        | Transcript::Steering { .. }
        | Transcript::System { .. }
        | Transcript::Notice { .. }
        | Transcript::Briefed { .. }
        | Transcript::Resumed { .. }
        | Transcript::AssistantMessage { .. }
        | Transcript::ToolDispatched { .. }
        | Transcript::ToolResult(_)
        | Transcript::Looked(_)
        | Transcript::Gisted { .. }
        | Transcript::Folded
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
        Display::Resources { card } => Some(process_card(card.clone())),
        Display::Answer { text } if role == Role::Trunk => {
            Some(DesktopEvent::Token { text: text.clone() })
        }
        Display::SubagentDone {
            name,
            outcome,
            elapsed_ms,
        } => {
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
        Display::Done { .. }
        | Display::Thinking { .. }
        | Display::Answer { .. }
        | Display::Verdict { .. } => None,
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
        Forensic::Cancelled | Forensic::Retried { .. } if role == Role::Trunk => {
            Some(DesktopEvent::Boundary)
        }
        Forensic::Cancelled
        | Forensic::Nudge { .. }
        | Forensic::SystemNote { .. }
        | Forensic::HarnessResult { .. }
        | Forensic::Reap { .. }
        | Forensic::Prune { .. }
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
        Record::Control(Control::SessionClosed) if role == Role::Trunk => {
            Some(DesktopEvent::Boundary)
        }
        Record::Control(_) => None,
        Record::Display(record) => display(role, record),
        Record::Forensic(record) => forensic(role, record),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exarch::card::{Change, Mark};
    use exarch::failure::ServiceFailure;
    use exarch::provider::{CutShort, Usage};
    use exarch::record::{Cause, NonEmpty};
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
            value: Observation::instant(site, "/work".into(), None, read).encode(),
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
            (ProviderError::Cancelled, "provider_error", "warn"),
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

    fn usage(usage: Usage) -> [Value; 2] {
        shown(Forensic::UsageDelta {
            usage,
            generation: None,
            provider: None,
        })
    }

    #[test]
    fn a_helpers_usage_counts_toward_the_one_bill_unless_unreported() {
        for (unreported, input) in [(0, json!(7)), (1, Value::Null)] {
            let told = usage(Usage {
                input: 7,
                unreported,
                ..Usage::default()
            });
            for event in told {
                assert_eq!(event["input"], input);
            }
        }
    }

    #[test]
    fn a_turn_on_a_plan_or_without_a_price_is_told_without_a_cost() {
        for (unmetered, unpriced, dollars) in [
            (false, 0, json!(0.0)),
            (true, 0, Value::Null),
            (false, 1, Value::Null),
        ] {
            let [trunk, _] = usage(Usage {
                unmetered,
                unpriced,
                ..Usage::default()
            });
            assert_eq!(trunk["dollars"], dollars);
        }
    }

    #[test]
    fn a_finished_helper_is_named_with_its_outcome() {
        for (outcome, ok) in [
            (Status::Replied(()), true),
            (Status::Failed(Cause::Panicked("boom".into())), false),
        ] {
            let done = Display::SubagentDone {
                name: "letters".into(),
                outcome,
                elapsed_ms: 2_000,
            };
            let event = json!({
                "type": "helper_done", "name": "letters", "ok": ok, "elapsed_secs": 2.0
            });
            assert_eq!(shown(done), [event.clone(), event]);
        }
    }

    #[test]
    fn only_a_notable_stop_is_told() {
        assert_eq!(wire(notable("content_filter"))["reason"], "content_filter");
        for ordinary in ["end_turn", "stop", "tool_use", "max_tokens", "replied"] {
            assert_eq!(wire(notable(ordinary)), Value::Null, "{ordinary}");
        }
    }

    const ROOT: AgentId = AgentId::new(7);

    fn slice(picture: &mut Picture, records: NonEmpty<Record>) -> Value {
        json!(picture.slice(&Commit::placeholder(ROOT, 1, records)))
    }

    #[test]
    fn a_line_is_one_ordered_batch_and_only_the_roots_tail_bounds() {
        let error = |text: &str| Record::Forensic(Forensic::Error { text: text.into() });
        let mut picture = Picture::new(ROOT);
        let records = NonEmpty {
            first: error("first"),
            rest: vec![error("second"), Record::Forensic(Forensic::Cancelled)],
        };
        assert_eq!(
            slice(&mut picture, records),
            json!([
                {"type": "error", "message": "first"},
                {"type": "error", "message": "second"},
                {"type": "boundary"},
            ])
        );
        let closed = Record::Control(Control::SessionClosed);
        assert_eq!(shown(closed), [json!({"type": "boundary"}), Value::Null]);
    }

    #[test]
    fn open_sends_growth_and_is_said_again_after_what_may_hide_it() {
        let mut picture = Picture::new(ROOT);
        let open = |keep: u32, text: &str| json!({"type": "open", "keep": keep, "text": text});
        assert_eq!(wire(picture.grown("a\u{1f600}")), open(0, "a\u{1f600}"));
        assert_eq!(wire(picture.grown("a\u{1f600}")), Value::Null);
        assert_eq!(wire(picture.grown("a\u{1f600}b")), open(3, "b"));
        picture.drawn(&[DesktopEvent::Helpers { busy: 1 }]);
        assert_eq!(wire(picture.grown("a\u{1f600}b")), open(4, ""));
        assert_eq!(wire(picture.grown("c")), open(0, "c"));
        let answer = Record::Display(Display::Answer { text: "c\n".into() });
        assert_eq!(
            slice(&mut picture, NonEmpty::one(answer)),
            json!([{"type": "token", "text": "c\n"}])
        );
        assert_eq!(wire(picture.grown("d")), open(0, "d"));
    }

    #[test]
    fn a_pending_state_is_told_again_after_a_slice_that_drew() {
        let mut picture = Picture::new(ROOT);
        let drawn = || NonEmpty::one(Record::Forensic(Forensic::Error { text: "e".into() }));
        let unshown = NonEmpty::one(Record::Control(Control::Cleared));
        for (state, again) in [
            (AgentState::AwaitingModel, true),
            (AgentState::Ready, false),
        ] {
            assert!(picture.told(state).is_some());
            assert!(picture.told(state).is_none());
            let _ = slice(&mut picture, unshown.clone());
            assert!(picture.told(state).is_none());
            let _ = slice(&mut picture, drawn());
            assert_eq!(picture.told(state).is_some(), again);
        }
    }
}
