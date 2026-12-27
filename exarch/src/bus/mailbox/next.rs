//! The owner's loop: a poll of the state, then one act on it.

use super::super::Lease;
use super::super::desk::Desk;
use super::super::run::{Guard, State};
use super::super::seam::rows_of;
use super::queue::waiting;
use super::{AgentIdentity, AgentMailbox, Answers, Command, Hand, Idle, Unit};
use crate::record::context::Context;
use crate::record::{
    AgentId, Authored, Cause, JobId, LocalControl, LocalRow, LocalTranscript, Mail, NonEmpty, Post,
    Sender, Unavailable, Verb, grouped,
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
    /// The exarchate asks what its shell still runs.
    Look,
    Settled {
        stopped: bool,
        owes: bool,
    },
    Ended,
}

enum Step {
    Ended,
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
    Look,
    /// The owner's last line is to be certified before it parks.
    Certify(u64),
    Park(Option<Duration>),
}

/// Whether `me` takes `post` up: a helper at rest hears only the human, its parent and its clock.
fn admits(me: &AgentIdentity, mail: &Mail, post: &Post) -> bool {
    match (&me.answers, &post.sender) {
        (Answers::Parent { parent, .. }, Sender::Agent { .. } | Sender::Surface) => {
            mail.job().is_some() || Mail::by_parent(Some(parent.id), post)
        }
        _ => true,
    }
}

/// What `me` does next, at `desk` while it lives.
fn poll(state: &State, me: &AgentIdentity, desk: Option<&Desk>) -> Step {
    let (Some(desk), Some(node), Some(control)) =
        (desk, state.log.node(me.id), state.log.control(me.id))
    else {
        return Step::Ended;
    };
    let mail = control.mail();
    // A root's change of folders waits until the job is over and nobody else works, and bars its
    // queue but for the reports that the job is owed; a helper's is refused at once.
    let working = mail.job().is_some();
    let early = me.parent().is_none() && (working || state.others_work(me.id));
    let mut waits = false;
    let posts = waiting(mail, desk).skip_while(|(_, post)| !admits(me, mail, post));
    let run = grouped(posts.filter(|(_, post)| {
        waits |= early && matches!(post.sender, Sender::Command(Verb::Folder(_)));
        !waits || working && matches!(post.sender, Sender::Report { .. })
    }))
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
        && !state.barred()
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
    // Nothing is queued behind a bar, and no helper is owed.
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
        (None, Answers::Human { .. }) if idle && !waits && desk.attached && !state.barred() => {
            timeout = (desk.wake).map(|at| at.saturating_duration_since(Instant::now()));
            rested = timeout.is_some_and(|left| left.is_zero());
        }
        (Some(job), _) if idle && !scheduled => {
            return Step::Settle {
                job,
                stopped: desk.stopped,
            };
        }
        (
            None,
            &Answers::Parent {
                idle: Idle::After(limit),
                ..
            },
        ) if idle && control.schedules().is_empty() => {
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
    } else if desk.look {
        Step::Look
    } else if rested {
        Step::Rested
    } else {
        Step::Park(timeout)
    }
}

impl State {
    /// Whether `agent` has work, a message that it would take up, or a booked wakeup.
    pub(in crate::bus) fn holds(&self, agent: AgentId, desk: &Desk) -> bool {
        let Some(control) = self.log.control(agent) else {
            return false;
        };
        let mail = control.mail();
        desk.active
            || mail.job().is_some()
            || !desk.joins.is_empty()
            || !desk.rung.is_empty()
            || !control.schedules().is_empty()
            || waiting(mail, desk).any(|(_, post)| admits(&desk.who, mail, post))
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
            desk.bars = false;
            desk.exchange = None;
            self.stirred = Instant::now();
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
        desk.bars = matches!(unit, Unit::Command(_, Command::Folder(_)));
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
                Step::Ended => return Next::Ended,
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
                Step::Look => return Next::Look,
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
                    guard.stirred = Instant::now();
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
                Step::Park(timeout) => {
                    let Ok(woken) = guard.wait(timeout) else {
                        return Next::Ended;
                    };
                    guard = woken;
                }
            }
        }
    }

    /// As the owner comes to rest: when [`Next::Rested`] is to end that, if nothing else has, and
    /// whether its shell runs anything in the background.
    pub(crate) fn rest_with(&self, wake: Option<Instant>, background: bool) {
        if let Ok(mut guard) = self.run().lock()
            && let Some(desk) = guard.desks.get_mut(&self.id())
        {
            let fell = desk.background && !background;
            desk.wake = wake;
            desk.background = background;
            desk.look = false;
            if fell {
                guard.stirred = Instant::now();
            }
        }
    }

    /// Open a job and an exchange of exarch's own with `rows`, which ends for
    /// whoever comes; `None` if the rest has ended otherwise, or may not end yet.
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
        desk.stopped = false;
        desk.begin(Some(&exchange));
        desk.yields = true;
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
