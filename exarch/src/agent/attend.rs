//! One life, attending exchanges until teardown joins its helpers.

use crate::agent::arrival::prepare;
use crate::agent::command::{Decision, take_front};
use crate::agent::nursery::Teardown;
use crate::agent::outcome::{Fault, Outcome};
use crate::agent::{Agent, Body, EngineState, Loss, nudge};
use crate::bus::{
    AgentOutcome, Hand, Lease, Next, RebindOutcome, RebindRequest, Then, Unit, WORKER_PANIC_PREFIX,
    panic_msg,
};
use crate::clock;
use crate::failure::ScheduleFailure;
use crate::provider::{Limit, ProviderError, Recovery};
use crate::record::{
    AgentState, Cause, Forensic, QuiesceReason, ScheduleOrigin, Status, Transcript, Transient,
    Unavailable, Voice,
};
use crate::schedule::{RESUME_LABEL, Trigger};
use ral_core::process::Scope;

// Effects run after `Next` releases the mailbox borrow.
enum Work {
    Fire,
    Settle { stopped: bool, owes: bool },
    Exchange(Lease),
    Command(Decision),
    Rebind(RebindRequest),
}

pub(super) fn take_input(
    hand: &mut Hand<'_>,
    body: &mut Body,
    state: &EngineState,
) -> Result<bool, Unavailable> {
    let Some(Unit::Input(inputs)) = hand.front() else {
        unreachable!("Next::Take lends an input");
    };
    let context = body.log.context();
    let tail = prepare(state, &body.nursery, inputs, |text, voice, preface| {
        assert!(context.is_ready(), "take-up requires a ready context");
        Transcript::UserPrompt {
            turn: context.next_id(),
            text,
            voice,
            preface,
        }
    });
    if tail.is_empty() {
        hand.take(Then::Nothing, vec![])?;
        return Ok(false);
    }
    let Some((commit, _)) = hand.take_with_context(context, Then::Job, tail)? else {
        return Ok(false);
    };
    body.log.advance(&commit);
    Ok(true)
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
        loop {
            let owing = self.owing();
            if self.address().is_live() {
                self.seam().transient(Transient::State(if owing {
                    AgentState::WaitingOnAgents
                } else {
                    AgentState::Ready
                }));
            }
            let registry = &self.fleet.registry;
            let work = match self.mailbox.next_with(owing, |id| registry.get(id)) {
                Next::Ended => break,
                Next::Take { mut hand, exchange } => {
                    #[cfg(any(test, feature = "test-util"))]
                    crate::crash::hit(crate::crash::Point::TakeLent);
                    match take_input(&mut hand, &mut self.body, &self.state) {
                        Ok(true) => Work::Exchange(exchange),
                        Ok(false) => continue,
                        Err(_) => break,
                    }
                }
                Next::Hand(mut hand) => {
                    #[cfg(any(test, feature = "test-util"))]
                    crate::crash::hit(crate::crash::Point::TakeLent);
                    match take_front(&mut hand, &mut self.body, &self.state, &self.fleet) {
                        Ok(Some(decision)) => Work::Command(decision),
                        Ok(None) | Err(Unavailable::Ended) => continue,
                        Err(Unavailable::Failed(_)) => break,
                    }
                }
                Next::Rung => Work::Fire,
                Next::Settled { stopped, owes } => Work::Settle { stopped, owes },
                Next::Rebind(request) => Work::Rebind(request),
            };
            match work {
                Work::Exchange(exchange) => {
                    last = Some(self.exchange(&exchange));
                    self.seam().transient(Transient::ExchangeEnded);
                }
                Work::Command(Decision::Clear { fresh, generation }) => {
                    if let Err(error) = self.apply_clear(fresh, generation) {
                        self.note_error(&format!("clear failed: {error}"));
                    }
                }
                Work::Command(Decision::Close) => return Cause::Ended,
                Work::Fire => {
                    if self.fire_schedules().is_err() {
                        break;
                    }
                }
                Work::Settle { stopped, owes } => self.settled(stopped, owes, last.take()),
                Work::Rebind(RebindRequest {
                    grants,
                    cwd,
                    system,
                    mode,
                    reply,
                }) => {
                    let outcome = self.rebind(grants, cwd, system, mode);
                    let ended = matches!(
                        outcome,
                        RebindOutcome::LogRefused(_) | RebindOutcome::Ended { .. }
                    );
                    let _ = reply.send(outcome);
                    if ended && !matches!(self.state, EngineState::Lost(_)) {
                        break;
                    }
                }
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
        let id = self.id();
        if self.fleet.log.closed_at(id).is_some() || self.seam().fault().is_some() {
            return;
        }
        if self.address().parent().is_some()
            && self.address().is_live()
            && self.abort_unready().is_ok()
            && self
                .address()
                .close(reason.clone(), None, |id| self.fleet.registry.get(id))
                .is_ok()
        {
            return;
        }
        if self.fleet.log.closed_at(id).is_none() {
            self.fleet
                .registry
                .exit_root(self.address().root().id(), reason);
        }
    }

    pub(super) fn owing(&self) -> bool {
        self.body.nursery.owing()
    }

    fn exchange(&mut self, exchange: &Scope) -> AgentOutcome {
        self.body.nudges.reset();
        let mut attempted = self.attempt(exchange);
        loop {
            let outcome = match attempted {
                Ok(outcome) => Ok(outcome),
                Err(Fault::Provider(error)) => match self.record_failure(&error) {
                    Ok(()) => Err(error),
                    Err(failure) => return unrecorded(&failure),
                },
                Err(Fault::Disconnected(cause)) => {
                    return AgentOutcome::Failed(Cause::disconnected(&cause));
                }
                Err(Fault::Unavailable(failure)) => return unrecorded(&failure),
                Err(Fault::Refused(why)) => {
                    self.note_error(&why.describe());
                    return AgentOutcome::Failed(Cause::Context(why));
                }
                Err(Fault::Panicked(why)) => {
                    self.note_error(&why);
                    return AgentOutcome::Failed(Cause::Panicked(why));
                }
            };
            let final_outcome = agent_outcome(&outcome);
            if matches!(self.state, EngineState::Lost(_)) {
                return final_outcome;
            }
            // Read debts before checking the queue.
            let owing = self.owing();
            let returns = self.address().parent().is_some() || self.fleet.launch.policy.returns;
            let Ok((must_reply, schedules)) = self
                .address()
                .inspect(|view| (view.owes(), returns && !view.schedules().is_empty()))
            else {
                return final_outcome;
            };
            if exchange.is_cancelled() || self.mailbox.has_input() {
                return final_outcome;
            }
            let workers_idle = self
                .live_engine()
                .and_then(|engine| engine.read(|transport| transport.workers()).ok())
                .is_none_or(|workers| workers.is_empty());
            let facts = nudge::Facts {
                must_reply,
                pinned: self.pinned_digest(),
                quiet: workers_idle && !owing && !schedules,
            };
            let body = &mut self.body;
            let Some(text) = body.nudges.react(outcome.as_ref(), &facts, &body.log) else {
                return final_outcome;
            };
            let Some(continues) = body.log.context().current_prompt() else {
                self.note_error(&format!(
                    "a nudge has no prompt to continue: dropping it: {text}"
                ));
                return final_outcome;
            };
            attempted = body
                .log
                .append_user(text, Some(continues), Voice::Harness, None)
                .map_err(Fault::from)
                .and_then(|()| self.attempt(exchange));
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
        if self.address().deliver_report(status).is_ok() && helper {
            self.body.schedules.clear();
        }
    }

    fn settled(&mut self, stopped: bool, owes: bool, last: Option<AgentOutcome>) {
        let root_seed = self.address().parent().is_none()
            && self
                .address()
                .inspect(|view| view.mail().answering())
                .unwrap_or(false);
        if owes || root_seed {
            self.report(if stopped {
                Status::Stopped
            } else {
                Status::Failed(last.map_or(Cause::NoReply, AgentOutcome::reason))
            });
        }
    }

    /// Retire resources after the life's seal and cancellation.
    pub(crate) fn teardown(&mut self) -> Teardown {
        self.body.schedules.clear();
        self.mailbox.retire();
        self.join_helpers();
        let displaced = std::mem::replace(&mut self.state, EngineState::Retired);
        self.retire(displaced);
        Teardown {
            failures: std::mem::take(&mut self.body.failures),
        }
    }

    fn pinned_digest(&self) -> Option<String> {
        let lines: Vec<_> = self
            .body
            .pins
            .values()
            .map(crate::card::summary_line)
            .collect();
        (!lines.is_empty()).then(|| lines.join("; "))
    }

    fn record_failure(&mut self, error: &ProviderError) -> Result<(), Unavailable> {
        self.seam().emit_or_end(Forensic::ProviderError {
            error: error.clone(),
        });
        if let ProviderError::Refused(refusal) = error
            && self.resumes_at_reset()
            && let Recovery::Deferred(at) = refusal.recovery()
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
            self.mailbox.address(),
            Trigger::At(resets_at),
            prompt,
            RESUME_LABEL.into(),
            ScheduleOrigin::ProviderReset,
            vec![note.into()],
        );
        match scheduled {
            Ok(()) => self.seam().sync(),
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
            .fire(self.mailbox.address(), jiff::Timestamp::now())
    }

    pub(super) fn abort_unready(&mut self) -> Result<(), Unavailable> {
        if matches!(self.state, EngineState::Replacing) {
            self.lose(Loss::Uncertified);
        }
        if !self.body.log.context().is_ready() {
            self.body.log.quiesce(QuiesceReason::Aborted)?;
        }
        Ok(())
    }
}

fn unrecorded(failure: &Unavailable) -> AgentOutcome {
    AgentOutcome::Failed(match failure {
        Unavailable::Ended => Cause::Ended,
        Unavailable::Failed(failure) => failure.cause().clone(),
    })
}

fn agent_outcome(result: &Result<Outcome, ProviderError>) -> AgentOutcome {
    match result {
        Ok(Outcome::Replied) => AgentOutcome::Replied,
        Ok(Outcome::Complete | Outcome::Empty) => AgentOutcome::Failed(Cause::NoReply),
        Ok(Outcome::Stopped { reason }) => AgentOutcome::Stopped(reason.clone()),
        Ok(Outcome::Cancelled) => AgentOutcome::Cancelled,
        Err(error) => AgentOutcome::Failed(Cause::Provider(error.failure())),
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
