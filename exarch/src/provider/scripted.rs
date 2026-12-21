//! Canned replies for the `Backend::Scripted` arm, so tests never dial out.

use super::{CutShort, Delta, ProviderError, Served, StepOut, Usage};
use genai::chat::{ChatMessage, StopReason, ToolCall};
use ral_core::sync::LockExt;
use std::collections::VecDeque;
use std::sync::Mutex;

/// One scripted completion reply.
pub struct Reply {
    /// Reasoning this turn streams ahead of its text, as a thinking model
    /// does — empty for a turn that does not deliberate.
    reasoning: String,
    text: String,
    outcome: Result<StepOut, ProviderError>,
    /// Set by [`Self::panicking`]: the turn unwinds as it is consumed, rather
    /// than answering.
    panics: bool,
}

impl Reply {
    pub fn text(text: &str) -> Self {
        Self {
            reasoning: String::new(),
            text: text.to_string(),
            panics: false,
            outcome: Ok(StepOut {
                assistant_message: ChatMessage::assistant(text.to_string()),
                usage: Usage::default(),
                stop_reason: Some(StopReason::Completed("end_turn".into())),
                cut_short: None,
                served: Served::default(),
            }),
        }
    }

    /// A turn whose stream broke after `text` reached the caller, on a cause
    /// the driver would retry: production stalls only on those, and reports
    /// no usage for the cut turn.
    pub fn stalled(text: &str) -> Self {
        Self {
            reasoning: String::new(),
            text: text.to_string(),
            panics: false,
            outcome: Ok(StepOut {
                assistant_message: ChatMessage::assistant(text.to_string()),
                usage: Usage::unreported(true),
                stop_reason: None,
                cut_short: Some(CutShort::Stalled(ProviderError::Transient {
                    cause: crate::failure::RetryableProviderCause::Service(
                        crate::failure::ServiceFailure {
                            service: "scripted".into(),
                            operation: crate::failure::ServiceOperation::Chat,
                            context: vec![],
                            cause: Box::new(crate::failure::ServiceCause::StreamTimeout(
                                crate::failure::StreamTimeoutKind::Read,
                            )),
                        },
                    ),
                    attempts: 1,
                })),
                served: Served::default(),
            }),
        }
    }

    pub fn tool_calls(calls: Vec<ToolCall>) -> Self {
        Self {
            reasoning: String::new(),
            text: String::new(),
            panics: false,
            outcome: Ok(StepOut {
                assistant_message: ChatMessage::assistant(calls),
                usage: Usage::default(),
                stop_reason: Some(StopReason::ToolCall("tool_use".into())),
                cut_short: None,
                served: Served::default(),
            }),
        }
    }

    /// An output-capped turn carrying tool calls, which the driver still runs.
    pub fn truncated_with_tool_calls(calls: Vec<ToolCall>) -> Self {
        Self {
            reasoning: String::new(),
            text: String::new(),
            panics: false,
            outcome: Ok(StepOut {
                assistant_message: ChatMessage::assistant(calls),
                usage: Usage::default(),
                stop_reason: Some(StopReason::MaxTokens("max_tokens".into())),
                cut_short: Some(CutShort::OutputCap {
                    stop_reason: "max_tokens".into(),
                }),
                served: Served::default(),
            }),
        }
    }

    /// A reply with no content parts, unlike `text("")` and its one empty part:
    /// the turn `admit_assistant` in `agent/deliberate.rs` must fill with a stub.
    pub fn empty() -> Self {
        Self {
            reasoning: String::new(),
            text: String::new(),
            panics: false,
            outcome: Ok(StepOut {
                assistant_message: ChatMessage::assistant(genai::chat::MessageContent::default()),
                usage: Usage::default(),
                stop_reason: Some(StopReason::Completed("end_turn".into())),
                cut_short: None,
                served: Served::default(),
            }),
        }
    }

    /// A turn that unwinds host-side as it is consumed, standing in for a
    /// transport or decode crash — the arm `Agent::attend`'s `catch_unwind`
    /// exists for, which no eval-side panic can reach.
    pub fn panicking() -> Self {
        Self {
            panics: true,
            ..Self::empty()
        }
    }

    /// The reasoning this turn streams before its text:
    /// `Reply::text("…").thinking("…")`.
    #[must_use]
    pub fn thinking(self, reasoning: &str) -> Self {
        Self {
            reasoning: reasoning.to_string(),
            ..self
        }
    }

    pub fn error(error: ProviderError) -> Self {
        Self {
            reasoning: String::new(),
            text: String::new(),
            panics: false,
            outcome: Err(error),
        }
    }
}

/// A queue of deterministic completion replies.
pub struct Script {
    completes: Mutex<VecDeque<Reply>>,
}

impl Script {
    pub fn new() -> Self {
        Self {
            completes: Mutex::new(VecDeque::new()),
        }
    }

    /// Append one completion reply.
    pub fn then(self, reply: Reply) -> Self {
        self.completes.lock_ignore_poison().push_back(reply);
        self
    }

    /// A scripted completion has no stream, so the
    /// reply's reasoning fires as one [`Delta::Think`] and its text as one
    /// [`Delta::Say`], in that order — the order a thinking model sends. Panics
    /// once the queue runs dry — a test drove more turns than it scripted —
    /// and on a [`Reply::panicking`] turn, by construction.
    pub(super) fn complete(
        &self,
        on_delta: &mut impl FnMut(Delta<'_>),
    ) -> Result<StepOut, ProviderError> {
        let reply = self
            .completes
            .lock_ignore_poison()
            .pop_front()
            .expect("scripted provider ran out of `complete` replies");
        assert!(!reply.panics, "scripted host panic");
        if !reply.reasoning.is_empty() {
            on_delta(Delta::Think(&reply.reasoning));
        }
        if !reply.text.is_empty() {
            on_delta(Delta::Say(&reply.text));
        }
        reply.outcome
    }
}

impl Default for Script {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::failure::RecordingFailure;
    use crate::provider::{Admission, Provider, Request, Submission, Toolset};
    use ral_core::process::SessionScope;
    use std::sync::Arc;

    #[test]
    fn an_uncertified_attempt_never_consumes_its_scripted_reply() {
        let provider = Provider::scripted("m", Script::new().then(Reply::text("retained")));
        let cancel = SessionScope::default().child();
        let request = Request {
            system: "",
            transcript: &[],
            tools: Toolset::default(),
            search: false,
        };
        let refuse: Admission = Arc::new(|submission| {
            assert!(matches!(submission, Submission::Model));
            Err(RecordingFailure::CellPoisoned(1u64.into()))
        });
        let refused = provider.complete(
            request,
            &mut |_| panic!("no deltas before certification"),
            &refuse,
            &cancel,
        );
        assert!(matches!(refused, Err(ProviderError::Unavailable(_))));
        let mut heard = String::new();
        let admit: Admission = Arc::new(|_| Ok(()));
        provider
            .complete(
                request,
                &mut |delta| {
                    if let Delta::Say(text) = delta {
                        heard.push_str(text);
                    }
                },
                &admit,
                &cancel,
            )
            .unwrap();
        assert_eq!(heard, "retained");
    }
}
