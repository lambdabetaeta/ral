//! Canned replies for the `Backend::Scripted` arm, so tests never dial out.

use super::{Delta, ProviderError, Served, StepOut, Usage};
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
    /// What the attempt used.
    usage: Usage,
    outcome: Result<StepOut, ProviderError>,
    /// Run this while the request is pending.
    meanwhile: Box<dyn FnOnce() + Send>,
}

/// A whole turn answering `message`.
fn step(message: ChatMessage, stop_reason: StopReason) -> StepOut {
    StepOut {
        assistant_message: message,
        stop_reason,
        reply_author: None,
    }
}

/// A turn that ended of itself.
fn answered(message: ChatMessage) -> StepOut {
    step(message, StopReason::Completed("end_turn".into()))
}

impl Reply {
    /// `text` streamed, then `outcome`.
    fn of(text: &str, outcome: Result<StepOut, ProviderError>) -> Self {
        let usage = match outcome {
            Ok(_) => Usage::default(),
            Err(_) => Usage::unreported(true),
        };
        Self {
            reasoning: String::new(),
            text: text.to_string(),
            usage,
            outcome,
            meanwhile: Box::new(|| {}),
        }
    }

    pub fn text(text: &str) -> Self {
        let message = ChatMessage::assistant(text.to_string());
        Self::of(text, Ok(answered(message)))
    }

    pub fn tool_calls(calls: Vec<ToolCall>) -> Self {
        let stop = StopReason::ToolCall("tool_use".into());
        Self::of("", Ok(step(ChatMessage::assistant(calls), stop)))
    }

    /// An answer cut at the output limit, with the calls it had made.
    pub fn cut(calls: Vec<ToolCall>) -> Self {
        let stop = StopReason::MaxTokens("max_tokens".into());
        Self::of("", Ok(step(ChatMessage::assistant(calls), stop)))
    }

    /// A reply with no content parts, unlike `text("")` and its one empty part.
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
            step.stop_reason = reason;
        }
        self
    }

    /// The turn's request measured at `tokens`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn input(mut self, tokens: u64) -> Self {
        self.usage.input = tokens;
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
    /// [`Delta::Answer`], in that order — the order a thinking model sends; then
    /// a [`Delta::Spent`], unless it failed before either. Panics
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
            on_delta(Delta::Answer(&reply.text));
        }
        let heard = !(reply.reasoning.is_empty() && reply.text.is_empty());
        if reply.outcome.is_ok() || heard {
            on_delta(Delta::Spent(reply.usage, &Served::default()));
        }
        reply.outcome
    }
}

impl Default for Script {
    fn default() -> Self {
        Self::new()
    }
}
