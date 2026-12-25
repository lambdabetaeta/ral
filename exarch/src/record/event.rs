//! How a record reads to a person. A record is a fact; an [`Event`] is computed
//! from it on reading, never stored, and only drawn: what a reader does it
//! decides from the record. No text for the model is made from one.

use super::fault::{self, Remedy};
use super::mail::{read_message, read_wakeup};
use super::{Author, Display, EnquiryAction, Forensic, Record, Status, Transcript, Voice};
use crate::card::{self, Landed, Mark, Role, Span, elapsed_phrase};
use crate::provider::{PATIENCE, StopReason, notable_stop};
use ral_core::fact::Done;
use std::time::Duration;

/// Whom an event comes from, or that it failed.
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
            Sign::Fault => (Some(Role::Bad), None),
            Sign::Out | Sign::Back | Sign::Note => (Some(Role::Muted), Some(Role::Muted)),
        };
        let mut head = vec![Span {
            role: verb_ink,
            text: verb.into(),
        }];
        if let Some(name) = brackets.filter(|name| !name.is_empty()) {
            head.extend([
                Span::plain(" "),
                Span::new(Role::Strong, format!("[{name}]")),
            ]);
        }
        if !words.is_empty() {
            let words = Span {
                role: words_ink,
                text: words.into(),
            };
            head.extend([Span::plain(" "), words]);
        }
        Self {
            sign,
            head,
            beneath: Vec::new(),
            remedy: None,
        }
    }

    /// `text` on the rows beneath, where there is any.
    fn under(mut self, role: Option<Role>, text: &str) -> Self {
        if !text.is_empty() {
            let spans = vec![Span {
                role,
                text: text.into(),
            }];
            self.beneath.push(Mark::Text { spans });
        }
        self
    }

    /// What is never recorded and failed: a mistyped command, trouble in a window.
    #[must_use]
    pub fn error(text: &str) -> Self {
        Self::new(Sign::Fault, "error", None, text)
    }

    /// What is never recorded and exarch says.
    #[must_use]
    pub fn note(text: &str) -> Self {
        Self::new(Sign::Note, "note", None, text)
    }

    #[must_use]
    pub fn of(record: &Record) -> Option<Self> {
        match record {
            Record::Transcript(transcript) => Self::transcript(transcript),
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
            Transcript::Gisted { gists } if gists.iter().all(|gist| gist.by == Author::Copied) => {
                let span = gists
                    .iter()
                    .fold(gists.first.span, |all, gist| all.hull(gist.span));
                let name = span.to_string();
                Self::new(
                    Sign::Note,
                    "gist",
                    Some(&name),
                    "opening lines copied by exarch",
                )
            }
            Transcript::Rewound { anchor } => {
                let name = format!("turn {anchor}");
                Self::new(Sign::Note, "rewind", Some(&name), "")
            }
            Transcript::Cleared => Self::new(Sign::Note, "clear", None, ""),
            Transcript::System { .. }
            | Transcript::Notice { .. }
            | Transcript::Briefed { .. }
            | Transcript::Resumed { .. }
            | Transcript::AssistantMessage { .. }
            | Transcript::ToolDispatched { .. }
            | Transcript::ToolResult(_)
            | Transcript::Looked(_)
            | Transcript::Gisted { .. }
            | Transcript::Folded => return None,
        })
    }

    /// A message or a wakeup, read back; one that cannot be is shown whole.
    fn arrived(text: &str, voice: Voice) -> Option<Self> {
        let (verb, read) = match voice {
            Voice::Peer => ("message", read_message(text)),
            Voice::Wakeup => ("wakeup", read_wakeup(text)),
            Voice::Human | Voice::Relay => return None,
        };
        let (name, words) = read.map_or((None, text), |(name, words)| (Some(name), words));
        Some(Self::new(Sign::Back, verb, name, "").under(None, words))
    }

    /// A look has no name, so its brackets hold what came of it.
    fn act(act: EnquiryAction, subject: Option<&str>, outcome: &Result<String, String>) -> Self {
        let verb = act.verb();
        let looked = |sign, came: &str| {
            Self::new(sign, verb, Some(came), "")
                .under(Some(Role::Path), subject.unwrap_or_default())
        };
        let bare = || Self::new(Sign::Out, verb, subject, "");
        match (act, outcome) {
            (EnquiryAction::Look, Err(why)) => looked(Sign::Fault, &format!("refused: {why}")),
            (_, Err(why)) => Self::new(Sign::Fault, verb, subject, &format!("refused: {why}")),
            (EnquiryAction::Look, Ok(shape)) => looked(Sign::Out, shape),
            (EnquiryAction::Spawn | EnquiryAction::Message, Ok(said)) => bare().under(None, said),
            (EnquiryAction::Reply, Ok(value)) => bare().under(Some(Role::Code), value),
            (
                EnquiryAction::New
                | EnquiryAction::Branch
                | EnquiryAction::Stop
                | EnquiryAction::Dismiss
                | EnquiryAction::Schedule
                | EnquiryAction::Unschedule
                | EnquiryAction::Pin
                | EnquiryAction::Unpin
                | EnquiryAction::Gist,
                Ok(said),
            ) => Self::new(Sign::Out, verb, subject, said),
        }
    }

    fn display(display: &Display) -> Option<Self> {
        Some(match display {
            Display::HarnessCall {
                verb,
                subject,
                outcome,
            } => Self::act(*verb, subject.as_deref(), outcome),
            Display::Skill { name } => Self::new(Sign::Out, "skill", Some(name), "loaded"),
            Display::Observation { value, .. } => {
                return Landed::decode(value).and_then(Self::observed);
            }
            Display::SubagentDone {
                name,
                outcome,
                elapsed_ms,
            } => {
                let took = elapsed_phrase(Duration::from_millis(*elapsed_ms));
                let (sign, words) = match outcome {
                    Status::Replied(()) => (Sign::Back, format!("replied after {took}")),
                    Status::Stopped => (Sign::Back, format!("stopped after {took}")),
                    Status::Failed(why) => (Sign::Fault, format!("failed after {took}: {why}")),
                };
                Self::new(sign, "agent", Some(name), &words)
            }
            Display::Done {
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
                let took = elapsed_phrase(Duration::from_millis(*elapsed_ms));
                let detail = detail.map_or_default(|detail| format!(": {detail}"));
                let words = format!("{how} after {took}{detail}");
                Self::new(sign, "errand", Some(&format!("#{id} {title}")), &words)
            }
            Display::Thinking { .. }
            | Display::Answer { .. }
            | Display::ToolCall { .. }
            | Display::Verdict { .. }
            | Display::Change { .. }
            | Display::Card { .. }
            | Display::Context { .. }
            | Display::Resources { .. } => return None,
        })
    }

    /// An effect is no event: the call that made it shows it.
    fn observed(landed: Landed) -> Option<Self> {
        match landed {
            Landed::Effect(_) => None,
            Landed::Surfaced(check) => {
                let mut words = check.decision().to_string();
                if !check.fields.is_empty() {
                    words = format!("{words}: {}", card::capability_fields(&check.fields));
                }
                let resource = check.resource.to_string();
                Some(Self::new(Sign::Fault, "check", Some(&resource), &words))
            }
            Landed::Announced(worker) => {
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
