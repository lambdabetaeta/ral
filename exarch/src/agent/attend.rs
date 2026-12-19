//! One life, attending exchanges until teardown joins its helpers.

use crate::agent::arrival::{Prompt, admit, join, vet};
use crate::agent::command::{AfterTake, take_command};
use crate::agent::nursery::Teardown;
use crate::agent::outcome::{Fault, Outcome};
use crate::agent::{Agent, Body, EngineState, Loss, nudge};
use crate::bus::{
    AgentOutcome, Emitter, Hand, Lease, Next, RebindOutcome, RebindRequest, Rest, Then, Unit,
    WORKER_PANIC_PREFIX, panic_msg,
};
use crate::clock;
use crate::failure::{HelperFailure, ScheduleFailure};
use crate::provider::{Limit, ProviderError, Recovery};
use crate::record::{
    AgentState, ChildFailure, ChildStatus, Forensic, QuiesceReason, ScheduleOrigin, Transcript,
    Transient, Unavailable, Voice,
};
use crate::schedule::{RESUME_LABEL, Trigger};
use ral_core::process::Scope;

/// Work that needs the mailbox back.
enum Work {
    Fire,
    Settle { stopped: bool, owes: bool },
    Exchange(Lease),
    Clear,
    Close,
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
    let admitted = vet(state, &inputs.first.1)
        .then(|| admit(&body.nursery, inputs))
        .flatten();
    let Some((
        display,
        Prompt {
            text,
            voice,
            preface,
        },
    )) = admitted
    else {
        hand.take(Then::Nothing, vec![])?;
        return Ok(false);
    };
    let context = body.log.context();
    assert!(context.is_ready(), "take-up requires a ready context");
    let prompt = Transcript::UserPrompt {
        turn: context.next_id(),
        text,
        voice,
        preface,
    };
    let tail = display
        .into_iter()
        .map(Into::into)
        .chain([prompt.into()])
        .collect();
    let Some((commit, _)) = hand.take(Then::Job, tail)? else {
        return Ok(false);
    };
    body.log.advance(&commit);
    Ok(true)
}

impl Agent {
    pub(crate) fn run(mut self, emit: &Emitter) -> Teardown {
        #[cfg(test)]
        hooks::before_run(self.id());
        self.couple(emit);
        let recorder = self.recorder();
        let mut last = None;
        loop {
            let rest = self.rest();
            if self.handle.is_live() {
                recorder.transient(Transient::State(if rest.pending {
                    AgentState::WaitingOnAgents
                } else {
                    AgentState::Ready
                }));
            }
            let work = match self.mailbox.next(rest) {
                Next::Ended => break,
                Next::Rung => Work::Fire,
                Next::Settled { stopped, owes } => Work::Settle { stopped, owes },
                Next::Rebind(request) => Work::Rebind(request),
                Next::Take { mut hand, exchange } => {
                    match take_input(&mut hand, &mut self.body, &self.state) {
                        Ok(true) => Work::Exchange(exchange),
                        Ok(false) => continue,
                        Err(_) => break,
                    }
                }
                Next::Hand(mut hand) => match hand.front() {
                    Some(Unit::Command(..)) => match take_command(
                        &mut hand,
                        &mut self.body,
                        &self.state,
                        &self.fleet,
                        &self.handle,
                        &recorder,
                        emit,
                    ) {
                        Ok(Some(AfterTake::Clear)) => Work::Clear,
                        Ok(Some(AfterTake::Close)) => Work::Close,
                        Ok(None) => continue,
                        Err(_) => break,
                    },
                    Some(Unit::Join(_)) => {
                        match hand.join() {
                            Ok(Some(id)) => join(&mut self.body, id),
                            Ok(None) => (),
                            Err(_) => break,
                        }
                        continue;
                    }
                    Some(Unit::Input(_)) => unreachable!("a rest hand is not an input"),
                    None => continue,
                },
            };
            match work {
                Work::Fire => {
                    if self.fire_schedules().is_err() {
                        break;
                    }
                }
                Work::Settle { stopped, owes } => self.settled(stopped, owes, last.take()),
                Work::Clear => {
                    if let Err(error) = self.clear() {
                        self.note_error(&format!("clear failed: {error}"));
                    }
                    if !self.handle.is_live() {
                        break;
                    }
                }
                Work::Close => {
                    recorder.emit_or_end(Forensic::SessionClosed);
                    self.handle.end();
                    break;
                }
                Work::Exchange(exchange) => {
                    last = Some(self.exchange(&exchange, emit));
                    recorder.transient(Transient::ExchangeEnded);
                }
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
                    if ended {
                        break;
                    }
                }
            }
        }
        self.teardown()
    }

    pub(super) fn rest(&self) -> Rest {
        let nursery = &self.body.nursery;
        Rest {
            pending: nursery.owing(),
        }
    }

    fn exchange(&mut self, exchange: &Scope, emit: &Emitter) -> AgentOutcome {
        self.body.readings.nudges.reset();
        let mut attempted = self.attempt(exchange, emit);
        loop {
            let outcome = match attempted {
                Ok(outcome) => Ok(outcome),
                Err(Fault::Provider(error)) => {
                    self.record_failure(&error);
                    Err(error)
                }
                Err(Fault::Disconnected(cause)) => {
                    return AgentOutcome::Failed(ChildFailure::disconnected(&cause));
                }
                Err(Fault::Unavailable(failure)) => {
                    return AgentOutcome::Failed(ChildFailure::Cause(HelperFailure::Recording(
                        failure.failure(),
                    )));
                }
                Err(Fault::Refused(why)) => {
                    self.note_error(&why.describe());
                    return AgentOutcome::Failed(ChildFailure::Cause(HelperFailure::Context(why)));
                }
                Err(Fault::Panicked(why)) => {
                    self.note_error(&why);
                    return AgentOutcome::Failed(ChildFailure::Panicked(why));
                }
            };
            let final_outcome = agent_outcome(&outcome);
            // Read debts before checking the queue.
            let rest = self.rest();
            let Ok((must_reply, schedules)) = self.mailbox.transact(|txn| {
                (
                    txn.mail().owes(),
                    txn.mail().returns() && !txn.schedules().is_empty(),
                )
            }) else {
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
                quiet: workers_idle && !rest.pending && !schedules,
            };
            let body = &mut *self.body;
            let Some(text) = body
                .readings
                .nudges
                .react(outcome.as_ref(), &facts, &body.log)
            else {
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
                .and_then(|()| self.attempt(exchange, emit));
        }
    }

    fn attempt(&mut self, exchange: &Scope, emit: &Emitter) -> Result<Outcome, Fault> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.deliberate(exchange, emit)
        }))
        .unwrap_or_else(|payload| {
            self.abort_unready()?;
            Err(Fault::Panicked(format!(
                "{WORKER_PANIC_PREFIX}{}",
                panic_msg(&payload)
            )))
        })
    }

    pub(super) fn report(&mut self, status: ChildStatus) {
        let _reported = self.handle.report(status);
        self.body.schedules.clear();
    }

    fn settled(&mut self, stopped: bool, owes: bool, last: Option<AgentOutcome>) {
        if owes {
            self.report(if stopped {
                ChildStatus::Stopped
            } else {
                ChildStatus::Failed(last.map_or_else(
                    || ChildFailure::Cause(HelperFailure::NoReply),
                    AgentOutcome::reason,
                ))
            });
        }
    }

    /// Ends the engine once; a later call finds it retired and does nothing.
    pub(crate) fn teardown(&mut self) -> Teardown {
        // Read before the engine ends: its detach's EOF disconnects it.
        let disconnected = match &self.state {
            EngineState::Retired => {
                return Teardown {
                    failures: Vec::new(),
                };
            }
            EngineState::Live { engine } => engine.disconnect_cause(),
            EngineState::Lost(Loss::Disconnected(cause)) => Some(cause.clone()),
            EngineState::Lost(Loss::Uncertified) | EngineState::Replacing => None,
        };
        self.body.schedules.clear();
        self.handle.end();
        if self
            .mailbox
            .transact(|txn| txn.mail().owes())
            .unwrap_or_else(|_| self.handle.parent().is_some())
        {
            let reason = disconnected.as_ref().map_or_else(
                || ChildFailure::Cause(HelperFailure::EndedBeforeReporting),
                ChildFailure::disconnected,
            );
            self.report(ChildStatus::Failed(reason));
        }
        self.dismiss_helpers();
        let displaced = std::mem::replace(&mut self.state, EngineState::Retired);
        if matches!(displaced, EngineState::Live { .. })
            && let Some(cause) = &disconnected
        {
            self.record_disconnect(cause);
        }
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

    fn record_failure(&mut self, error: &ProviderError) {
        self.recorder().emit_or_end(Forensic::ProviderError {
            error: error.clone(),
        });
        if let ProviderError::Refused(refusal) = error
            && self.resumes_at_reset()
            && let Recovery::Deferred(at) = refusal.recovery()
        {
            self.resume_at(at, refusal.limit);
        }
    }

    fn resume_at(&mut self, resets_at: jiff::Timestamp, limit: Limit) {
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
        let body = &mut *self.body;
        let scheduled = self
            .mailbox
            .transact(|txn| {
                body.schedules.schedule(
                    txn,
                    Trigger::At(resets_at),
                    prompt,
                    RESUME_LABEL.into(),
                    ScheduleOrigin::ProviderReset,
                    vec![note.into()],
                )
            })
            .map_err(|failure| ScheduleFailure::Recording {
                label: Some(RESUME_LABEL.into()),
                trigger: Some(Trigger::At(resets_at).describe()),
                cause: failure.failure(),
            })
            .flatten();
        match scheduled {
            Ok(()) => drop(self.recorder().sync()),
            Err(refusal) => self.note_error(&format!(
                "{}: the resume could not be scheduled: {}",
                limit.label(),
                refusal.describe()
            )),
        }
    }

    pub(crate) fn fire_schedules(&mut self) -> Result<(), Unavailable> {
        let body = &mut *self.body;
        self.mailbox
            .try_transact(|txn| body.schedules.fire(txn, jiff::Timestamp::now()))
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

fn agent_outcome(result: &Result<Outcome, ProviderError>) -> AgentOutcome {
    match result {
        Ok(Outcome::Replied) => AgentOutcome::Replied,
        Ok(Outcome::Complete | Outcome::Empty) => {
            AgentOutcome::Failed(ChildFailure::Cause(HelperFailure::NoReply))
        }
        Ok(Outcome::Stopped { reason }) => AgentOutcome::Stopped(reason.clone()),
        Ok(Outcome::Cancelled) => AgentOutcome::Cancelled,
        Err(error) => AgentOutcome::Failed(ChildFailure::Cause(HelperFailure::Provider(
            error.failure(),
        ))),
    }
}

#[cfg(test)]
pub(crate) mod hooks {
    use crate::record::AgentId;
    use ral_core::sync::LockExt;
    use std::sync::Mutex;

    static PANICS: Mutex<Vec<AgentId>> = Mutex::new(Vec::new());

    /// `id`'s `run` panics before attending, outside every recovery boundary.
    pub(crate) fn panic_on_run(id: AgentId) {
        PANICS.lock_ignore_poison().push(id);
    }

    pub(super) fn before_run(id: AgentId) {
        assert!(
            !PANICS.lock_ignore_poison().contains(&id),
            "injected panic in run"
        );
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
