//! The owner's loop: a poll of the state, then one act on it.

use super::super::Lease;
use super::super::desk::Desk;
use super::super::run::{Guard, State};
use super::super::seam::rows_of;
use super::queue::{grouped, waiting};
use super::{Admission, AgentIdentity, AgentMailbox, Answers, Hand, RebindRequest, Unit};
use crate::record::context::Context;
use crate::record::{
    AgentId, Authored, Cause, JobId, LocalControl, LocalRow, LocalTranscript, Mail, NonEmpty, Post,
    Sender, Unavailable,
};
use ral_core::process::CancelCause;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub(crate) enum Next<'a> {
    /// A lent input and the exchange it would open.
    Take {
        hand: Hand<'a>,
        exchange: Lease,
    },
    /// A lent command or join.
    Hand(Hand<'a>),
    Rung,
    /// Nobody came until the desk's `wake`.
    Rested,
    Settled {
        stopped: bool,
        owes: bool,
    },
    Ended,
    Rebind(RebindRequest),
}

enum Step {
    Ended,
    Rebind,
    Lend(Box<Unit>),
    Rung,
    Settle {
        job: JobId,
        stopped: bool,
    },
    /// A resting helper has spent its idle limit.
    Expire,
    /// The desk's `wake` has come at rest.
    Rested,
    /// The owner's last line is to be certified before it parks.
    Certify(u64),
    Park {
        waiting_for_input: bool,
        timeout: Option<Duration>,
    },
}

/// Whether an open job, a command, or `me`'s admission lets `post` be taken up.
fn admits(me: &AgentIdentity, mail: &Mail, released: bool, post: &Post) -> bool {
    if mail.job().is_some() {
        return true;
    }
    match post.sender {
        Sender::Command(_) | Sender::Report { .. } | Sender::Seed(_) => true,
        Sender::Human { .. } | Sender::Agent { .. } | Sender::Wakeup { .. } | Sender::Surface => {
            match &me.answers {
                Answers::Human {
                    admission: Admission::Free,
                    ..
                } => true,
                Answers::Human {
                    admission: Admission::Gated,
                    ..
                } => released,
                Answers::Parent { parent, .. } => {
                    matches!(post.sender, Sender::Human { .. } | Sender::Wakeup { .. })
                        || Mail::by_parent(Some(parent.id), post)
                }
            }
        }
    }
}

/// What `me` does next, at `desk` while it lives.
fn poll(state: &State, me: &AgentIdentity, desk: Option<&Desk>) -> Step {
    let (Some(desk), Some(node), Some(control)) =
        (desk, state.log.node(me.id), state.log.control(me.id))
    else {
        return Step::Ended;
    };
    if desk.rebind.is_some() {
        return Step::Rebind;
    }
    let mail = control.mail();
    let run =
        grouped(waiting(mail, desk).skip_while(|(_, post)| !admits(me, mail, desk.released, post)))
            .next();
    // A seed precedes a ring, and so does a join served ahead of it.
    let seed = run
        .as_ref()
        .is_some_and(|run| matches!(run.first.1.sender, Sender::Seed(_)));
    let front = desk
        .joins
        .front()
        .copied()
        .map(Unit::Join)
        .or_else(|| run.map(|run| desk.unit(run)));
    let queued = front.is_some();
    let rung = !desk.rung.is_empty();
    if let Some(front) = front
        && (seed || !rung)
        && !state.held
    {
        return if desk.attached {
            Step::Lend(Box::new(front))
        } else {
            Step::Ended
        };
    }
    if rung {
        return Step::Rung;
    }
    // Nothing is queued behind a hold, and no helper is owed.
    let idle = !queued && !state.log.waits(me.id);
    // Schedules hold a returning agent's job open.
    let scheduled = !control.schedules().is_empty()
        && match me.answers {
            Answers::Human { returns, .. } => returns && mail.answering(),
            Answers::Parent { .. } => true,
        };
    let mut timeout = None;
    let mut rested = false;
    match (mail.job(), &me.answers) {
        // An exchange of exarch's own needs what any job does to open.
        (None, &Answers::Human { admission, .. })
            if idle
                && desk.attached
                && !state.held
                && (admission == Admission::Free || desk.released) =>
        {
            timeout = (desk.wake).map(|at| at.saturating_duration_since(Instant::now()));
            rested = timeout.is_some_and(|left| left.is_zero());
        }
        (Some(job), _) if idle && !scheduled => {
            return Step::Settle {
                job,
                stopped: desk.stopped,
            };
        }
        (None, &Answers::Parent { idle: limit, .. }) if idle && control.schedules().is_empty() => {
            let remaining = limit.saturating_sub(desk.since.elapsed());
            if remaining.is_zero() {
                return Step::Expire;
            }
            timeout = Some(remaining);
        }
        _ => {}
    }
    if node.last > state.certified.commit {
        Step::Certify(node.last)
    } else if rested {
        Step::Rested
    } else {
        Step::Park {
            waiting_for_input: idle && !scheduled,
            timeout,
        }
    }
}

impl Guard<'_> {
    /// Put down what the owner had in hand. Writes only what changes, so that
    /// parked owners do not wake each other for ever.
    fn rest(&mut self, owner: AgentId) {
        if self
            .desks
            .get(&owner)
            .is_some_and(|desk| desk.active || desk.exchange.is_some())
        {
            let desk = self.desks.get_mut(&owner).expect("read above");
            desk.active = false;
            desk.exchange = None;
        }
    }

    /// Mark `unit` in hand; an input opens an exchange.
    fn lend(&mut self, me: &AgentIdentity, unit: &Unit) -> Option<Lease> {
        let desk = self
            .desks
            .get_mut(&me.id)
            .expect("a live owner has its desk");
        desk.lent.extend(unit.posts());
        let exchange = matches!(unit, Unit::Input { .. }).then(|| Lease::under(&me.home));
        desk.begin(exchange.as_ref());
        exchange
    }
}

impl AgentMailbox {
    /// Wait for what the owner does next.
    pub(crate) fn next(&mut self) -> Next<'_> {
        let address = self.address();
        let me = &address.who;
        let run = address.run();
        let Ok(mut guard) = run.lock() else {
            return Next::Ended;
        };
        guard.rest(me.id);
        loop {
            match poll(&guard, me, guard.desk(me.id).ok()) {
                Step::Ended => {
                    // Dropping the request tells its sender the agent ended.
                    if guard.desks.get(&me.id).is_some_and(|d| d.rebind.is_some()) {
                        guard.desks.get_mut(&me.id).expect("read above").rebind = None;
                    }
                    return Next::Ended;
                }
                Step::Rebind => {
                    let desk = guard.desks.get_mut(&me.id).expect("polled");
                    return Next::Rebind(desk.rebind.take().expect("polled"));
                }
                Step::Lend(unit) => {
                    let exchange = guard.lend(me, &unit);
                    drop(guard);
                    let hand = Hand {
                        mailbox: self,
                        units: VecDeque::from([*unit]),
                    };
                    return match exchange {
                        Some(exchange) => Next::Take { hand, exchange },
                        None => Next::Hand(hand),
                    };
                }
                Step::Rung => return Next::Rung,
                Step::Rested => return Next::Rested,
                Step::Settle { job, stopped } => {
                    let settled = LocalRow::Control(LocalControl::JobSettled { job, stopped });
                    if guard
                        .local(me.id, NonEmpty::one(settled), None, None)
                        .is_err()
                    {
                        return Next::Ended;
                    }
                    let desk = guard.desks.get_mut(&me.id).expect("polled");
                    desk.since = Instant::now();
                    desk.waiting_for_input = false;
                    let owes = guard.view(me).map_or(true, |view| view.owes());
                    return Next::Settled { stopped, owes };
                }
                Step::Expire => {
                    if let Ok((line, homes)) = guard.write_close(address, Cause::Ended, None) {
                        drop(guard);
                        // A failed certification has ended the run.
                        let _ = address.finish_close(line, &homes, CancelCause::TimedOut);
                    }
                    return Next::Ended;
                }
                Step::Certify(line) => {
                    drop(guard);
                    if run.certify(line).is_err() {
                        return Next::Ended;
                    }
                    let Ok(again) = run.lock() else {
                        return Next::Ended;
                    };
                    guard = again;
                }
                Step::Park {
                    waiting_for_input,
                    timeout,
                } => {
                    if guard.desks[&me.id].waiting_for_input != waiting_for_input {
                        let desk = guard.desks.get_mut(&me.id).expect("polled");
                        desk.waiting_for_input = waiting_for_input;
                    }
                    let Ok(woken) = guard.wait(timeout) else {
                        return Next::Ended;
                    };
                    guard = woken;
                }
            }
        }
    }

    /// When [`Next::Rested`] is to end a rest, if nothing else has.
    pub(crate) fn wake_at(&self, at: Option<Instant>) {
        if let Ok(mut guard) = self.run().lock()
            && let Some(desk) = guard.desks.get_mut(&self.id())
        {
            desk.wake = at;
        }
    }

    /// Open a job and an exchange of exarch's own with `rows`; `None` if the
    /// rest has ended otherwise, or may not end yet.
    pub(crate) fn open_own(
        &self,
        rows: NonEmpty<LocalTranscript>,
        context: &mut Context,
    ) -> Result<Option<Lease>, Unavailable> {
        let me = &self.address().who;
        let mut guard = self.run().lock()?;
        if !matches!(poll(&guard, me, guard.desk(me.id).ok()), Step::Rested) {
            return Ok(None);
        }
        let opened = NonEmpty::one(LocalControl::JobOpened);
        let rows = rows_of(opened, rows.map(Authored::from));
        let _ = guard.local(me.id, rows, Some(context), None)?;
        let exchange = Lease::under(&me.home);
        let desk = guard.desk_mut(me.id)?;
        desk.wake = None;
        desk.stopped = false;
        desk.released = false;
        desk.last_exchange = Some(Instant::now());
        desk.begin(Some(&exchange));
        drop(guard);
        Ok(Some(exchange))
    }

    /// Lend every waiting item that does not rewrite the context.
    pub(crate) fn drain(&mut self) -> Hand<'_> {
        let address = self.address();
        let id = address.id();
        let units = address
            .run()
            .lock()
            .ok()
            .and_then(|mut guard| guard.desk(id).ok()?.attached.then(|| guard.lend_prefix(id)));
        Hand {
            mailbox: self,
            units: units.unwrap_or_default(),
        }
    }
}
