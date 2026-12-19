//! One prompt run to quiescence against the provider.
//!
//! [`Agent::deliberate`] drives one round-trip at a time until the model
//! stops calling tools.  A forced eviction is weighed at every turn boundary,
//! against the thresholds in [`gauge`](super::gauge); the standing-condition
//! warnings ride the steering channel at a tool boundary.
//! The owner loop runs one exchange per accepted input.

use crate::agent::engine::Engine;
use crate::agent::gauge::Warning;
use crate::agent::outcome::{Fault, Outcome};
use crate::agent::tools;
use crate::agent::{Agent, EngineLost, EngineState, Loss, Prompt};
use crate::bus::{Drained, Emitter};
use crate::provider::{Delta, ProviderError, StepOut, StopReason, ToolCall};
use crate::record::ToolResult as SessionToolResult;
use crate::record::stream::Stream;
use crate::record::{AgentState, EditAuthority, Forensic, QuiesceReason, Transient, Voice};
use ral_core::data::FOValue;
use ral_core::process::Scope;
use std::ops::ControlFlow;

/// What one round-trip leaves the deliberation with.
enum Turn {
    Ends(Outcome),
    /// Results are owed to these before the next round-trip.
    Calls(Vec<ToolCall>),
    /// An overflow an eviction relieved: the round-trip is taken again.
    Retry,
}

impl Agent {
    /// Run one deliberation: commit `prompt`, then drive
    /// round-trips to quiescence, reading the client at each request.
    ///
    /// # Errors
    /// A provider round-trip failed, the engine was lost, a session-log mutation
    /// was refused, or recording failed ([`Fault::Unavailable`]), which has ended the session.
    pub fn deliberate(
        &mut self,
        exchange: &Scope,
        prompt: Prompt,
        emit: &Emitter,
    ) -> Result<Outcome, Fault> {
        self.couple(emit);
        let deliberated = self.deliberation(exchange, prompt, emit);
        // Every return repairs; an unwind is `attempt`'s.
        self.abort_unready()?;
        deliberated
    }

    fn deliberation(
        &mut self,
        exchange: &Scope,
        prompt: Prompt,
        emit: &Emitter,
    ) -> Result<Outcome, Fault> {
        // Entry is the one point every route into a deliberation crosses, so a
        // reply staged by a batch a cancel or an error cut short dies here.
        self.body.reply = None;
        let Prompt {
            text,
            voice,
            preface,
            continues,
        } = prompt;
        self.body.log.append_user(text, continues, voice, preface)?;
        if self.live_engine().is_none() {
            return self.halted();
        }
        if let Some(notice) = self.replace_disconnected_engine()? {
            self.body
                .log
                .append_steering(notice, Voice::Harness, None)?;
        }
        let mut retried = false;
        loop {
            // Every turn boundary is weighed, this one included: the turn a
            // cut would take is never the one in hand.
            if exchange.is_cancelled() {
                return self.halted();
            }
            if self.must_force_evict()? {
                self.force_eviction();
            }
            match self.round_trip(exchange, retried)? {
                Turn::Ends(outcome) => return Ok(outcome),
                Turn::Retry => retried = true,
                Turn::Calls(calls) => {
                    retried = false;
                    if let ControlFlow::Break(outcome) = self.answer(exchange, calls, emit)? {
                        return Ok(outcome);
                    }
                }
            }
        }
    }

    /// One request to the provider, streamed onto the record as it arrives.
    /// `retried` is whether this round-trip already follows an overflow's
    /// eviction, which is never taken twice running.
    fn round_trip(&mut self, exchange: &Scope, retried: bool) -> Result<Turn, Fault> {
        let provider = self.body.client.clone();
        let (tuning, via) = self.mailbox.transact(|txn| {
            let selected = txn.model().selected();
            (selected.tuning.clone(), selected.via.clone())
        })?;
        let recorder = self.recorder();
        let turn = self.body.log.context().next_id();
        recorder
            .emit(Forensic::TurnStarted { turn, tuning, via })
            .map(drop)?;
        let messages = self.body.log.render_messages().map_err(Fault::Refused)?;
        let system = self.body.log.context().system().clone();
        recorder.transient(Transient::State(AgentState::AwaitingModel));
        let mut stream = Stream::default();
        recorder.sync()?;
        let taken = provider.complete(
            crate::provider::Request {
                system: &system,
                transcript: &messages,
                tools: self.fleet.launch.tools,
                search: self.handle.0.search,
            },
            &mut |delta: Delta<'_>| {
                match delta {
                    Delta::Say(t) => recorder.transient(Transient::Token(t.to_string())),
                    Delta::Think(r) => recorder.transient(Transient::Thinking(r.to_string())),
                    Delta::Retry { .. } => {}
                }
                stream.push(&recorder, delta);
                if let Delta::Retry { cause, lost } = delta {
                    recorder.transient(Transient::Boundary);
                    if let Some(usage) = lost {
                        recorder.emit_or_end(Forensic::UsageDelta {
                            usage,
                            generation: None,
                            provider: None,
                        });
                    }
                    recorder.emit_or_end(Forensic::Retried {
                        error: cause.clone(),
                    });
                }
            },
            &mut || recorder.sync().map_err(|failure| failure.failure()),
            exchange,
        );
        recorder.check_available()?;
        let cancelled =
            exchange.is_cancelled() || matches!(taken, Err(ProviderError::Cancelled(_)));
        stream.close(&recorder);
        match taken {
            _ if cancelled => self.halted().map(Turn::Ends),
            Ok(step) => self.settle_turn(step),
            Err(error) => self.relieve(exchange, error, retried),
        }
    }

    /// A provider failure, unless it is an overflow an eviction relieves.
    fn relieve(
        &mut self,
        exchange: &Scope,
        mut error: ProviderError,
        retried: bool,
    ) -> Result<Turn, Fault> {
        let ProviderError::Overflow {
            model,
            listed,
            limit,
            ..
        } = &mut error
        else {
            return Err(error.into());
        };
        self.mailbox.try_transact(|txn| {
            *listed = txn.model().window();
            limit.map_or(Ok(false), |limit| txn.narrow(model, limit))
        })?;
        if retried || exchange.is_cancelled() || !self.force_eviction() {
            return Err(error.into());
        }
        self.note(format!(
            "[{}; evicted the older turns and retrying]",
            error.summary()
        ));
        Ok(Turn::Retry)
    }

    /// Commit a completed round-trip, and read off what it leaves.
    fn settle_turn(&mut self, step: StepOut) -> Result<Turn, Fault> {
        let StepOut {
            mut assistant_message,
            tool_calls,
            usage,
            stop_reason,
            cut_short,
            served,
        } = step;
        // The committed message, not the streaming accumulator, is the
        // outcome's source of truth: a provider may return final text with no
        // `Say` deltas.  Read before `admit_assistant` can stub empty content.
        let spoke = assistant_message
            .content
            .first_text()
            .is_some_and(|text| !text.is_empty());
        self.measure(usage, served)?;
        // Routine boundaries and `MaxTokens` (handled below) stay silent.
        if let Some(reason) = &stop_reason
            && !matches!(
                reason,
                StopReason::Completed(_) | StopReason::ToolCall(_) | StopReason::MaxTokens(_)
            )
        {
            self.recorder()
                .transient(Transient::StopReason(reason.raw().to_string()));
        }
        admit_assistant(&mut assistant_message);
        let tool_ids = tool_calls.iter().map(|tc| tc.call_id.clone()).collect();
        self.body.log.append_assistant(
            assistant_message,
            tool_ids,
            stop_reason.as_ref().map(|r| r.raw().to_string()),
        )?;
        match (cut_short, tool_calls.is_empty()) {
            // The cut rides on whole, cause and all: the caller's own
            // `Forensic::ProviderError` is its one record, and the renderers
            // read the remedy off the cause itself.
            (Some(cause), true) => Err(ProviderError::Truncated {
                cause: Box::new(cause),
            }
            .into()),
            // The session now awaits tool results, so returning would strand
            // it there: the next round-trip resumes with them instead.
            (cut, false) => {
                if cut.is_some() {
                    self.note("[Truncated mid-tool-call; continuing]".into());
                }
                Ok(Turn::Calls(tool_calls))
            }
            (None, true) => Ok(Turn::Ends(match stop_reason {
                None | Some(StopReason::Completed(_) | StopReason::ToolCall(_)) => {
                    if spoke {
                        Outcome::Complete
                    } else {
                        Outcome::Empty
                    }
                }
                Some(reason) => Outcome::Stopped {
                    reason: crate::provider::provider_stop(&reason),
                },
            })),
        }
    }

    /// Answer the model's calls, then take in what arrived meanwhile and
    /// what has newly climbed.  `Break` ends the deliberation.
    fn answer(
        &mut self,
        exchange: &Scope,
        calls: Vec<ToolCall>,
        emit: &Emitter,
    ) -> Result<ControlFlow<Outcome>, Fault> {
        let results = self.run_batch(exchange, calls, emit);
        self.body.log.append_tool_results(results)?;
        self.body.readings.nudges.reset();
        let reply = self.body.reply.take();
        // A cancelled or lost batch admits nothing: a read run or a steer recorded
        // here would belong to the exchange being dropped.
        if exchange.is_cancelled() || self.live_engine().is_none() {
            return self.halted().map(ControlFlow::Break);
        }
        // A reply leaves arrivals queued for the next exchange.
        if let Some(payload) = reply {
            return self.replied(payload).map(ControlFlow::Break);
        }
        // Arrivals are taken in the order typed: a read runs against the
        // context as it stands at its place in the queue, a delivery lands as
        // a steering line of its own.  The warnings trail them.
        self.fire_schedules()?;
        for drained in self.mailbox.drain() {
            match drained {
                Drained::Gone(id) => self.gone(id),
                Drained::Read(read) => self.read(&read, emit),
                Drained::Model(pick) => self.switch_model(pick),
                Drained::Input(input) => {
                    if let Some(prompt) = self.admit(input) {
                        self.body
                            .log
                            .append_steering(prompt.text, prompt.voice, prompt.preface)?;
                        #[cfg(test)]
                        if let Some(hook) = AFTER_STEERING.take() {
                            hook();
                        }
                    }
                }
            }
        }
        if exchange.is_cancelled() {
            return self.halted().map(ControlFlow::Break);
        }
        let climbed = self.climbed()?;
        // After the gauges, whose probes may meet the loss.
        let steering: Vec<_> = self
            .replace_disconnected_engine()?
            .into_iter()
            .chain(self.tell(climbed))
            .collect();
        if !steering.is_empty() {
            self.body
                .log
                .append_steering(steering.join("\n"), Voice::Harness, None)?;
        }
        Ok(ControlFlow::Continue(()))
    }

    /// Replace an engine found disconnected at rest: the model's notice of it.
    ///
    /// # Errors
    /// The disconnect cause, where the agent has ended instead.
    fn replace_disconnected_engine(&mut self) -> Result<Option<String>, Fault> {
        let Some(cause) = self.live_engine().and_then(Engine::disconnect_cause) else {
            return Ok(None);
        };
        self.replace_engine(cause.clone())?;
        Ok(Some(EngineLost::replaced_at_rest(&cause)))
    }

    /// Note each user line; word each model one as a reminder, returned as
    /// steering.
    fn tell(&self, warnings: Vec<Warning>) -> Vec<String> {
        warnings
            .into_iter()
            .filter_map(|warning| match warning {
                Warning::User(line) => {
                    self.note(line);
                    None
                }
                Warning::Model(reminder) => {
                    self.body.readings.nudges.remind(&reminder, &self.body.log)
                }
            })
            .collect()
    }

    /// Force-evict the older half of the context, the harness writing no note of its
    /// own: the model's own `` exarch-context `evict `` is where a note comes
    /// from. Whether anything was evicted.
    pub(crate) fn force_eviction(&mut self) -> bool {
        if !self.body.log.context().can_evict() {
            return false;
        }
        // No turn old enough to shed is a no-op, not an event.
        let Some(span) = self.planned_forced_eviction() else {
            return false;
        };
        self.recorder()
            .transient(Transient::State(AgentState::Evicting));
        if let Err(e) = self.evict_unbidden(span, EditAuthority::Harness) {
            self.note_error(&format!("evict failed: {e}"));
            return false;
        }
        true
    }

    /// Run a batch of tool calls in order; once the exchange is cancelled or
    /// the engine is replaced or lost, the rest answer why, unrun. Every call
    /// answers synchronously — a `spawn` returns a start receipt, not a join
    /// handle.
    fn run_batch(
        &mut self,
        exchange: &Scope,
        tool_calls: Vec<ToolCall>,
        emit: &Emitter,
    ) -> Vec<SessionToolResult> {
        let generation = self.live_generation();
        let mut results = Vec::with_capacity(tool_calls.len());
        let mut it = tool_calls.into_iter();
        for call in it.by_ref() {
            let unrun = match self.live_generation() {
                None => Some(self.unrun()),
                Some(now) if Some(now) != generation => {
                    Some(EngineLost::UNRUN_AFTER_REPLACEMENT.to_string())
                }
                Some(_) if exchange.is_cancelled() => Some(self.unrun()),
                Some(_) => None,
            };
            if let Some(content) = unrun {
                results.extend(
                    std::iter::once(call)
                        .chain(it)
                        .map(|call| SessionToolResult {
                            id: call.call_id,
                            content: content.clone(),
                        }),
                );
                break;
            }
            results.push(self.invoke(exchange, call, emit));
        }
        results
    }

    fn invoke(&mut self, exchange: &Scope, call: ToolCall, emit: &Emitter) -> SessionToolResult {
        // The names this agent recognises are exactly the ones its request
        // advertised.  Every harness verb (`agent`, `reply`, `schedule`, …)
        // is a builtin *inside* `ral`, not a tool of its own.
        let ToolCall {
            call_id,
            fn_name,
            fn_arguments,
            ..
        } = call;
        let offered = self.fleet.launch.tools.contains(&fn_name);
        let answered = offered
            .then(|| {
                tools::dispatch(
                    &fn_name,
                    call_id.clone(),
                    &fn_arguments,
                    self,
                    exchange,
                    emit,
                )
            })
            .flatten();
        answered.unwrap_or_else(|| {
            let msg = format!("unknown tool `{fn_name}`");
            self.note_error(&msg);
            SessionToolResult {
                id: call_id,
                content: msg,
            }
        })
    }

    /// A reply ends this exchange, leaving helpers and queued input intact.
    fn replied(&mut self, payload: FOValue) -> Result<Outcome, Fault> {
        self.body.log.quiesce(QuiesceReason::Replied)?;
        self.report(crate::record::ChildStatus::Replied(payload));
        Ok(Outcome::Replied)
    }

    /// The exchange halted: its engine was terminally lost, or it was cancelled.
    /// A cancellation's `Forensic::Cancelled` comes from `quiesce` itself; the
    /// view fold draws it.
    fn halted(&mut self) -> Result<Outcome, Fault> {
        if let EngineState::Lost(Loss::Disconnected(lost)) = &self.state {
            return Err(lost.clone().into());
        }
        self.body.log.quiesce(QuiesceReason::Cancelled)?;
        Ok(Outcome::Cancelled)
    }

    /// What a call its halted exchange never ran answers: terminal engine loss,
    /// or an interruption.
    fn unrun(&self) -> String {
        match &self.state {
            EngineState::Lost(Loss::Disconnected(lost)) => {
                EngineLost::running(lost, self.run_dir()).to_string()
            }
            EngineState::Lost(Loss::Uncertified)
            | EngineState::Replacing
            | EngineState::Retired
            | EngineState::Live { .. } => INTERRUPTED.to_string(),
        }
    }
}

const INTERRUPTED: &str = "[EXARCH // Request interrupted by user, before tool execution.]";

/// Stands in for an assistant message that would serialise to no substantive
/// content.  Anthropic rejects an empty assistant turn once a later message
/// makes it non-final, and the empty nudge appends a user prompt right after.
const EMPTY_ASSISTANT_STUB: &str = "(no content)";

/// Normalise an assistant message to the commit-boundary invariant: every
/// committed message serialises to a request every supported provider accepts.
/// A tool call whose `fn_arguments` is not a JSON object is repaired to `{}`,
/// since genai's Anthropic adapter repairs only a `null` and a bare string or
/// array re-serialises verbatim, 400ing every later request that carries it.
fn admit_assistant(msg: &mut genai::chat::ChatMessage) {
    use genai::chat::ContentPart;
    for part in &mut msg.content {
        if let ContentPart::ToolCall(tc) = part
            && !tc.fn_arguments.is_object()
        {
            tc.fn_arguments = serde_json::json!({});
        }
    }
    let substantive = msg.content.iter().any(|p| match p {
        ContentPart::Text(t) => !t.trim().is_empty(),
        ContentPart::ToolCall(_) | ContentPart::Binary(_) | ContentPart::ToolResponse(_) => true,
        // Reasoning and thought signatures ride alongside real content,
        // never as it: alone they are not a renderable turn.
        ContentPart::ThoughtSignature(_)
        | ContentPart::ReasoningContent(_)
        | ContentPart::Custom(_) => false,
    });
    if !substantive {
        msg.content = genai::chat::MessageContent::from_text(EMPTY_ASSISTANT_STUB);
    }
}

#[cfg(test)]
thread_local! {
    /// Runs once, after the next drained line is recorded.
    static AFTER_STEERING: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
