//! The page shows the log slices of the root and its helpers and, of the live state,
//! the root's unfinished answer and state and the number of busy helpers.
#![deny(clippy::wildcard_enum_match_arm)]

use super::messages::{DesktopEvent, marks_dto};
use exarch::card::{Card, change_card, observation_display_card};
use exarch::provider::Usage;
use exarch::record::{
    AgentId, AgentState, Commit, EnquiryAction, Event, Forensic, Record, Sign, Transcript,
    ViewEvent, Voice, prose,
};
use exarch::window::Window;
use std::collections::BTreeSet;

pub(crate) struct PageView {
    root: AgentId,
    /// The exarchate's folder, if it lies on this machine.
    run: Option<String>,
    helpers: BTreeSet<AgentId>,
    busy: u32,
    state: Option<AgentState>,
    /// The page's copy of the root's unfinished answer.
    open: String,
    /// Something has been drawn since `open` was said, which may have hidden it.
    hidden: bool,
}

impl PageView {
    pub(crate) fn new(root: AgentId, run: Option<String>) -> Self {
        Self {
            root,
            run,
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

    /// `asked` where this window asked for what the line takes up.
    pub(crate) fn slice(&mut self, commit: &Commit, asked: bool) -> Vec<DesktopEvent> {
        let of_root = commit.agent() == self.root;
        let mut events = Vec::new();
        for row in commit.records() {
            // It follows its message in its line; one of a resume follows none.
            if let Record::Transcript(Transcript::Attached(picture)) = row.value() {
                if let Some(DesktopEvent::Human { pictures, .. }) = events.last_mut() {
                    pictures.push(picture.clone());
                }
            } else {
                let projected = project(of_root, self.run.as_deref(), asked, row.value());
                events.extend(projected.into_iter().flatten());
            }
        }
        self.drawn(&events);
        events
    }

    pub(crate) fn drawn(&mut self, events: &[DesktopEvent]) {
        if events
            .iter()
            .any(|e| matches!(e, DesktopEvent::Answer { .. }))
        {
            self.open.clear();
        }
        // Each event may end the page's "thinking" mark.
        if !events.is_empty() {
            self.hidden = true;
            let _ = self.state.take_if(|state| state.pending());
        }
    }

    /// Return live updates since the last draw.
    pub(crate) fn live_updates(&mut self, window: &Window) -> Vec<DesktopEvent> {
        let mut events = Vec::new();
        let works = |&&helper: &&AgentId| {
            window.lives(helper)
                && (window.live_state(helper)).is_some_and(|state| state.vitals.state.pending())
        };
        let busy = u32::try_from(self.helpers.iter().filter(works).count())
            .expect("busy helper count exceeds u32::MAX");
        if busy != self.busy {
            self.busy = busy;
            self.hidden = true;
            events.push(DesktopEvent::Helpers { busy });
        }
        if let Some(state) = window.live_state(self.root) {
            events.extend(self.grown(&state.answer));
            events.extend(self.told(state.vitals.state));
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

/// Project a record to page events. A root message includes its prose before its event.
fn project(
    of_root: bool,
    run: Option<&str>,
    asked: bool,
    record: &Record,
) -> [Option<DesktopEvent>; 2] {
    if !of_root {
        return [of_helper(record), None];
    }
    let answered = match record {
        Record::Transcript(Transcript::AssistantMessage { message, .. }) => {
            prose(message).map(|text| DesktopEvent::Answer { text })
        }
        Record::Transcript(_) | Record::Control(_) | Record::Display(_) | Record::Forensic(_) => {
            None
        }
    };
    // Either ends the conversation, whose `Failure` says it.
    let said = matches!(
        record,
        Record::Forensic(Forensic::TeardownFailed { .. } | Forensic::EngineDisconnected { .. })
    );
    let told = match record {
        Record::Transcript(Transcript::Rewound { anchor }) => Some(DesktopEvent::Rewound {
            turn: *anchor,
            asked,
        }),
        Record::Display(ViewEvent::HarnessCall {
            verb: EnquiryAction::Give,
            subject: Some(name),
            outcome: Ok(_),
        }) if let Some(run) = run => Some(DesktopEvent::File {
            run: run.to_owned(),
            name: name.clone(),
        }),
        Record::Transcript(_) | Record::Control(_) | Record::Display(_) | Record::Forensic(_) => {
            event(record).filter(|_| !said).or_else(|| fact(record))
        }
    };
    [answered, told]
}

/// Of a helper the page is told what it changed, what it surfaced, which the user can read nowhere
/// else, and what it cost. (That it works is of the present.)
fn of_helper(record: &Record) -> Option<DesktopEvent> {
    match record {
        // The step that is open is the root's.
        Record::Display(ViewEvent::Change { change, .. }) => {
            Some(standalone_card(change_card(change)))
        }
        Record::Display(ViewEvent::Card { card }) => Some(process_card(card.clone())),
        Record::Forensic(Forensic::UsageDelta { usage, .. }) => spent(usage),
        Record::Transcript(_) | Record::Control(_) | Record::Display(_) | Record::Forensic(_) => {
            None
        }
    }
}

/// Urgent where it failed and no act of the agent's asked for it.
fn event(record: &Record) -> Option<DesktopEvent> {
    let event = Event::of(record)?;
    let urgent = event.sign == Sign::Fault && matches!(record, Record::Forensic(_));
    Some(DesktopEvent::event(event, urgent))
}

/// Project a root record that is not already an event.
fn fact(record: &Record) -> Option<DesktopEvent> {
    match record {
        Record::Transcript(Transcript::UserPrompt {
            text,
            turn,
            voice: Voice::Human,
            ..
        }) => Some(DesktopEvent::Human {
            text: text.clone(),
            turn: Some(*turn),
            pictures: Vec::new(),
        }),
        Record::Transcript(Transcript::Steering {
            text,
            voice: Voice::Human,
            ..
        }) => Some(DesktopEvent::Human {
            text: text.clone(),
            turn: None,
            pictures: Vec::new(),
        }),
        Record::Display(display) => drawn_display(display),
        Record::Forensic(Forensic::UsageDelta { usage, .. }) => spent(usage),
        Record::Transcript(_) | Record::Control(_) | Record::Forensic(_) => None,
    }
}

fn drawn_display(display: &ViewEvent) -> Option<DesktopEvent> {
    Some(match display {
        ViewEvent::ToolCall { tool, cmd, summary } => DesktopEvent::ToolCall {
            tool: tool.clone(),
            cmd: cmd.clone(),
            summary: summary.clone(),
        },
        ViewEvent::Observation { value, deferred } => {
            in_step(*deferred, observation_display_card(value)?)
        }
        ViewEvent::Change { change, .. } => standalone_card(change_card(change)),
        ViewEvent::Card { card } => standalone_card(card.clone()),
        ViewEvent::Readout { card } => process_card(card.clone()),
        // Events, or nothing to draw.
        ViewEvent::HarnessCall { .. }
        | ViewEvent::Skill { .. }
        | ViewEvent::SubagentDone { .. }
        | ViewEvent::Done { .. }
        | ViewEvent::Thinking { .. }
        | ViewEvent::Verdict { .. } => return None,
    })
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

/// A deferred fact has no step to be read in, so it stands alone.
fn in_step(deferred: bool, card: Card) -> DesktopEvent {
    if deferred {
        standalone_card(card)
    } else {
        process_card(card)
    }
}

/// An unreported turn carries no figures.
fn spent(usage: &Usage) -> Option<DesktopEvent> {
    (usage.unreported == 0).then(|| DesktopEvent::Usage {
        input: usage.input,
        output: usage.output,
        dollars: usage.exact_dollars().filter(|_| !usage.unmetered),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use exarch::card::{Change, Mark, RawBytes};
    use exarch::provider::ProviderError;
    use exarch::record::{Cause, Control, NonEmpty, Picture, Status};
    use ral_core::data::datum::Datum as _;
    use ral_core::fact::Read;
    use ral_core::shell::runtime::{Observation, Observed, WriteOutcome};
    use serde_json::{Value, json};

    fn as_json(event: Option<DesktopEvent>) -> Value {
        serde_json::to_value(event).unwrap()
    }

    fn words(value: &Value) -> String {
        match value {
            Value::Array(all) => all.iter().map(words).collect(),
            Value::Object(map) => (map.iter())
                .map(|(key, value)| {
                    let said = value.as_str().filter(|_| key == "text" || key == "label");
                    said.map_or_else(|| words(value), str::to_owned)
                })
                .collect(),
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => String::new(),
        }
    }

    /// An event as `[sign, head, beneath, urgent, hint]`, a card as `[type, words]`.
    fn gist(event: &Value) -> Value {
        let marks = event["marks"].as_array();
        match event["type"].as_str() {
            Some("event") => {
                let (head, beneath) = marks.unwrap().split_first().unwrap();
                let beneath: String = beneath.iter().map(words).collect();
                json!([
                    event["sign"],
                    words(head),
                    beneath,
                    event["urgent"],
                    event["hint"]
                ])
            }
            Some(kind @ ("card" | "process_card")) => json!([kind, words(&event["marks"])]),
            _ => event.clone(),
        }
    }

    /// How `record` appears on the page for the root and for a helper.
    fn shown(record: impl Into<Record>) -> [Value; 2] {
        let record = record.into();
        [true, false].map(|of_root| {
            (project(of_root, None, false, &record).into_iter().flatten())
                .map(|event| gist(&as_json(Some(event))))
                .collect()
        })
    }

    fn change(deferred: bool) -> ViewEvent {
        ViewEvent::Change {
            deferred,
            change: Change {
                path: "result.txt".into(),
                outcome: WriteOutcome::Committed,
                diff: None,
            },
        }
    }

    fn observation(deferred: bool) -> ViewEvent {
        let read = Observed::Read(Read {
            path: "source.txt".into(),
        });
        let site = ral_core::test_helper::site();
        ViewEvent::Observation {
            deferred,
            value: Observation::instant(site, "/work".into(), None, read).encode(),
        }
    }

    fn usage(unreported: u32, unmetered: bool, unpriced: u32) -> Forensic {
        Forensic::UsageDelta {
            usage: Usage {
                input: 7,
                unreported,
                unmetered,
                unpriced,
                ..Usage::default()
            },
            generation: None,
            provider: None,
        }
    }

    fn answer(text: &str, stop_reason: &str) -> Record {
        let message = json!({"role": "Assistant", "content": [{"Text": text}]});
        Transcript::AssistantMessage {
            turn: 1,
            message: serde_json::from_value(message).unwrap(),
            stop_reason: Some(stop_reason.into()),
            reply_author: None,
        }
        .into()
    }

    #[test]
    fn what_the_page_is_told_of_each_record() {
        use ral_core::fact::{ConnectionClosed, ConnectionFailure, ProtocolPeer};
        let human = |turn: Option<u64>| json!({"type": "human", "text": "hello", "turn": turn, "pictures": []});
        let spent =
            |dollars: Value| json!({"type": "usage", "input": 7, "output": 0, "dollars": dollars});
        let text = || "hello".to_owned();
        let closed = ConnectionFailure::Closed(ConnectionClosed::Eof(ProtocolPeer::Engine));
        let call = ViewEvent::ToolCall {
            tool: "ral".into(),
            cmd: "ls".into(),
            summary: None,
        };
        let card = ViewEvent::Card {
            card: Card(vec![Mark::Raw {
                bytes: RawBytes(vec![0xff, 0xfe]),
            }]),
        };
        let refused = ViewEvent::HarnessCall {
            verb: EnquiryAction::Message,
            subject: Some("bob".into()),
            outcome: Err("no live agent by that name".into()),
        };
        let done = |outcome| ViewEvent::SubagentDone {
            name: "hunter".into(),
            outcome,
            elapsed_ms: 72_000,
        };
        let rows: [(Record, Value, Value); 19] = [
            (
                Transcript::UserPrompt {
                    turn: 1,
                    text: text(),
                    voice: Voice::Human,
                }
                .into(),
                json!([human(Some(1))]),
                json!([]),
            ),
            (
                // Steering joins a turn, so it is no anchor for a rewind.
                Transcript::Steering {
                    text: text(),
                    voice: Voice::Human,
                }
                .into(),
                json!([human(None)]),
                json!([]),
            ),
            (
                Transcript::Rewound { anchor: 3 }.into(),
                json!([{"type": "rewound", "turn": 3, "asked": false}]),
                json!([]),
            ),
            (
                answer("hello", "content_filter"),
                json!([
                    {"type": "answer", "text": "hello"},
                    ["▪", "turn stopped: content_filter", "", false, null]
                ]),
                json!([]),
            ),
            (
                Forensic::Cancelled.into(),
                json!([["╳", "turn cancelled", "", true, null]]),
                json!([]),
            ),
            (
                Forensic::TeardownFailed {
                    failure: "still there".into(),
                }
                .into(),
                json!([]),
                json!([]),
            ),
            (
                call.into(),
                json!([{"type": "tool_call", "tool": "ral", "cmd": "ls", "summary": null}]),
                json!([]),
            ),
            (
                card.into(),
                json!([["card", "\u{fffd}\u{fffd}"]]),
                json!([["process_card", "\u{fffd}\u{fffd}"]]),
            ),
            (
                change(false).into(),
                json!([["card", "write result.txt committed"]]),
                json!([["card", "write result.txt committed"]]),
            ),
            (
                change(true).into(),
                json!([["card", "write result.txt committed"]]),
                json!([["card", "write result.txt committed"]]),
            ),
            (
                observation(false).into(),
                json!([["process_card", "read source.txt"]]),
                json!([]),
            ),
            (
                observation(true).into(),
                json!([["card", "read source.txt"]]),
                json!([]),
            ),
            (
                refused.into(),
                json!([[
                    "╳",
                    "message [bob] refused: no live agent by that name",
                    "",
                    false,
                    null
                ]]),
                json!([]),
            ),
            (
                done(Status::Failed(Cause::Panicked("boom".into()))).into(),
                json!([[
                    "╳",
                    "agent [hunter] failed after 1 min 12 secs: panicked: boom",
                    "",
                    false,
                    null
                ]]),
                json!([]),
            ),
            (
                Forensic::Error {
                    text: "boom".into(),
                }
                .into(),
                json!([["╳", "error boom", "", true, null]]),
                json!([]),
            ),
            (
                Forensic::ProviderError {
                    error: ProviderError::Truncated {
                        stop_reason: "max_tokens".into(),
                    },
                }
                .into(),
                json!([["╳", "error truncated", "stop_reasonmax_tokens", true, null]]),
                json!([]),
            ),
            (
                Forensic::EngineReplacing {
                    cause: ral_core::carrier::Disconnect::Lost(closed),
                }
                .into(),
                json!([[
                    "╳",
                    "engine lost and being replaced: the connection to the engine closed: end of stream from the engine",
                    "",
                    true,
                    null
                ]]),
                json!([]),
            ),
            (
                usage(0, false, 0).into(),
                json!([spent(json!(0.0))]),
                json!([spent(json!(0.0))]),
            ),
            // On a plan there is no price to tell.
            (
                usage(0, true, 0).into(),
                json!([spent(Value::Null)]),
                json!([spent(Value::Null)]),
            ),
        ];
        for (record, root, helper) in rows {
            let what = format!("{record:?}");
            assert_eq!(shown(record), [root, helper], "{what}");
        }
        for (unreported, unpriced, root) in [(1, 0, json!([])), (0, 1, json!([spent(Value::Null)]))]
        {
            assert_eq!(shown(usage(unreported, false, unpriced))[0], root);
        }
    }

    #[test]
    fn an_event_crosses_with_its_head_first() {
        let cancelled = Record::Forensic(Forensic::Cancelled);
        assert_eq!(
            as_json(event(&cancelled)),
            json!({
                "type": "event",
                "sign": "╳",
                "marks": [{"mark": "text", "spans": [
                    {"role": "bad", "text": "turn"},
                    {"text": " "},
                    {"text": "cancelled"},
                ]}],
                "hint": null,
                "urgent": true,
            })
        );
    }

    const ROOT: AgentId = AgentId::new(7);

    fn slice(picture: &mut PageView, records: NonEmpty<Record>) -> Value {
        json!(picture.slice(&Commit::placeholder(ROOT, 1, records), false))
    }

    #[test]
    fn a_picture_goes_to_the_message_before_it_and_has_no_event() {
        let both = crate::test_fixture::pictures();
        let [low, high] = &both;
        let picture = |p: &Picture| Record::Transcript(Transcript::Attached(p.clone()));
        let steering = |text: &str| {
            Record::Transcript(Transcript::Steering {
                text: text.into(),
                voice: Voice::Human,
            })
        };
        let mut view = PageView::new(ROOT, None);
        let records = NonEmpty {
            first: steering("two"),
            rest: vec![picture(low), picture(high), steering("one"), picture(high)],
        };
        let human = |text: &str, pictures: &[Picture]| json!({"type": "human", "text": text, "turn": null, "pictures": pictures});
        let told = slice(&mut view, records);
        assert_eq!(told, json!([human("two", &both), human("one", &both[1..])]));
        assert_eq!(slice(&mut view, NonEmpty::one(picture(low))), json!([]));
    }

    #[test]
    fn a_line_is_one_ordered_batch() {
        let error = |text: &str| Record::Forensic(Forensic::Error { text: text.into() });
        let mut picture = PageView::new(ROOT, None);
        let records = NonEmpty {
            first: error("first"),
            rest: vec![error("second"), Record::Forensic(Forensic::Cancelled)],
        };
        let told = slice(&mut picture, records);
        let told: Vec<_> = told.as_array().unwrap().iter().map(gist).collect();
        assert_eq!(
            json!(told),
            json!([
                ["╳", "error first", "", true, null],
                ["╳", "error second", "", true, null],
                ["╳", "turn cancelled", "", true, null],
            ])
        );
    }

    #[test]
    fn a_file_the_root_gave_is_one_to_save_only_from_here() {
        let row = |outcome: Result<&str, &str>| {
            NonEmpty::one(Record::Display(ViewEvent::HarnessCall {
                verb: EnquiryAction::Give,
                subject: Some("poster.pdf".into()),
                outcome: outcome.map(str::to_owned).map_err(str::to_owned),
            }))
        };
        let given = || row(Ok("/kept/poster.pdf"));
        let told = |run: Option<&str>, records| {
            let mut picture = PageView::new(ROOT, run.map(str::to_owned));
            slice(&mut picture, records)
        };
        assert_eq!(
            told(Some("r"), given()),
            json!([{"type": "file", "run": "r", "name": "poster.pdf"}])
        );
        assert_eq!(told(None, given())[0]["type"], "event");
        assert_eq!(told(Some("r"), row(Err("too large")))[0]["type"], "event");
        let mut picture = PageView::new(ROOT, Some("r".into()));
        let helper = Commit::placeholder(AgentId::new(8), 1, given());
        assert!(picture.slice(&helper, false).is_empty());
    }

    #[test]
    fn open_sends_growth_and_is_said_again_after_what_may_hide_it() {
        let mut picture = PageView::new(ROOT, None);
        let open = |keep: u32, text: &str| json!({"type": "open", "keep": keep, "text": text});
        assert_eq!(as_json(picture.grown("a\u{1f600}")), open(0, "a\u{1f600}"));
        assert_eq!(as_json(picture.grown("a\u{1f600}")), Value::Null);
        assert_eq!(as_json(picture.grown("a\u{1f600}b")), open(3, "b"));
        picture.drawn(&[DesktopEvent::Helpers { busy: 1 }]);
        assert_eq!(as_json(picture.grown("a\u{1f600}b")), open(4, ""));
        assert_eq!(as_json(picture.grown("c")), open(0, "c"));
        assert_eq!(
            slice(&mut picture, NonEmpty::one(answer("c\n", "end_turn"))),
            json!([{"type": "answer", "text": "c\n"}])
        );
        assert_eq!(as_json(picture.grown("d")), open(0, "d"));
    }

    #[test]
    fn a_pending_state_is_told_again_after_a_slice_that_drew() {
        let mut picture = PageView::new(ROOT, None);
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
