//! One life, attending exchanges until teardown joins its helpers.

use crate::agent::arrival::prepare;
use crate::agent::command::{Decision, take_front};
use crate::agent::engine::Engine;
use crate::agent::gauge::judge::{REQUESTS_AT_REST, asks_in};
use crate::agent::nudge::{IdleQuestion, ask_at_rest};
use crate::agent::outcome::{Fault, Outcome};
use crate::agent::{Agent, Body, EngineState, Loss, nudge};
use crate::app::now_unix_ms;
use crate::board::Topic;
use crate::bus::{
    FollowUp, Lease, Next, OfferedItem, OfferedItems, WORKER_PANIC_PREFIX, panic_msg,
};
use crate::clock;
use crate::failure::ScheduleFailure;
use crate::provider::{Limit, ProviderError};
use crate::record::{
    AgentState, Cause, Forensic, LocalTranscript, Pins, QuiesceReason, ScheduleOrigin, Status,
    Transient, Unavailable,
};
use crate::schedule::{RESUME_LABEL, Trigger};
use ral_core::carrier::WaitError;
use ral_core::data::FOValue;
use ral_core::process::Scope;
use std::time::Instant;

// Effects run after `Next` releases the mailbox borrow.
enum Work {
    Fire,
    /// Ask an agent at rest for gists.
    Ask,
    Exchange(Lease),
    Command(Decision, Lease),
}

pub(super) fn take_input(
    offered: &mut OfferedItems<'_>,
    body: &mut Body,
    state: &EngineState,
) -> Result<bool, Unavailable> {
    let Some(OfferedItem::Input { posts, extra }) = offered.front() else {
        unreachable!("Next::Take offers an input");
    };
    let context = body.log.context();
    let tail = prepare(state, posts, extra.as_ref(), |text, voice| {
        assert!(context.is_ready(), "take-up requires a ready context");
        LocalTranscript::UserPrompt {
            turn: context.next_id(),
            text,
            voice,
        }
    });
    if tail.is_empty() {
        offered.take(FollowUp::Nothing, vec![], None)?;
        return Ok(false);
    }
    let taken = offered
        .take(FollowUp::Job, tail, Some(body.log.context_mut()))?
        .is_some();
    if taken {
        body.nudges.rest = IdleQuestion::Quiet;
    }
    Ok(taken)
}

impl Agent {
    pub(crate) fn run(&mut self) -> Cause {
        #[cfg(test)]
        {
            use ral_core::sync::LockExt;
            let injected = self
                .fleet
                .panic_on_run
                .lock_ignore_poison()
                .contains(&self.id());
            assert!(!injected, "injected panic in run");
        }
        let mut last = Status::Failed(Cause::NoReply);
        loop {
            let waits = (self.address()).inspect(|view| view.is_live().then(|| view.waits()));
            if let Ok(Some(waits)) = waits {
                self.emitter().transient(Transient::State(if waits {
                    AgentState::WaitingOnAgents
                } else {
                    AgentState::Ready
                }));
            }
            let background = !self.is_workless();
            let wake = if self.fuse() { None } else { self.asks_at() };
            self.mailbox.rest_with(wake, background);
            let work = match self.mailbox.wait(&last) {
                Next::Ended => break,
                Next::Take {
                    mut offered,
                    exchange,
                } => {
                    crate::crash::hit(crate::crash::Point::ItemsTaken);
                    match take_input(&mut offered, &mut self.body, &self.state) {
                        Ok(true) => Work::Exchange(exchange),
                        Ok(false) => continue,
                        Err(_) => break,
                    }
                }
                Next::Command {
                    mut offered,
                    within,
                } => {
                    crate::crash::hit(crate::crash::Point::ItemsTaken);
                    (self.body.log.emitter()).transient(Transient::State(AgentState::Evaluating));
                    let (body, state) = (&mut self.body, &self.state);
                    match take_front(&mut offered, body, state, &self.fleet, &within) {
                        Ok(Some(decision)) => Work::Command(decision, within),
                        Ok(None) | Err(Unavailable::Ended) => continue,
                        Err(Unavailable::Failed(_)) => break,
                    }
                }
                Next::Fired => Work::Fire,
                Next::Rested => Work::Ask,
                // The top of the loop looks.
                Next::Look | Next::Settled => continue,
            };
            match work {
                Work::Exchange(exchange) => {
                    last = status_of(self.exchange(&exchange));
                }
                Work::Command(Decision::Clear { fresh, generation }, within) => {
                    if let Err(error) = self.apply_clear(fresh, generation, &within) {
                        self.note_error(&format!("clear failed: {error}"));
                    }
                }
                Work::Command(Decision::Close, _) => return Cause::Ended,
                Work::Command(Decision::Folder(post, change), within) => {
                    let goes_on = (self.change_folders(post, &change, &within)).unwrap_or(false);
                    if !goes_on && !matches!(self.state, EngineState::Lost(_)) {
                        break;
                    }
                }
                Work::Fire => {
                    if self.fire_schedules().is_err() {
                        break;
                    }
                }
                Work::Ask => match self.ask_at_rest() {
                    Ok(Some(exchange)) => {
                        last = status_of(self.exchange(&exchange));
                    }
                    Ok(None) => {}
                    Err(_) => break,
                },
            }
            if let EngineState::Lost(loss) = &self.state {
                let reason = match loss {
                    Loss::Disconnected(cause) => Cause::disconnected(cause),
                    Loss::Uncertified => Cause::Ended,
                };
                self.end_after_work(reason.clone());
                return reason;
            }
        }
        if self.fleet.log.closed_at(self.id()).is_some() {
            Cause::Ended
        } else if self.address().home().is_cancelled() {
            Cause::Cancelled
        } else {
            self.end_after_work(Cause::Ended);
            Cause::Ended
        }
    }

    pub(super) fn end_after_work(&mut self, reason: Cause) {
        if self.fleet.log.closed_at(self.id()).is_some() || self.emitter().fault().is_some() {
            return;
        }
        if self.address().parent().is_some()
            && self.address().is_live()
            && self.abort_unready().is_ok()
            && self.mailbox.close(reason.clone(), None).is_ok()
        {
            return;
        }
        self.mailbox.cut(reason);
    }

    /// When to ask for gists if nobody comes: an agent that converses, holds a
    /// tool and has a cache worth keeping.
    fn asks_at(&self) -> Option<Instant> {
        let Body { nudges, client, .. } = &self.body;
        let IdleQuestion::Due(since) = nudges.rest else {
            return None;
        };
        if !nudges.steers || !self.lasting() {
            return None;
        }
        let read = self.body.cached_at()?;
        let wait = asks_in(read, since, now_unix_ms(), client.cache_life(true)?)?;
        Instant::now().checked_add(wait)
    }

    /// Open an exchange that asks for gists, if they are still worth asking for.
    /// One look to a rest, unless somebody has come before it.
    fn ask_at_rest(&mut self) -> Result<Option<Lease>, Unavailable> {
        let reading = self.body.reading(&self.reader(), self.window()?);
        // The machine may have slept past the cache's life.
        if self.body.cache_lost(true, now_unix_ms())
            || self.body.client.on_hold()
            || !reading.worth_asking()
        {
            self.body.nudges.rest = IdleQuestion::Quiet;
            return Ok(None);
        }
        let rate = self.body.gauges.rate();
        let context = self.body.log.context();
        let outline = context.outline(|bytes| rate.tokens(bytes), reading.target(), false);
        let rows = ask_at_rest(reading, &outline, context);
        let Some(exchange) = self.mailbox.open_own(rows, self.body.log.context_mut())? else {
            return Ok(None);
        };
        self.emitter().emit_or_end(Forensic::Nudge {
            cause: "context at rest".into(),
            spent: None,
        });
        self.body.nudges.rest = IdleQuestion::Asking(REQUESTS_AT_REST);
        Ok(Some(exchange))
    }

    /// Run `exchange` to its end, and say where that leaves the rest: a failure
    /// is not followed by another request unasked, nor is exarch's own question.
    fn exchange(&mut self, exchange: &Scope) -> Result<Outcome, Cause> {
        let ended = self.carry(exchange);
        if matches!(
            ended,
            Ok(Outcome::Complete | Outcome::Replied | Outcome::Answered(_))
        ) && !self.body.nudges.asking()
        {
            let text = "the model answers again, so nothing is resumed at the reset: if work is \
                        left, say so";
            let note = vec![Forensic::SystemNote { text: text.into() }.into()];
            // The emitter's fault tells of a failure.
            let _ = (self.body.schedules).unschedule(&self.mailbox, RESUME_LABEL, note);
        }
        self.body.nudges.rest = match ended {
            Ok(_) if !self.body.nudges.asking() => IdleQuestion::Due(now_unix_ms()),
            _ => IdleQuestion::Quiet,
        };
        ended
    }

    /// Attempt `exchange`, and again while a nudge carries it on.
    fn carry(&mut self, exchange: &Scope) -> Result<Outcome, Cause> {
        self.body.nudges.reset();
        let mut attempted = self.attempt(exchange);
        loop {
            let outcome = match attempted {
                Ok(Outcome::Complete | Outcome::Empty | Outcome::Unrun)
                    if let Some(value) = self.answered() =>
                {
                    Ok(Outcome::Answered(value))
                }
                Ok(outcome) => Ok(outcome),
                Err(Fault::Provider(error)) => match self.record_failure(&error, exchange) {
                    Ok(()) => Err(error),
                    Err(failure) => return Err(unrecorded(&failure)),
                },
                Err(Fault::Disconnected(cause)) => return Err(Cause::disconnected(&cause)),
                Err(Fault::Unavailable(failure)) => return Err(unrecorded(&failure)),
                Err(Fault::Refused(why)) => {
                    self.note_error(&why.to_string());
                    return Err(Cause::Context(why));
                }
                Err(Fault::Panicked(why)) => {
                    self.note_error(&why);
                    return Err(Cause::Panicked(why));
                }
            };
            // One that nobody asked for is not carried on.
            if matches!(self.state, EngineState::Lost(_)) || self.body.nudges.asking() {
                return outcome.map_err(|error| error.to_cause());
            }
            let returns = self.address().who().returns();
            let answered = matches!(outcome, Ok(Outcome::Answered(_)));
            let Ok((must_reply, schedules, waits, has_input, pinned)) =
                self.address().inspect(|view| {
                    (
                        view.owes() && !answered,
                        returns && !view.schedules().is_empty(),
                        view.waits(),
                        view.has_input(),
                        pinned_digest(view.pins()),
                    )
                })
            else {
                return outcome.map_err(|error| error.to_cause());
            };
            if exchange.is_cancelled() || has_input {
                return outcome.map_err(|error| error.to_cause());
            }
            let facts = nudge::Facts {
                must_reply,
                pinned,
                // A worker does not hold the job of an agent that must reply.
                quiet: !waits && !schedules && (must_reply || self.is_workless()),
            };
            let body = &mut self.body;
            let Some(rows) = body.nudges.react(outcome.as_ref(), &facts, &body.log) else {
                return outcome.map_err(|error| error.to_cause());
            };
            attempted = body
                .log
                .extend_turn(rows)
                .map_err(Fault::from)
                .and_then(|()| self.attempt(exchange));
        }
    }

    /// The newest post that answers the request in hand: its value, or else its text. A board
    /// that cannot be read answers nothing.
    fn answered(&self) -> Option<FOValue> {
        let request = self.address().inspect(|view| view.mail().answering());
        let (run, topic) = (self.address().run(), Topic::Answers(request.ok()??));
        let found = run.board().find(Some(self.id()), &topic, None);
        let post = found.ok()?.into_iter().next()?;
        Some(post.value.unwrap_or(FOValue::String { value: post.text }))
    }

    /// Whether the shell is known to have no worker still running.
    fn is_workless(&self) -> bool {
        match self.live_engine().map(Engine::workers_at_once) {
            Some(Ok(workers)) => !workers.iter().any(|w| w.state.live()),
            Some(Err(WaitError::GivenUp(_))) => false,
            Some(Err(WaitError::Disconnected(_))) | None => true,
        }
    }

    fn attempt(&mut self, exchange: &Scope) -> Result<Outcome, Fault> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.deliberate(exchange)))
            .unwrap_or_else(|payload| {
                self.emitter().transient(Transient::Boundary);
                self.abort_unready()?;
                Err(Fault::Panicked(format!(
                    "{WORKER_PANIC_PREFIX}{}",
                    panic_msg(&payload)
                )))
            })
    }

    fn record_failure(
        &mut self,
        error: &ProviderError,
        exchange: &Scope,
    ) -> Result<(), Unavailable> {
        self.emitter().emit_or_end(Forensic::ProviderError {
            error: error.clone(),
        });
        if let ProviderError::Refused(refusal) = error
            && !self.body.nudges.asking()
            && self.resumes_at_reset()
            && let Some(at) = refusal.deferred()
        {
            self.resume_at(at, refusal.limit, exchange)?;
        }
        Ok(())
    }

    fn resume_at(
        &mut self,
        resets_at: jiff::Timestamp,
        limit: Limit,
        exchange: &Scope,
    ) -> Result<(), Unavailable> {
        let now = jiff::Timestamp::now();
        let prompt = format!(
            "The provider refused requests at {} until {}; that time has passed. Carry on where you left off.",
            clock::local(now),
            clock::local(resets_at)
        );
        let note = Forensic::SystemNote {
            text: format!(
                "{}: resuming {}, in {}",
                limit.label(),
                clock::local(resets_at),
                clock::hms(clock::until(resets_at, now).as_secs())
            ),
        };
        let scheduled = self.body.schedules.schedule(
            (&self.mailbox, exchange),
            Trigger::At(resets_at),
            prompt,
            RESUME_LABEL.into(),
            ScheduleOrigin::ProviderReset,
            vec![note.into()],
        );
        match scheduled {
            Ok(_) => self.emitter().certify(),
            Err(ScheduleFailure::Recording { .. }) => Err(self
                .emitter()
                .fault()
                .map_or(Unavailable::Ended, Unavailable::Failed)),
            Err(refusal) => {
                self.note_error(&format!(
                    "{}: the resume could not be scheduled: {refusal}",
                    limit.label()
                ));
                Ok(())
            }
        }
    }

    /// Fire what is due.
    pub(crate) fn fire_schedules(&mut self) -> Result<(), Unavailable> {
        (self.body.schedules).fire(&self.mailbox, jiff::Timestamp::now())
    }

    pub(super) fn abort_unready(&mut self) -> Result<(), Unavailable> {
        if !self.body.log.context().is_ready() {
            self.body.log.quiesce(QuiesceReason::Aborted)?;
        }
        Ok(())
    }
}

fn pinned_digest(pins: &Pins) -> Option<String> {
    let lines: Vec<_> = (pins.values().map(|card| crate::card::summary_line(card))).collect();
    (!lines.is_empty()).then(|| lines.join("; "))
}

fn unrecorded(failure: &Unavailable) -> Cause {
    match failure {
        Unavailable::Ended => Cause::Ended,
        Unavailable::Failed(failure) => failure.cause().clone(),
    }
}

/// What a job that ends at rest after `ended` pays.
fn status_of(ended: Result<Outcome, Cause>) -> Status<FOValue> {
    Status::Failed(match ended {
        Ok(Outcome::Answered(value)) => return Status::Replied(value),
        // After a reply nothing is owed.
        Ok(Outcome::Replied | Outcome::Complete | Outcome::Empty | Outcome::Unrun) => {
            Cause::NoReply
        }
        Ok(Outcome::Stopped { reason }) => Cause::stopped(&reason),
        Ok(Outcome::Cancelled) => Cause::Cancelled,
        Err(cause) => cause,
    })
}

#[cfg(test)]
pub(crate) mod hooks {
    pub(crate) fn panic_on_run(agent: &super::Agent) {
        use ral_core::sync::LockExt;
        agent
            .fleet
            .panic_on_run
            .lock_ignore_poison()
            .push(agent.id());
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
