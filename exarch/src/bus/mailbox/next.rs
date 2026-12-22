//! The owner's loop: a poll of the state, then one act on it.

use super::super::Lease;
use super::super::desk::Queued;
use super::super::run::{Guard, State};
use super::queue::{grouped, waiting};
use super::{Admission, AgentIdentity, AgentMailbox, Hand, Input, RebindRequest, Unit};
use crate::record::{AgentId, Cause, JobId, LocalControl, LocalRow, Mail, NonEmpty, PostId};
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
    Settled {
        stopped: bool,
        owes: bool,
    },
    Ended,
    Rebind(RebindRequest),
}

/// The item next to be lent.
#[derive(Clone, Copy)]
enum Front {
    Join(AgentId),
    Post(PostId),
}

enum Step {
    Ended,
    Rebind,
    Lend(Front),
    Rung,
    Settle {
        job: JobId,
        stopped: bool,
    },
    /// A resting helper has spent its idle limit.
    Expire,
    /// The owner's last line is to be certified before it parks.
    Certify(u64),
    Park {
        waiting_for_input: bool,
        timeout: Option<Duration>,
    },
}

/// Whether an open job, a command, or `me`'s admission lets `item` be taken up.
fn admits(me: &AgentIdentity, mail: &Mail, released: bool, post: PostId, item: &Queued) -> bool {
    if mail.job().is_some() {
        return true;
    }
    match item {
        Queued::Command(_) | Queued::Input(Input::Child { .. } | Input::Seed { .. }) => true,
        Queued::Input(input) => match me.admission {
            Admission::Free => true,
            Admission::Gated => released,
            Admission::Parent { .. } => {
                matches!(input, Input::Human { .. })
                    || Mail::by_parent(
                        me.parent.as_ref().map(super::AgentAddress::id),
                        mail.post(post).expect("a queued post is pending"),
                    )
            }
        },
    }
}

/// What `me`, `live` or not and `owing` helpers or not, does next.
fn poll(state: &State, me: &AgentIdentity, live: bool, owing: bool) -> Step {
    let (true, Some(desk), Some(node), Some(control)) = (
        live,
        state.desks.get(&me.id),
        state.log.node(me.id),
        state.log.control(me.id),
    ) else {
        return Step::Ended;
    };
    if desk.rebind.is_some() {
        return Step::Rebind;
    }
    let mail = control.mail();
    let post = waiting(mail, desk)
        .find(|&(id, _)| admits(me, mail, desk.released, id, &desk.payloads[&id]))
        .map(|(id, _)| id);
    // A seed precedes a ring, and so does a join served ahead of it.
    let seed =
        post.is_some_and(|id| matches!(desk.payloads[&id], Queued::Input(Input::Seed { .. })));
    let front = desk
        .joins
        .front()
        .copied()
        .map(Front::Join)
        .or_else(|| post.map(Front::Post));
    let rung = !desk.rung.is_empty();
    if let Some(front) = front
        && (seed || !rung)
        && !state.held
    {
        return if state.attached(me.id) {
            Step::Lend(front)
        } else {
            Step::Ended
        };
    }
    if rung {
        return Step::Rung;
    }
    // Nothing is queued behind a hold, and no helper is owed.
    let idle = front.is_none() && !owing;
    // Schedules hold a returning agent's job open.
    let scheduled =
        me.returns && (me.parent.is_some() || mail.answering()) && !control.schedules().is_empty();
    let mut timeout = None;
    match (mail.job(), me.admission) {
        (Some(job), _) if idle && !scheduled => {
            return Step::Settle {
                job,
                stopped: desk.stopped,
            };
        }
        (None, Admission::Parent { idle: limit }) if idle && control.schedules().is_empty() => {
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
    fn rest(&mut self, owner: AgentId, owing: bool) {
        if self
            .desks
            .get(&owner)
            .is_some_and(|desk| desk.active || desk.exchange.is_some() || desk.busy != owing)
        {
            let desk = self.desks.get_mut(&owner).expect("read above");
            desk.active = false;
            desk.exchange = None;
            desk.busy = owing;
        }
    }

    fn lend(&mut self, me: &AgentIdentity, front: Front) -> (Unit, Option<Lease>) {
        let group = match front {
            Front::Join(_) => None,
            Front::Post(first) => {
                let mail = self.log.control(me.id).expect("a live owner").mail();
                let desk = &self.desks[&me.id];
                let posts = waiting(mail, desk).skip_while(move |&(id, _)| id != first);
                grouped(posts).next().map(super::queue::Group::ids)
            }
        };
        let desk = self
            .desks
            .get_mut(&me.id)
            .expect("a live owner has its desk");
        let unit = match (front, group) {
            (Front::Join(helper), _) => Unit::Join(helper),
            (Front::Post(_), group) => desk.lend(group.expect("the front post is waiting")),
        };
        let exchange = matches!(unit, Unit::Input(_)).then(|| Lease::under(&me.home));
        desk.exchange = exchange.as_ref().map(Lease::node);
        desk.active = true;
        desk.waiting_for_input = false;
        (unit, exchange)
    }
}

impl AgentMailbox {
    /// Wait for what the owner does next; `owing` while its helpers owe it.
    pub(crate) fn next(&mut self, owing: bool) -> Next<'_> {
        let address = self.address().clone();
        let me = &*address.0;
        let run = address.run();
        let Ok(mut guard) = run.lock() else {
            return Next::Ended;
        };
        guard.rest(me.id, owing);
        loop {
            let live = guard.live(me.id, &me.home).is_ok();
            match poll(&guard, me, live, owing) {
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
                Step::Lend(front) => {
                    let (unit, exchange) = guard.lend(me, front);
                    drop(guard);
                    let hand = Hand {
                        mailbox: self,
                        units: VecDeque::from([unit]),
                    };
                    return match exchange {
                        Some(exchange) => Next::Take { hand, exchange },
                        None => Next::Hand(hand),
                    };
                }
                Step::Rung => return Next::Rung,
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
                    let mail = guard.log.control(me.id).expect("polled").mail();
                    return Next::Settled {
                        stopped,
                        owes: mail.owes(address.parent_id()),
                    };
                }
                Step::Expire => {
                    if let Ok((line, homes)) = guard.write_close(&address, Cause::Ended, None) {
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

    /// Lend every waiting item that does not rewrite the context.
    pub(crate) fn drain(&mut self) -> Hand<'_> {
        let address = self.address();
        let id = address.id();
        let units = address.run().lock().ok().and_then(|mut guard| {
            guard.owner(id, address.scope_node()).ok()?;
            guard.attached(id).then(|| guard.lend_prefix(id))
        });
        Hand {
            mailbox: self,
            units: units.unwrap_or_default(),
        }
    }
}
