//! One prompt run to quiescence against the provider.
//!
//! [`Agent::deliberate`] drives one round-trip at a time until the model
//! stops calling tools.  The context is judged before every request but a retry, by
//! [`judge`](super::gauge::judge); the standing-condition warnings are notices
//! at a tool boundary.
//! The owner loop runs one exchange per accepted input.

use crate::agent::arrival::prepare;
use crate::agent::command::take_front;
use crate::agent::engine::Engine;
use crate::agent::fleet::Fleet;
use crate::agent::gauge::Warning;
use crate::agent::gauge::judge::{ContextAction, NudgeHistory, judge};
use crate::agent::nudge::{IdleQuestion, ask_for_gists};
use crate::agent::outcome::{Fault, Outcome};
use crate::agent::tools;
use crate::agent::{Agent, EngineLost, EngineState, Loss, Successor};
use crate::app::now_unix_ms;
use crate::exarchate::OfferedItem;
use crate::failure::RecordingFailure;
use crate::provider::{
    Admission, Delta, ProviderError, Reader, StepOut, StopReason, Submission, ToolCall,
};
use crate::record::{
    AgentState, Forensic, LocalTranscript, NonEmpty, QuiesceReason, Transient, Unavailable,
};
use genai::chat::{ChatMessage, ContentPart};
use ral_core::process::Scope;
use std::cell::Cell;
use std::collections::HashSet;
use std::ops::ControlFlow;
use std::sync::Arc;

/// Result of one provider round-trip.
enum Turn {
    Ends(Outcome),
    /// Results are owed to these before the next round-trip.
    Calls(Vec<ToolCall>),
    /// An overflow a fold relieved: the round-trip is taken again.
    Retry,
}

impl Fleet {
    /// Whether the provider's web search is offered: not where the engine's grants withhold the
    /// network.
    pub(super) fn may_search(&self, engine: Option<&Engine>) -> bool {
        self.launch.policy.search && engine.is_some_and(|engine| engine.grants().online())
    }
}

impl Agent {
    /// Drive a committed prompt to quiescence, reading the client at each request.
    ///
    /// # Errors
    /// A provider round-trip failed, the engine was lost, a session-log mutation
    /// was refused, or recording failed ([`Fault::Unavailable`]), which has ended the session.
    pub(super) fn deliberate(&mut self, exchange: &Scope) -> Result<Outcome, Fault> {
        let deliberated = self.deliberation(exchange);
        // Every return repairs; an unwind is `attempt`'s.
        self.abort_unready()?;
        deliberated
    }

    fn deliberation(&mut self, exchange: &Scope) -> Result<Outcome, Fault> {
        let woken = matches!(self.state, EngineState::Absent);
        if let Some(rows) = NonEmpty::collect(self.have_engine(exchange)?) {
            self.body.log.extend_turn(rows)?;
        }
        if woken {
            // Nothing that waited unread is acted on before the message that woke it is read.
            self.steer(exchange)?;
        }
        let mut retried = false;
        loop {
            // Every turn boundary is weighed, this one included: copied lines
            // never cover the turn in hand. A retry goes out as the fold left it.
            if exchange.is_cancelled() {
                return self.halted(String::new());
            }
            if self.body.nudges.question == IdleQuestion::Asking(0) {
                return Ok(Outcome::Complete);
            }
            if self.fuse() {
                return Ok(Outcome::Complete);
            }
            // The request carries this grant, so the context is weighed for its tools.
            let laid = self.take_grant().is_ok();
            // Nobody asked for more than the gists it was opened to ask for.
            if let IdleQuestion::Asking(left) = &mut self.body.nudges.question {
                *left -= 1;
            } else if !retried {
                self.mind_context()?;
            }
            self.brief(laid)?;
            match self.round_trip(exchange, retried)? {
                Turn::Ends(outcome) => return Ok(outcome),
                Turn::Retry => retried = true,
                Turn::Calls(calls) => {
                    retried = false;
                    if let ControlFlow::Break(outcome) = self.answer(exchange, calls)? {
                        return Ok(outcome);
                    }
                }
            }
        }
    }

    /// Whether this is a listener whose fuse is blown, as its mailbox is then told.
    pub(super) fn fuse(&self) -> bool {
        let blown = self.address().who().listens() && self.body.log.context().blown();
        if self.mailbox.hold(blown) {
            self.note(
                "it has given all its answers for a day and stops: what comes is kept, and a word \
                 to it lets it go on"
                    .into(),
            );
        }
        blown
    }

    /// Add the host's brief to the turn, or the grant that the person has given since, unless the
    /// request would carry it already.
    fn brief(&mut self, laid: bool) -> Result<(), Fault> {
        // Else the next command says why.
        if laid && let Some(row) = self.new_grant() {
            self.body.log.extend_turn(NonEmpty::one(row))?;
        }
        let brief = self.address().inspect(|view| view.brief().cloned())?;
        let told = self.body.log.context().briefed();
        // A helper that was never told needs no word that nothing is shared.
        if let Some(brief) = brief
            && told != Some(&*brief.brief)
            && (!brief.folders.is_empty() || told.is_some() || self.address().parent().is_none())
        {
            let text = brief.brief.clone();
            let row = LocalTranscript::Briefed { text };
            self.body.log.extend_turn(NonEmpty::one(row))?;
        }
        Ok(())
    }

    /// One request to the provider, its answer streamed to the frontends and logged when it ends.
    /// `retried` is whether this round-trip already follows an overflow's
    /// fold, which is never made twice running.
    fn round_trip(&mut self, exchange: &Scope, retried: bool) -> Result<Turn, Fault> {
        let provider = &self.body.client;
        let (tuning, via) = self.address().inspect(|view| {
            let selected = view.selected();
            (selected.tuning.clone(), selected.via.clone())
        })?;
        let recorder = self.emitter().clone();
        let context = self.body.log.to_answer().map_err(Fault::Refused)?;
        let turn = context.next_id();
        recorder
            .emit(Forensic::TurnStarted { turn, tuning, via })
            .map(drop)?;
        recorder.transient(Transient::State(AgentState::AwaitingModel));
        let admit: Admission = Arc::new({
            let recorder = recorder.clone();
            let exchange = exchange.clone();
            move |request| {
                if matches!(request, Submission::Model) {
                    recorder.certify().map_err(|why| why.failure())?;
                }
                let active = recorder
                    .with_admission(|| !exchange.is_cancelled())
                    .map_err(|why| why.failure())?;
                if active {
                    if matches!(request, Submission::Model) {
                        recorder.transient(Transient::State(AgentState::AwaitingModel));
                    }
                    Ok(())
                } else {
                    Err(RecordingFailure::Ended)
                }
            }
        });
        let mut failed = false;
        let (search, lasting, cache_key) = (self.may_search(), self.lasting(), self.cache_key());
        // The bytes and the moment of the attempt that was made.
        let sent = Cell::new((0, 0));
        let mut said = String::new();
        let gauges = &mut self.body.gauges;
        let taken = provider.complete(
            crate::provider::Request {
                system: context.system(),
                transcript: &|reader| {
                    let messages = context.rendered_for(reader);
                    sent.set((context.request_bytes(&messages), now_unix_ms()));
                    messages
                },
                tools: self.fleet.launch.policy.tools,
                search,
                lasting,
                cache_key: &cache_key,
            },
            &mut |delta: Delta<'_>| match delta {
                Delta::Answer(t) => {
                    said.push_str(t);
                    recorder.transient(Transient::Token(t.to_string()));
                }
                Delta::Think(r) => recorder.transient(Transient::Thinking(r.to_string())),
                Delta::Spent(usage, served) => {
                    recorder.emit_or_end(Forensic::UsageDelta {
                        usage,
                        generation: served.generation.clone(),
                        provider: served.provider.clone(),
                    });
                    let (bytes, at) = sent.get();
                    gauges.request_answered(provider.selected(), at);
                    if let Some(tokens) = usage.measured_input() {
                        gauges.record_measure(tokens, bytes);
                    }
                }
                Delta::Retry(cause) => {
                    said.clear();
                    recorder.transient(Transient::Boundary);
                    recorder.transient(Transient::State(AgentState::WaitingToRetry));
                    if !std::mem::replace(&mut failed, true) {
                        recorder.emit_or_end(Forensic::Retried {
                            error: cause.clone(),
                        });
                    }
                }
            },
            &admit,
            exchange,
        );
        let turn = self.conclude(exchange, taken, said, retried);
        // After the line, so that no window misses the text between the two.
        recorder.transient(Transient::Boundary);
        turn
    }

    /// Read off what the request came to; `said` is the prose of the attempt in hand.
    fn conclude(
        &mut self,
        exchange: &Scope,
        taken: Result<StepOut, ProviderError>,
        said: String,
        retried: bool,
    ) -> Result<Turn, Fault> {
        self.emitter().check_available()?;
        let cancelled = exchange.is_cancelled() || matches!(taken, Err(ProviderError::Cancelled));
        match taken {
            _ if cancelled => self.halted(said).map(Turn::Ends),
            Err(ProviderError::Unavailable(RecordingFailure::Ended)) => {
                Err(Unavailable::Ended.into())
            }
            Ok(step) => self.settle_turn(step),
            Err(error) => self.relieve(exchange, error, retried),
        }
    }

    /// A provider failure, unless it is one a fold relieves: a context too
    /// long, or a request too large.
    fn relieve(
        &mut self,
        exchange: &Scope,
        mut error: ProviderError,
        retried: bool,
    ) -> Result<Turn, Fault> {
        let heavy = match &mut error {
            ProviderError::Overflow {
                model,
                listed,
                limit,
                ..
            } => {
                *listed = self.address().inspect(|view| view.model().window())?;
                if let Some(limit) = *limit {
                    self.mailbox.narrow_window(model, limit)?;
                }
                false
            }
            ProviderError::TooLarge { .. } => true,
            _ => return Err(error.into()),
        };
        // Nothing is copied for nobody: the next exchange meets it again.
        let asking = self.body.nudges.asking();
        if retried || asking || exchange.is_cancelled() || !self.force_fold(heavy)? {
            return Err(error.into());
        }
        self.note(format!(
            "{}; folded the older turns and retrying",
            error.summary()
        ));
        Ok(Turn::Retry)
    }

    /// Commit a completed round-trip, and read off what it leaves.
    fn settle_turn(&mut self, step: StepOut) -> Result<Turn, Fault> {
        let StepOut {
            mut assistant_message,
            stop_reason,
            reply_author,
        } = step;
        // The committed message, not the streamed prose, is the outcome's source of
        // truth: a provider may return final text with no `Answer` deltas.
        let spoke = assistant_message
            .content
            .first_text()
            .is_some_and(|text| !text.trim().is_empty());
        let tool_calls = admit_assistant(&mut assistant_message);
        self.body.log.append_assistant(
            assistant_message,
            Some(stop_reason.raw().to_string()),
            reply_author,
        )?;
        // Before a wakeup or mail is taken up in this exchange.
        self.fuse();
        let ends = match stop_reason {
            // The caller's `Forensic::ProviderError` is the cut's one record.
            StopReason::MaxTokens(stop_reason) => Err(ProviderError::Truncated { stop_reason }),
            // Only an answer that came to its own end is known whole.
            StopReason::Completed(_) | StopReason::ToolCall(_) => {
                if !tool_calls.is_empty() {
                    return Ok(Turn::Calls(tool_calls));
                }
                Ok(if spoke {
                    Outcome::Complete
                } else {
                    Outcome::Empty
                })
            }
            reason => Ok(Outcome::Stopped { reason }),
        };
        // A broken answer runs nothing, and each of its calls is owed a result.
        for call in tool_calls {
            tools::reject(self, call.call_id, BROKEN_OFF.into())?;
        }
        Ok(Turn::Ends(ends?))
    }

    /// Answer the model's calls, then take in what arrived meanwhile and
    /// what has newly climbed.  `Break` ends the deliberation.
    fn answer(
        &mut self,
        exchange: &Scope,
        calls: Vec<ToolCall>,
    ) -> Result<ControlFlow<Outcome>, Fault> {
        // A reply is paid as it is said: the line of the status moves.
        let address = self.address().clone();
        let paid_at = || address.inspect(|view| view.status_at().map(|(line, _)| line));
        let before = paid_at()?;
        let ran = self.run_batch(exchange, calls)?;
        // A cancelled or lost batch admits nothing: a read run or a steer recorded
        // here would belong to the exchange being dropped.
        if exchange.is_cancelled() || self.live_engine().is_none() {
            return self.halted(String::new()).map(ControlFlow::Break);
        }
        // A reply leaves arrivals queued for the next exchange.
        if paid_at()? != before {
            self.body.log.quiesce(QuiesceReason::Replied)?;
            return Ok(ControlFlow::Break(Outcome::Replied));
        }
        // The results say why; a round without a call that ran spends a repair.
        if ran {
            self.body.nudges.reset();
        } else if !self.body.nudges.spend("no call could run", &self.body.log) {
            return Ok(ControlFlow::Break(Outcome::Unrun));
        }
        self.steer(exchange)?;
        if exchange.is_cancelled() {
            return self.halted(String::new()).map(ControlFlow::Break);
        }
        let climbed = self.climbed(exchange);
        // After the gauges, whose probes may meet the loss.
        let mut rows = self.have_engine(exchange)?;
        rows.extend(self.tell(climbed));
        if let Some(rows) = NonEmpty::collect(rows) {
            self.body.log.extend_turn(rows)?;
        }
        Ok(ControlFlow::Continue(()))
    }

    fn steer(&mut self, exchange: &Scope) -> Result<(), Fault> {
        let mut offered = self.mailbox.drain()?;
        while let Some(unit) = offered.front() {
            if let OfferedItem::Input { .. } = unit {
                let taken = offered.take_steering(self.body.log.context_mut(), |unit| {
                    let OfferedItem::Input { posts, extra } = unit else {
                        unreachable!("only inputs prepare steering");
                    };
                    prepare(&self.state, posts, extra.as_ref(), |text, voice| {
                        LocalTranscript::Steering { text, voice }
                    })
                })?;
                drop(taken.inspect(|_| {
                    #[cfg(test)]
                    if let Some(hook) = AFTER_STEERING.take() {
                        hook();
                    }
                }));
            } else {
                let rewrite = take_front(
                    &mut offered,
                    &mut self.body,
                    &self.state,
                    &self.fleet,
                    exchange,
                )?;
                assert!(rewrite.is_none(), "steering offers no rewrites");
            }
        }
        Ok(())
    }

    /// Replace an engine found disconnected at rest, or one that a dismissal ended: the rows that
    /// tell of it, none if it stands, or if a stop leaves that to the next exchange.
    ///
    /// # Errors
    /// Why there is none. If one was disconnected, the agent has ended.
    fn have_engine(&mut self, exchange: &Scope) -> Result<Vec<LocalTranscript>, Fault> {
        if matches!(self.state, EngineState::Absent) {
            return match self.make_shell(exchange) {
                // A chat lost nothing.
                Ok(()) if self.fleet.launch.policy.tools.is_empty() => Ok(Vec::new()),
                Ok(()) => {
                    let text = (self.address()).inspect(|view| {
                        woken(view.mail().called_off(), view.has_dismissed_helper())
                    })?;
                    Ok(vec![LocalTranscript::Notice { text }])
                }
                Err(_) if exchange.is_cancelled() => Ok(Vec::new()),
                Err(why) => Err(why),
            };
        }
        let Some(cause) = self.live_engine().and_then(Engine::disconnect_cause) else {
            return Ok(Vec::new());
        };
        match self.replace_engine(&cause, exchange) {
            Successor::Here => Ok(EngineLost::rows_at_rest(&cause).into()),
            Successor::Due => Ok(Vec::new()),
            Successor::None => Err(cause.into()),
        }
    }

    /// Note each user line; word each model one as a notice.
    fn tell(&self, warnings: Vec<Warning>) -> Vec<LocalTranscript> {
        warnings
            .into_iter()
            .filter_map(|warning| match warning {
                Warning::User(line) => {
                    self.note(line);
                    None
                }
                Warning::Model(reminder) => self.body.nudges.remind(&reminder, &self.body.log),
            })
            .collect()
    }

    /// Whether the agent converses, and so may quiesce between its requests.
    pub(super) fn lasting(&self) -> bool {
        !self.address().who().returns()
    }

    /// The cache key uses the exarchate name and agent ID, which survive resume.
    pub(super) fn cache_key(&self) -> String {
        format!("exarch-{}-{}", crate::name_of(self.dir()), self.id())
    }

    pub(super) fn window(&self) -> Result<Option<u64>, Unavailable> {
        self.address().inspect(|view| view.model().window())
    }

    /// Do what is to be done about the context before a request.
    fn mind_context(&mut self) -> Result<(), Fault> {
        let reader = self.reader();
        if let Some(from) = self.due_fold(&reader) {
            self.body.fold(from, None)?;
        }
        // An account on hold is sent nothing, so nothing is said or copied.
        if self.body.client.on_hold() {
            return Ok(());
        }
        let reading = self.body.reading(&reader, self.window()?);
        let (step, history) = judge(reading, self.body.nudges.history);
        self.body.nudges.history = history;
        match step {
            ContextAction::Rest => {}
            ContextAction::Copy => {
                if self.force_fold(false)? {
                    self.body.nudges.history = NudgeHistory::default();
                }
            }
            ContextAction::Nudge(nudge) => {
                let outline = nudge.first.then(|| {
                    let rate = self.body.gauges.rate();
                    let context = self.body.log.context();
                    context.outline(|bytes| rate.tokens(bytes), reading.target(), true)
                });
                let rows = ask_for_gists(nudge, reading, outline.as_ref(), &self.body.log);
                self.body.log.extend_turn(rows)?;
            }
        }
        Ok(())
    }

    /// The turn from which on to fold now, while a gist waits: from the first where
    /// the cache is lost, since all is then sent anew in any case.
    fn due_fold(&self, reader: &Reader) -> Option<u64> {
        let context = self.body.log.context();
        if self.body.cache_lost(self.lasting(), now_unix_ms()) {
            context.any_waiting().then_some(0)
        } else {
            context.halving(reader)
        }
    }

    /// Fold where that makes the request smaller; where it then still takes half
    /// the window, or was `heavy`, which tokens do not measure, copy lines too.
    /// Whether the request is smaller.
    fn force_fold(&mut self, heavy: bool) -> Result<bool, Unavailable> {
        let reader = self.reader();
        let reading = self.body.reading(&reader, self.window()?);
        let rate = self.body.gauges.rate();
        let body = &mut self.body;
        let before = reading.bytes;
        let folded = body.log.context().bytes_folded(&reader);
        if folded < before {
            body.fold(0, None)?;
            if !heavy && rate.request_tokens(folded) < reading.window / 2 {
                return Ok(true);
            }
        }
        let context = body.log.context();
        let keep = (rate.request_bytes(reading.target())).saturating_sub(context.system().len());
        if let Some(lines) = context.copied(keep, &reader) {
            body.fold(0, Some(lines))?;
        }
        Ok(body.sent(&reader) < before)
    }

    pub(super) fn may_search(&self) -> bool {
        self.fleet.may_search(self.live_engine())
    }

    /// Who would read a request sent now.
    pub(super) fn reader(&self) -> Reader {
        let tools = self.fleet.launch.policy.tools;
        self.body.client.reader(tools, self.may_search())
    }

    /// Answer each call before starting the next, on one engine generation.
    /// Whether any of them ran.
    fn run_batch(&mut self, exchange: &Scope, tool_calls: Vec<ToolCall>) -> Result<bool, Fault> {
        #[expect(
            clippy::redundant_closure_for_method_calls,
            reason = "View::generation is not higher-ranked over the view lifetime"
        )]
        let generation = self.address().inspect(|view| view.generation())?;
        let (mut first, mut ran) = (true, false);
        for call in tool_calls {
            let lost = match self.state.live(self.dir()) {
                Err(ended) => Some(ended),
                Ok(_) if exchange.is_cancelled() => break,
                Ok(_) => self
                    .address()
                    .inspect(|view| view.generation() != generation)?
                    .then(|| EngineLost::UNRUN_AFTER_REPLACEMENT.to_string()),
            };
            if let Some(why) = lost {
                self.body.log.quiesce(QuiesceReason::Engine(why))?;
                break;
            }
            ran |= tools::dispatch(self, exchange, call)?;
            if std::mem::take(&mut first) {
                crate::crash::hit(crate::crash::Point::BatchResult1);
            }
            #[cfg(test)]
            if let Some(hook) = AFTER_RESULT.take() {
                hook();
            }
        }
        Ok(ran)
    }

    /// The exchange halted: its engine was terminally lost, or it was cancelled.
    /// `quiesce` writes `said`, the prose of a stopped answer, and the cancellation.
    fn halted(&mut self, said: String) -> Result<Outcome, Fault> {
        if let EngineState::Lost(Loss::Disconnected(lost)) = &self.state {
            return Err(lost.clone().into());
        }
        let reason = self.address().inspect(|view| QuiesceReason::Cancelled {
            said,
            dismissed: view.shell_ends(),
        })?;
        self.body.log.quiesce(reason)?;
        Ok(Outcome::Cancelled)
    }
}

/// What an agent reads before the message that ended its dismissal is answered: whether that
/// `called_off` an answer it owed, and whether its `helpers` are dismissed.
fn woken(called_off: bool, helpers: bool) -> String {
    let said = [
        Some(
            "You were dismissed, and now woken: bindings, cwd and env are gone, and your jobs \
             were told to end.",
        ),
        called_off.then_some("What you were asked before the dismissal was called off."),
        helpers.then_some("Your helpers were dismissed too."),
        Some("Pins, schedules and files stand."),
    ];
    said.into_iter().flatten().collect::<Vec<_>>().join(" ")
}

/// Every tool call in an interrupted answer receives this result.
const BROKEN_OFF: &str = "not run: this answer broke off, so none of its commands ran";

/// Admit unique ids and object arguments to the transcript, retaining raw
/// arguments for execution.
fn admit_assistant(msg: &mut ChatMessage) -> Vec<ToolCall> {
    // A replacement must not take a later call's id.
    let mut reserved: HashSet<_> = msg
        .content
        .tool_calls()
        .into_iter()
        .map(|call| call.call_id.clone())
        .collect();
    let mut seen = HashSet::new();
    let mut calls = Vec::new();
    for part in &mut msg.content {
        let ContentPart::ToolCall(call) = part else {
            continue;
        };
        if call.call_id.is_empty() || !seen.insert(call.call_id.clone()) {
            // No `_`: genai takes `call#ral#0_1` for no stand-in of its own.
            let free = (0..=reserved.len())
                .map(|n| format!("{}{n}", call.call_id))
                .find(|id| reserved.insert(id.clone()));
            call.call_id = free.expect("more are tried than are taken");
        }
        calls.push(call.clone());
        if !call.fn_arguments.is_object() {
            call.fn_arguments = serde_json::json!({});
        }
    }
    calls
}

#[cfg(test)]
thread_local! {
    /// Runs once, after the next drained line is recorded.
    static AFTER_STEERING: Cell<Option<Box<dyn FnOnce()>>> = const { Cell::new(None) };
    static AFTER_RESULT: Cell<Option<Box<dyn FnOnce()>>> = const { Cell::new(None) };
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
