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
    /// What happens while the request is out.
    meanwhile: Box<dyn FnOnce() + Send>,
}

/// A whole turn answering `message`.
fn step(message: ChatMessage, stop_reason: Option<StopReason>) -> StepOut {
    StepOut {
        assistant_message: message,
        usage: Usage::default(),
        stop_reason,
        cut_short: None,
        served: Served::default(),
        thinker: None,
    }
}

/// A turn that ended of itself.
fn answered(message: ChatMessage) -> StepOut {
    step(message, Some(StopReason::Completed("end_turn".into())))
}

impl Reply {
    /// `text` streamed, then `outcome`.
    fn of(text: &str, outcome: Result<StepOut, ProviderError>) -> Self {
        Self {
            reasoning: String::new(),
            text: text.to_string(),
            outcome,
            meanwhile: Box::new(|| {}),
        }
    }

    pub fn text(text: &str) -> Self {
        let message = ChatMessage::assistant(text.to_string());
        Self::of(text, Ok(answered(message)))
    }

    /// A turn whose stream broke after `text` reached the caller, on a cause
    /// the driver would retry: production stalls only on those, and reports
    /// no usage for the cut turn.
    pub fn stalled(text: &str) -> Self {
        let message = ChatMessage::assistant(text.to_string());
        Self::of(
            text,
            Ok(StepOut {
                usage: Usage::unreported(true),
                cut_short: Some(CutShort::Stalled(ProviderError::Transient {
                    cause: crate::failure::ServiceFailure::new("the stream stalled"),
                    attempts: 1,
                })),
                ..step(message, None)
            }),
        )
    }

    pub fn tool_calls(calls: Vec<ToolCall>) -> Self {
        let stop = StopReason::ToolCall("tool_use".into());
        Self::of("", Ok(step(ChatMessage::assistant(calls), Some(stop))))
    }

    /// An answer cut at the output limit, with the calls it had made.
    pub fn cut(calls: Vec<ToolCall>) -> Self {
        let stop = StopReason::MaxTokens("max_tokens".into());
        Self::of(
            "",
            Ok(StepOut {
                cut_short: Some(CutShort::OutputCap {
                    stop_reason: "max_tokens".into(),
                }),
                ..step(ChatMessage::assistant(calls), Some(stop))
            }),
        )
    }

    /// A reply with no content parts, unlike `text("")` and its one empty part:
    /// the turn `admit_assistant` in `agent/deliberate.rs` must fill with a stub.
    pub fn empty() -> Self {
        let message = ChatMessage::assistant(genai::chat::MessageContent::default());
        Self::of("", Ok(answered(message)))
    }

    /// A turn that unwinds host-side as it is consumed, standing in for a
    /// transport or decode crash — the arm `Agent::attend`'s `catch_unwind`
    /// exists for, which no eval-side panic can reach.
    ///
    /// # Panics
    /// The request it answers.
    pub fn panicking() -> Self {
        Self::empty().meanwhile(|| panic!("scripted host panic"))
    }

    /// The reply comes after `act`.
    #[must_use]
    pub fn meanwhile(self, act: impl FnOnce() + Send + 'static) -> Self {
        Self {
            meanwhile: Box::new(act),
            ..self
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

    /// The turn ends for `reason`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn stopping(mut self, reason: StopReason) -> Self {
        if let Ok(step) = &mut self.outcome {
            step.stop_reason = Some(reason);
        }
        self
    }

    /// The turn's request measured at `tokens`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn input(mut self, tokens: u64) -> Self {
        if let Ok(step) = &mut self.outcome {
            step.usage.input = tokens;
        }
        self
    }

    /// The request is stopped once `text` has come.
    #[cfg(test)]
    pub(crate) fn stopped(text: &str) -> Self {
        Self::of(text, Err(ProviderError::Cancelled))
    }

    pub fn error(error: ProviderError) -> Self {
        Self::of("", Err(error))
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
    /// [`Delta::Say`], in that order — the order a thinking model sends; a
    /// failure after either is a [`Delta::Lost`]. Panics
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
        (reply.meanwhile)();
        if !reply.reasoning.is_empty() {
            on_delta(Delta::Think(&reply.reasoning));
        }
        if !reply.text.is_empty() {
            on_delta(Delta::Say(&reply.text));
        }
        let heard = !(reply.reasoning.is_empty() && reply.text.is_empty());
        if heard && reply.outcome.is_err() {
            on_delta(Delta::Lost(Usage::unreported(true)));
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
            lasting: false,
            cache_key: "test",
        };
        let refuse: Admission = Arc::new(|submission| {
            assert!(matches!(submission, Submission::Model));
            Err(RecordingFailure::Ended)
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
