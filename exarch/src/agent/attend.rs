//! One life, attending exchanges until teardown joins its helpers.

use crate::agent::arrival::prepare;
use crate::agent::command::{Decision, take_front};
use crate::agent::gauge::judge::{REQUESTS_AT_REST, asks_in};
use crate::agent::nudge::{Rest, ask_at_rest};
use crate::agent::outcome::{Fault, Outcome};
use crate::agent::{Agent, Body, EngineState, Loss, nudge};
use crate::app::now_unix_ms;
use crate::bus::{AgentOutcome, Hand, Lease, Next, Then, Unit, WORKER_PANIC_PREFIX, panic_msg};
use crate::clock;
use crate::failure::ScheduleFailure;
use crate::provider::{Limit, ProviderError};
use crate::record::{
    AgentState, Cause, Forensic, LocalTranscript, Pins, QuiesceReason, ScheduleOrigin, Status,
    Transient, Unavailable,
};
use crate::schedule::{RESUME_LABEL, Trigger};
use ral_core::carrier::Unanswered;
use ral_core::process::{CancelCause, Scope};
use std::mem;
use std::time::Instant;

// Effects run after `Next` releases the mailbox borrow.
enum Work {
    Fire,
    /// Ask an agent at rest for gists.
    Ask,
    Settle {
        stopped: bool,
        owes: bool,
    },
    Exchange(Lease),
    Command(Decision),
}

pub(super) fn take_input(
    hand: &mut Hand<'_>,
    body: &mut Body,
    state: &EngineState,
) -> Result<bool, Unavailable> {
    let Some(Unit::Input { posts, extra }) = hand.front() else {
        unreachable!("Next::Take lends an input");
    };
    let context = body.log.context();
    // No stop reaches it before its job is open.
    let tail = prepare(state, posts, extra.as_ref(), None, |text, voice| {
        assert!(context.is_ready(), "take-up requires a ready context");
        LocalTranscript::UserPrompt {
            turn: context.next_id(),
            text,
            voice,
        }
    });
    if tail.is_empty() {
        hand.take(Then::Nothing, vec![], None)?;
        return Ok(false);
    }
    let taken = hand
        .take(Then::Job, tail, Some(body.log.context_mut()))?
        .is_some();
    if taken {
        body.nudges.rest = Rest::Quiet;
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
        let mut last = None;
        let mut asked_to_look = false;
        loop {
            let waits = (self.address()).inspect(|view| view.is_live().then(|| view.waits()));
            if let Ok(Some(waits)) = waits {
                self.seam().transient(Transient::State(if waits {
                    AgentState::WaitingOnAgents
                } else {
                    AgentState::Ready
                }));
            }
            // At rest the wait ends at once, so that nothing is held up; a look that was asked
            // for waits the carrier's patience.
            let within = (!mem::take(&mut asked_to_look)).then(|| self.address().home().clone());
            let background = !self.is_workless(within.as_ref());
            self.mailbox.rest_with(self.asks_at(), background);
            let work = match self.mailbox.next() {
                Next::Ended => break,
                Next::Take { mut hand, exchange } => {
                    crate::crash::hit(crate::crash::Point::TakeLent);
                    match take_input(&mut hand, &mut self.body, &self.state) {
                        Ok(true) => Work::Exchange(exchange),
                        Ok(false) => continue,
                        Err(_) => break,
                    }
                }
                Next::Hand(mut hand) => {
                    crate::crash::hit(crate::crash::Point::TakeLent);
                    match take_front(&mut hand, &mut self.body, &self.state, &self.fleet, None) {
                        Ok(Some(decision)) => Work::Command(decision),
                        Ok(None) | Err(Unavailable::Ended) => continue,
                        Err(Unavailable::Failed(_)) => break,
                    }
                }
                Next::Rung => Work::Fire,
                Next::Rested => Work::Ask,
                // The top of the loop looks.
                Next::Look => {
                    asked_to_look = true;
                    continue;
                }
                Next::Settled { stopped, owes } => Work::Settle { stopped, owes },
            };
            match work {
                Work::Exchange(exchange) => {
                    last = Some(self.exchange(&exchange));
                }
                Work::Command(Decision::Clear { fresh, generation }) => {
                    if let Err(error) = self.apply_clear(fresh, generation) {
                        self.note_error(&format!("clear failed: {error}"));
                    }
                }
                Work::Command(Decision::Close) => return Cause::Ended,
                Work::Command(Decision::Folder(post, change)) => {
                    let goes_on = self.change_folders(post, &change).unwrap_or(false);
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
                        last = Some(self.exchange(&exchange));
                    }
                    Ok(None) => {}
                    Err(_) => break,
                },
                Work::Settle { stopped, owes } => self.settled(stopped, owes, last.take()),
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
        if self.fleet.log.closed_at(self.id()).is_some() || self.seam().fault().is_some() {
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
        let Rest::Due(since) = nudges.rest else {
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
        let reading = self.body.reading(self.window()?);
        // The machine may have slept past the cache's life.
        if self.body.cache_lost(true, now_unix_ms())
            || self.body.client.on_hold()
            || !reading.worth_asking()
        {
            self.body.nudges.rest = Rest::Quiet;
            return Ok(None);
        }
        let rate = self.body.gauges.rate();
        let context = self.body.log.context();
        let outline = context.outline(|bytes| rate.tokens(bytes), reading.aim(), false);
        let rows = ask_at_rest(reading, &outline, context);
        let Some(exchange) = self.mailbox.open_own(rows, self.body.log.context_mut())? else {
            return Ok(None);
        };
        self.seam().emit_or_end(Forensic::Nudge {
            cause: "context at rest".into(),
            spent: None,
        });
        self.body.nudges.rest = Rest::Asking(REQUESTS_AT_REST);
        Ok(Some(exchange))
    }

    /// Run `exchange` to its end, and say where that leaves the rest: a failure
    /// is not followed by another request unasked, nor is exarch's own question.
    fn exchange(&mut self, exchange: &Scope) -> AgentOutcome {
        let ended = self.carry(exchange);
        self.body.nudges.rest = match ended {
            Ok(_) if !self.body.nudges.asking() => Rest::Due(now_unix_ms()),
            _ => Rest::Quiet,
        };
        agent_outcome(ended)
    }

    /// Attempt `exchange`, and again while a nudge carries it on.
    fn carry(&mut self, exchange: &Scope) -> Result<Outcome, Cause> {
        self.body.nudges.reset();
        let mut attempted = self.attempt(exchange);
        loop {
            let outcome = match attempted {
                Ok(outcome) => Ok(outcome),
                Err(Fault::Provider(error)) => match self.record_failure(&error) {
                    Ok(()) => Err(error),
                    Err(failure) => return Err(unrecorded(&failure)),
                },
                Err(Fault::Disconnected(cause)) => return Err(Cause::disconnected(&cause)),
                Err(Fault::Unavailable(failure)) => return Err(unrecorded(&failure)),
                Err(Fault::Refused(why)) => {
                    self.note_error(&why.describe());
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
            let Ok((must_reply, schedules, waits, has_input, pinned)) =
                self.address().inspect(|view| {
                    (
                        view.owes(),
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
                quiet: !waits && !schedules && (must_reply || self.is_workless(Some(exchange))),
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

    /// Whether the shell is known to have no worker still running. `within` an exchange, one that
    /// is silent, or owes a report, is not waited for, and may have one; without, one that does
    /// not answer within the carrier's patience has none.
    fn is_workless(&self, within: Option<&Scope>) -> bool {
        let at_once = within.map(|within| {
            let at_once = within.child();
            at_once.cancel(CancelCause::Cancelled);
            at_once
        });
        let workers =
            (self.live_engine()).map(|engine| engine.read(at_once.as_deref(), |t| t.workers()));
        match workers {
            Some(Ok(workers)) => !workers.iter().any(|w| w.state.live()),
            Some(Err(Unanswered::GivenUp(_))) => within.is_none(),
            Some(Err(Unanswered::Disconnected(_))) | None => true,
        }
    }

    fn attempt(&mut self, exchange: &Scope) -> Result<Outcome, Fault> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.deliberate(exchange)))
            .unwrap_or_else(|payload| {
                self.abort_unready()?;
                Err(Fault::Panicked(format!(
                    "{WORKER_PANIC_PREFIX}{}",
                    panic_msg(&payload)
                )))
            })
    }

    pub(super) fn report(&mut self, status: Status<ral_core::data::FOValue>) {
        let helper = self.address().parent().is_some();
        if self.mailbox.deliver_report(status).is_ok() && helper {
            self.body.schedules.clear();
        }
    }

    fn settled(&mut self, stopped: bool, owes: bool, last: Option<AgentOutcome>) {
        if owes {
            self.report(if stopped {
                Status::Stopped
            } else {
                Status::Failed(last.map_or(Cause::NoReply, AgentOutcome::reason))
            });
        }
    }

    fn record_failure(&mut self, error: &ProviderError) -> Result<(), Unavailable> {
        self.seam().emit_or_end(Forensic::ProviderError {
            error: error.clone(),
        });
        if let ProviderError::Refused(refusal) = error
            && !self.body.nudges.asking()
            && self.resumes_at_reset()
            && let Some(at) = refusal.deferred()
        {
            self.resume_at(at, refusal.limit)?;
        }
        Ok(())
    }

    fn resume_at(&mut self, resets_at: jiff::Timestamp, limit: Limit) -> Result<(), Unavailable> {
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
            &self.mailbox,
            Trigger::At(resets_at),
            prompt,
            RESUME_LABEL.into(),
            ScheduleOrigin::ProviderReset,
            vec![note.into()],
        );
        match scheduled {
            Ok(()) => self.seam().certify(),
            Err(ScheduleFailure::Recording { .. }) => Err(self
                .seam()
                .fault()
                .map_or(Unavailable::Ended, Unavailable::Failed)),
            Err(refusal) => {
                self.note_error(&format!(
                    "{}: the resume could not be scheduled: {}",
                    limit.label(),
                    refusal.describe()
                ));
                Ok(())
            }
        }
    }

    pub(crate) fn fire_schedules(&mut self) -> Result<(), Unavailable> {
        self.body
            .schedules
            .fire(&self.mailbox, jiff::Timestamp::now())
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

fn agent_outcome(ended: Result<Outcome, Cause>) -> AgentOutcome {
    match ended {
        Ok(Outcome::Replied) => AgentOutcome::Replied,
        Ok(Outcome::Complete | Outcome::Empty | Outcome::Unrun) => {
            AgentOutcome::Failed(Cause::NoReply)
        }
        Ok(Outcome::Stopped { reason }) => AgentOutcome::Stopped(reason),
        Ok(Outcome::Cancelled) => AgentOutcome::Cancelled,
        Err(cause) => AgentOutcome::Failed(cause),
    }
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
