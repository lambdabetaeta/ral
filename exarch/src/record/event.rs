//! How a record reads to a person. A record is a fact; an [`Event`] is computed
//! from it on reading, never stored, and only drawn: what a reader does it
//! decides from the record. No text for the model is made from one.

use super::fault::{self, Remedy};
use super::mail::{read_events, read_wakeup};
use super::posting::read_notice;
use super::{Control, EnquiryAction, Forensic, Record, Status, Transcript, ViewEvent, Voice};
use crate::card::{self, DrawnObservation, Field, FieldVal, Mark, Role, Span};
use crate::provider::{PATIENCE, StopReason, notable_stop};
use ral_core::data::FOValue;
use ral_core::data::json::{JsonDocument, user};
use ral_core::data::print::{PrintParams, pretty_print};
use ral_core::fact::Done;
use ral_core::syntax::is_hidden;
use std::time::Duration;

/// How a value within a listened event is printed.
const PRINT: PrintParams = PrintParams {
    max_width: 80,
    max_string: 0,
    max_depth: 8,
    min_quote_hashes: 0,
    quote_bytes: false,
    max_bytes: 16 * 1024,
};

/// `text`, a stranger's, with nothing but `\n` that moves the cursor or reorders the line.
fn inert(text: &str) -> String {
    text.replace(|c| c == '\t' || is_hidden(c), " ")
}

/// An event a listener heard, as the fields of its `data`; without any, the line it came as.
fn heard(line: &str) -> Mark {
    let value = JsonDocument::parse(line.as_bytes())
        .ok()
        .and_then(|json| user::read(json.root()).ok());
    let data = match &value {
        Some(FOValue::Map { entries }) => entries.iter().rfind(|(key, _)| key == "data"),
        _ => None,
    };
    let entries = match data {
        Some((_, FOValue::Map { entries })) if !entries.is_empty() => entries,
        _ => {
            let spans = vec![Span::plain(inert(line))];
            return Mark::Text { spans };
        }
    };
    let field = |(key, value): &(String, FOValue)| {
        let text = if let FOValue::String { value } = value {
            value.clone()
        } else {
            pretty_print(value, &PRINT)
        };
        Field {
            // A label is not wrapped, so it is one short line.
            label: inert(key).replace('\n', " ").chars().take(32).collect(),
            value: FieldVal::inline(vec![Span::plain(inert(&text))]),
        }
    };
    Mark::Fields {
        rows: entries.iter().map(field).collect(),
    }
}

/// An event's source or failure status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sign {
    Out,
    Back,
    Note,
    Fault,
}

impl Sign {
    #[must_use]
    pub const fn glyph(self) -> &'static str {
        match self {
            Self::Out => "↗",
            Self::Back => "↘",
            Self::Note => "▪",
            Self::Fault => "╳",
        }
    }

    #[must_use]
    pub const fn gloss(self) -> &'static str {
        match self {
            Self::Out => "the agent acts",
            Self::Back => "something comes back",
            Self::Note => "exarch says",
            Self::Fault => "failed, refused or cancelled",
        }
    }
}

/// One event: `verb [brackets] words`, with what is long beneath it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub sign: Sign,
    pub head: Vec<Span>,
    pub beneath: Vec<Mark>,
    pub remedy: Option<Remedy>,
}

impl Event {
    /// The only place a head is put together.
    pub(super) fn new(sign: Sign, verb: &str, brackets: Option<&str>, words: &str) -> Self {
        let (verb_ink, words_ink) = match sign {
            Sign::Fault => (Role::Bad, Role::Plain),
            Sign::Out | Sign::Back | Sign::Note => (Role::Muted, Role::Muted),
        };
        let mut head = vec![Span::new(verb_ink, verb)];
        if let Some(name) = brackets.filter(|name| !name.is_empty()) {
            head.extend([
                Span::plain(" "),
                Span::new(Role::Strong, format!("[{name}]")),
            ]);
        }
        if !words.is_empty() {
            head.extend([Span::plain(" "), Span::new(words_ink, words)]);
        }
        Self {
            sign,
            head,
            beneath: Vec::new(),
            remedy: None,
        }
    }

    /// `text` on the rows beneath, where there is any.
    fn under(mut self, role: Role, text: &str) -> Self {
        if !text.is_empty() {
            let spans = vec![Span::new(role, text)];
            self.beneath.push(Mark::Text { spans });
        }
        self
    }

    /// An unrecorded error, such as a mistyped command or window failure.
    #[must_use]
    pub fn error(text: &str) -> Self {
        Self::new(Sign::Fault, "error", None, text)
    }

    /// An unrecorded notice from exarch.
    #[must_use]
    pub fn note(text: &str) -> Self {
        Self::new(Sign::Note, "note", None, text)
    }

    #[must_use]
    pub fn of(record: &Record) -> Option<Self> {
        match record {
            Record::Transcript(transcript) => Self::transcript(transcript),
            Record::Control(Control::Dismissed) => {
                let words = "it does nothing until a message wakes it";
                Some(Self::new(Sign::Note, "dismissed:", None, words))
            }
            Record::Control(_) => None,
            Record::Display(display) => Self::display(display),
            Record::Forensic(forensic) => Self::forensic(forensic),
        }
    }

    fn transcript(transcript: &Transcript) -> Option<Self> {
        Some(match transcript {
            Transcript::UserPrompt { text, voice, .. } | Transcript::Steering { text, voice } => {
                return Self::arrived(text, *voice);
            }
            Transcript::AssistantMessage {
                stop_reason: Some(raw),
                ..
            } if notable_stop(&StopReason::from(raw.clone())) => {
                Self::new(Sign::Note, "turn", None, &format!("stopped: {raw}"))
            }
            Transcript::Rewound { anchor } => {
                let name = format!("turn {anchor}");
                Self::new(Sign::Note, "rewind", Some(&name), "")
            }
            Transcript::Cleared => Self::new(Sign::Note, "clear", None, ""),
            Transcript::Attached(picture) => {
                Self::new(Sign::Back, "picture", Some(&picture.shape()), "")
            }
            Transcript::System { .. }
            | Transcript::Notice { .. }
            | Transcript::Briefed { .. }
            | Transcript::Resumed { .. }
            | Transcript::AssistantMessage { .. }
            | Transcript::ToolDispatched { .. }
            | Transcript::ToolResult(_)
            | Transcript::Looked { .. }
            | Transcript::Gisted { .. }
            | Transcript::Folded { .. } => return None,
        })
    }

    /// A post, a wakeup or a listener's events, read back; one that cannot be is shown whole.
    fn arrived(text: &str, voice: Voice) -> Option<Self> {
        let (verb, read) = match voice {
            Voice::Peer => {
                if let Some((server, events)) = read_events(text) {
                    let mut event = Self::new(Sign::Back, "message", Some(server), "");
                    let blank = || Mark::Text { spans: Vec::new() };
                    let parted = events.lines().flat_map(|line| [blank(), heard(line)]);
                    event.beneath = parted.skip(1).collect();
                    return Some(event);
                }
                ("post", read_notice(text))
            }
            Voice::Wakeup => ("wakeup", read_wakeup(text)),
            Voice::Human | Voice::Relay => return None,
        };
        let (name, words) = read.map_or((None, text), |(name, words)| (Some(name), words));
        Some(Self::new(Sign::Back, verb, name, "").under(Role::Plain, words))
    }

    /// A look has no name, so its brackets hold what came of it.
    fn act(act: EnquiryAction, subject: Option<&str>, outcome: &Result<String, String>) -> Self {
        let verb = act.verb();
        let looked = |sign, came: &str| {
            Self::new(sign, verb, Some(came), "").under(Role::Path, subject.unwrap_or_default())
        };
        let bare = || Self::new(Sign::Out, verb, subject, "");
        match (act, outcome) {
            (EnquiryAction::Look, Err(why)) => looked(Sign::Fault, &format!("refused: {why}")),
            (_, Err(why)) => Self::new(Sign::Fault, verb, subject, &format!("refused: {why}")),
            (EnquiryAction::Look, Ok(shape)) => looked(Sign::Out, shape),
            (EnquiryAction::Spawn | EnquiryAction::Post | EnquiryAction::Config, Ok(said)) => {
                bare().under(Role::Plain, said)
            }
            (EnquiryAction::Reply, Ok(value)) => bare().under(Role::Code, value),
            (
                EnquiryAction::New
                | EnquiryAction::Branch
                | EnquiryAction::Stop
                | EnquiryAction::Dismiss
                | EnquiryAction::Schedule
                | EnquiryAction::Unschedule
                | EnquiryAction::Pin
                | EnquiryAction::Unpin
                | EnquiryAction::Gist
                | EnquiryAction::McpCall
                | EnquiryAction::Give,
                Ok(said),
            ) => Self::new(Sign::Out, verb, subject, said),
        }
    }

    fn display(display: &ViewEvent) -> Option<Self> {
        Some(match display {
            ViewEvent::HarnessCall {
                verb,
                subject,
                outcome,
            } => Self::act(*verb, subject.as_deref(), outcome),
            ViewEvent::Skill { name } => Self::new(Sign::Out, "skill", Some(name), "loaded"),
            ViewEvent::Observation { value, .. } => {
                return DrawnObservation::decode(value).and_then(Self::observed);
            }
            ViewEvent::SubagentDone {
                name,
                outcome,
                elapsed_ms,
            } => {
                let took = crate::clock::took(Duration::from_millis(*elapsed_ms));
                let (sign, words) = match outcome {
                    Status::Replied(()) => (Sign::Back, format!("replied after {took}")),
                    Status::Stopped => (Sign::Back, format!("stopped after {took}")),
                    Status::Failed(why) => (Sign::Fault, format!("failed after {took}: {why}")),
                };
                Self::new(sign, "agent", Some(name), &words)
            }
            ViewEvent::Done {
                id,
                title,
                elapsed_ms,
                outcome,
            } => {
                let sign = if matches!(outcome, Done::Ok(())) {
                    Sign::Back
                } else {
                    Sign::Fault
                };
                let (how, detail) = outcome.parts();
                let took = crate::clock::took(Duration::from_millis(*elapsed_ms));
                let detail = detail.map_or_default(|detail| format!(": {detail}"));
                let words = format!("{how} after {took}{detail}");
                Self::new(sign, "errand", Some(&format!("#{id} {title}")), &words)
            }
            ViewEvent::Thinking { .. }
            | ViewEvent::ToolCall { .. }
            | ViewEvent::Verdict { .. }
            | ViewEvent::Change { .. }
            | ViewEvent::Card { .. }
            | ViewEvent::Readout { .. } => return None,
        })
    }

    /// An effect is no event: the call that made it shows it.
    fn observed(landed: DrawnObservation) -> Option<Self> {
        match landed {
            DrawnObservation::Effect(_) => None,
            DrawnObservation::Surfaced(check) => {
                let mut words = check.decision().to_string();
                if !check.fields.is_empty() {
                    words = format!("{words}: {}", card::capability_fields(&check.fields));
                }
                let resource = check.resource.to_string();
                Some(Self::new(Sign::Fault, "check", Some(&resource), &words))
            }
            DrawnObservation::Announced(worker) => {
                let name = format!("#{} {}", worker.id.0, worker.title);
                Some(Self::new(Sign::Out, "errand", Some(&name), "started"))
            }
        }
    }

    fn forensic(forensic: &Forensic) -> Option<Self> {
        let fault = |verb, words: &str| Self::new(Sign::Fault, verb, None, words);
        Some(match forensic {
            Forensic::ProviderError { error } => fault::event(error),
            Forensic::Error { text } => Self::error(text),
            Forensic::TeardownFailed { failure } => Self::error(failure),
            Forensic::EngineDisconnected { cause } => fault("engine", &format!("lost: {cause}")),
            Forensic::EngineReplacing { cause } => {
                fault("engine", &format!("lost and being replaced: {cause}"))
            }
            Forensic::Cancelled => fault("turn", "cancelled"),
            Forensic::Retried { error } => {
                let minutes = PATIENCE.as_secs() / 60;
                let words =
                    format!("failed, and is made again for up to {minutes} minutes: {error}");
                Self::new(Sign::Note, "request", None, &words)
            }
            Forensic::SystemNote { text } => Self::note(text),
            Forensic::TurnStarted { .. }
            | Forensic::UsageDelta { .. }
            | Forensic::Nudge { .. }
            | Forensic::Reap { .. }
            | Forensic::Prune { .. } => return None,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests;
