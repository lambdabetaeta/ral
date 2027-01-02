//! The owner's loop: a poll of the state, then one act on it.

use super::super::Lease;
use super::super::emitter::rows_of;
use super::super::live_agent::{InHand, LiveAgent};
use super::super::{Exarchate, Guard, State};
use super::queue::waiting;
use super::{AgentIdentity, AgentMailbox, IdleLimit, OfferedItem, OfferedItems, ReportsTo};
use crate::crash::Point;
use crate::record::context::Context;
use crate::record::{
    AgentCommand, AgentId, Authored, Cause, ControlState, JobId, Life, LocalControl, LocalRow,
    LocalTranscript, NonEmpty, Post, Schedule, Sender, Status, Unavailable, grouped,
};
use crate::schedule::{WALL_CHECK, unix_ms};
use jiff::Timestamp;
use ral_core::data::FOValue;
use ral_core::process::CancelCause;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub(crate) enum Next<'a> {
    /// An offered input and the exchange it would open.
    Take {
        offered: OfferedItems<'a>,
        exchange: Lease,
    },
    /// An offered command or join, and the scope it runs under.
    Command {
        offered: OfferedItems<'a>,
        within: Lease,
    },
    /// The agent's wake deadline passed without new work.
    Wake,
    /// The exarchate asks what its shell still runs.
    Look,
    /// The agent was dismissed: its shell is to end, and [`AgentMailbox::shell_ended`] says so.
    EndShell,
    Settled,
    Ended,
}

enum Step {
    Ended,
    Offer(Box<OfferedItem>),
    /// A booking is due.
    Fire,
    Settle {
        job: JobId,
        stopped: bool,
    },
    /// A quiesced helper has spent its idle limit.
    Expire,
    /// The quiesced agent's wake deadline passed.
    Wake,
    Look,
    EndShell,
    /// The owner's last line is to be certified before it parks.
    Certify(u64),
    Park(Option<Duration>),
}

/// Whether a blown fuse keeps `post` unread.
pub(super) fn held(live: &LiveAgent, post: &Post) -> bool {
    live.held && matches!(post.sender, Sender::Server | Sender::Wakeup { .. })
}

/// Choose the agent's next step from its recorded and live state.
fn poll(state: &State, me: &AgentIdentity, live: Option<&LiveAgent>) -> Step {
    let (Some(live), Some(node), Some(control)) =
        (live, state.log.node(me.id), state.log.control(me.id))
    else {
        return Step::Ended;
    };
    let owed = live.owed(node.last);
    let owed = (owed > state.certified.commit).then_some(owed);
    if live.shell_ends {
        return owed.map_or(Step::EndShell, Step::Certify);
    }
    let mail = control.mail();
    if let Life::Stopping(job) = mail.life() {
        return Step::Settle { job, stopped: true };
    }
    // A root's change of folders waits until the job is over and nobody else works, and bars its
    // queue but for the reports that the job is owed; a helper's is refused at once.
    let working = mail.job().is_some();
    let early = me.parent().is_none() && (working || state.others_work(me.id));
    let mut waits = false;
    let posts = waiting(mail, live).skip_while(|(_, post)| held(live, post));
    let run = grouped(posts.filter(|(_, post)| {
        waits |= early && matches!(post.sender, Sender::Command(AgentCommand::Folder(_)));
        !waits || working && matches!(post.sender, Sender::Report { .. })
    }))
    .next();
    // A seed precedes a due booking, and so does a join served ahead of it.
    let seed = run
        .as_ref()
        .is_some_and(|run| matches!(run.first.1.sender, Sender::Seed(_)));
    let front = live
        .joins
        .front()
        .copied()
        .map(OfferedItem::Join)
        .or_else(|| run.map(|run| live.unit(run)));
    let queued = front.is_some();
    let due = (state.first_booked(live)).map(|(_, booked)| {
        booked
            .next_unix_ms
            .saturating_sub(unix_ms(Timestamp::now()))
    });
    let fire = due == Some(0);
    if let Some(front) = front
        && (seed || !fire)
        && !state.barred()
    {
        return if live.attached {
            Step::Offer(Box::new(front))
        } else {
            Step::Ended
        };
    }
    if fire {
        return Step::Fire;
    }
    // Nothing is queued behind a bar, and no helper is owed.
    let idle = !queued && !state.log.waits(me.id);
    // Schedules hold the job open of a returning agent that owes its answer.
    let scheduled = me.returns() && mail.answering().is_some() && !control.schedules().is_empty();
    let mut timeout = None;
    let mut wake_due = false;
    match (mail.job(), &me.reports_to) {
        // An exchange of exarch's own needs what any job does to open.
        (None, _) if !me.returns() && idle && !waits && live.attached && !state.barred() => {
            timeout = (live.wake).map(|at| at.saturating_duration_since(Instant::now()));
            wake_due = timeout.is_some_and(|left| left.is_zero());
        }
        (Some(job), _) if idle && !scheduled => {
            return Step::Settle {
                job,
                stopped: false,
            };
        }
        (
            None,
            &ReportsTo::Parent {
                idle: IdleLimit::After(limit),
                ..
            },
        ) if idle => {
            if let Some(since) = state.unused_since(live) {
                let remaining = limit.saturating_sub(since.elapsed());
                if remaining.is_zero() {
                    // What ran in its shell may be over: look before it ends.
                    return if live.background {
                        Step::Look
                    } else {
                        Step::Expire
                    };
                }
                timeout = Some(remaining);
            }
        }
        _ => {}
    }
    if let Some(owed) = owed {
        Step::Certify(owed)
    } else if live.look {
        Step::Look
    } else if wake_due {
        Step::Wake
    } else {
        let booked = due.map(|ms| Duration::from_millis(ms).min(WALL_CHECK));
        Step::Park([timeout, booked].into_iter().flatten().min())
    }
}

/// Whether an agent has a job, or something that may yet bring it one: one that is dismissed has
/// neither, whatever it has booked.
fn is_engaged(control: &ControlState) -> bool {
    let may_come = !control.schedules().is_empty() || control.listening().is_some();
    control.mail().job().is_some() || may_come && !control.mail().is_dismissed()
}

impl State {
    /// The booking of `live` that comes first; a blown fuse holds them back, as a dismissal does.
    pub(super) fn first_booked(&self, live: &LiveAgent) -> Option<(&str, &Schedule)> {
        let control = self.log.control(live.who.id)?;
        (control.schedules().iter())
            .filter(|_| !live.held && !control.mail().is_dismissed())
            .min_by_key(|(_, booked)| booked.next_unix_ms)
    }

    /// Since when nobody in the tree of `live` is engaged or has anything to take up; `None` while
    /// somebody is, or while an agent below it has anything in hand or a command running in the
    /// background.
    fn unused_since(&self, live: &LiveAgent) -> Option<Instant> {
        let tree = self.log.subtree(live.who.id).into_iter();
        tree.filter_map(|id| Some((self.log.control(id)?, self.live_agents.get(&id)?)))
            .try_fold(live.since, |latest, (control, one)| {
                let busy = is_engaged(control)
                    || waiting(control.mail(), one).next().is_some()
                    || one.who.id != live.who.id && (one.active || one.background);
                (!busy).then(|| latest.max(one.since).max(one.used))
            })
    }

    /// Check for current work, a next step, or a booked wakeup.
    pub(in crate::exarchate) fn is_busy(&self, live: &LiveAgent) -> bool {
        let engaged = (self.log.control(live.who.id)).is_some_and(is_engaged);
        live.active || engaged || !matches!(poll(self, &live.who, Some(live)), Step::Park(_))
    }
}

impl Exarchate {
    /// Since when the helper whose clock has run the longest has been unused, of those whose own
    /// shell runs nothing in the background.
    pub(crate) fn unused_longest(&self) -> Option<Instant> {
        let guard = self.lock().ok()?;
        let helpers = (guard.live_agents.values()).filter(|live| {
            !live.background && matches!(live.who.reports_to, ReportsTo::Parent { .. })
        });
        let longest = helpers.filter_map(|live| guard.unused_since(live)).min();
        drop(guard);
        longest
    }
}

impl Guard<'_> {
    /// Put down what the owner had in hand. Writes only what changes, so that
    /// parked owners do not wake each other for ever.
    fn put_down(&mut self, owner: AgentId) {
        if self
            .live_agents
            .get(&owner)
            .is_some_and(|live| live.active || live.in_hand.is_some())
        {
            let live = self.live_agents.get_mut(&owner).expect("read above");
            live.active = false;
            live.bars = false;
            live.in_hand = None;
        }
    }

    /// Mark `unit` in hand under a new scope, which is an exchange for an `input`.
    fn offer(&mut self, me: &AgentIdentity, unit: &OfferedItem, input: bool) -> Lease {
        let live = self
            .live_agents
            .get_mut(&me.id)
            .expect("a live owner has live state");
        live.offered_posts.extend(unit.posts());
        let lease = Lease::under(&me.home);
        let kind = if input {
            InHand::Exchange
        } else {
            InHand::Command
        };
        live.begin(kind(lease.node()));
        live.bars = matches!(unit, OfferedItem::Command(_, AgentCommand::Folder(_)));
        lease
    }
}

#[cfg(test)]
impl super::AgentAddress {
    /// How long the owner would park now, `MAX` if without limit; `None` where it has something
    /// to do.
    pub(super) fn park_for(&self) -> Option<Duration> {
        let guard = self.exarchate().lock().ok()?;
        match poll(&guard, self.who(), guard.live_agent(self.id()).ok()) {
            Step::Park(timeout) => Some(timeout.unwrap_or(Duration::MAX)),
            Step::Certify(line) => {
                drop(guard);
                self.exarchate().certify(line).ok()?;
                self.park_for()
            }
            _ => None,
        }
    }
}

impl AgentMailbox {
    /// Wait for what the owner does next; `last` is what a job pays after its last exchange.
    pub(crate) fn wait(&mut self, last: &Status<FOValue>) -> Next<'_> {
        let address = self.address();
        let me = &address.who;
        let exarchate = address.exarchate();
        let Ok(mut guard) = exarchate.lock() else {
            return Next::Ended;
        };
        guard.put_down(me.id);
        loop {
            match poll(&guard, me, guard.live_agent(me.id).ok()) {
                Step::Ended => return Next::Ended,
                Step::Offer(unit) => {
                    let input = matches!(*unit, OfferedItem::Input { .. });
                    let lease = guard.offer(me, &unit, input);
                    drop(guard);
                    let offered = OfferedItems {
                        mailbox: self,
                        units: VecDeque::from([*unit]),
                    };
                    return if input {
                        Next::Take {
                            offered,
                            exchange: lease,
                        }
                    } else {
                        Next::Command {
                            offered,
                            within: lease,
                        }
                    };
                }
                Step::Fire => {
                    if guard.fire_due(me.id, Timestamp::now()).is_err() {
                        return Next::Ended;
                    }
                }
                Step::Wake => return Next::Wake,
                Step::Look => return Next::Look,
                Step::EndShell => return Next::EndShell,
                Step::Settle { job, stopped } => {
                    let live = guard.live_agents.get_mut(&me.id).expect("polled");
                    live.since = Instant::now();
                    // A request that waits unread is the next job's debt.
                    let answers = me.returns()
                        && (guard.view(me)).is_ok_and(|view| view.mail().answering().is_some());
                    let written = if answers {
                        let status = if stopped {
                            Status::Stopped
                        } else {
                            last.clone()
                        };
                        let line = guard.pay(me, status, Some((job, stopped)), Vec::new(), None);
                        drop(guard);
                        line.and_then(|line| exarchate.certify(line))
                    } else {
                        let settled = LocalRow::Control(LocalControl::JobSettled { job, stopped });
                        (guard.local(me.id, NonEmpty::one(settled), None, None)).map(drop)
                    };
                    return written.map_or(Next::Ended, |()| Next::Settled);
                }
                Step::Expire => {
                    if let Ok(closed) = guard.write_close(address, Cause::Ended) {
                        drop(guard);
                        // A failed certification has ended the exarchate.
                        let _ =
                            address.finish(Point::CloseCommitted, closed, CancelCause::TimedOut);
                    }
                    return Next::Ended;
                }
                Step::Certify(line) => {
                    drop(guard);
                    if exarchate.certify(line).is_err() {
                        return Next::Ended;
                    }
                    let Ok(again) = exarchate.lock() else {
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

    /// As the owner quiesces: when [`Next::Wake`] is to end that, if nothing else has, and
    /// whether its shell runs anything in the background. A dismissal it never ends.
    pub(crate) fn quiesced_with(&self, wake: Option<Instant>, background: bool) {
        let Ok(mut guard) = self.exarchate().lock() else {
            return;
        };
        let dismissed = guard.is_dismissed(self.id());
        if let Some(live) = guard.live_agents.get_mut(&self.id()) {
            live.wake = wake.filter(|_| !dismissed);
            live.look = false;
            // What ran until now held the clock until now.
            if std::mem::replace(&mut live.background, background) || background {
                live.used = Instant::now();
            }
        }
    }

    /// Open a job and an exchange of exarch's own with `rows`, which ends for
    /// whoever comes; `None` if the quiescence has ended otherwise, or may not end yet.
    pub(crate) fn open_own(
        &self,
        rows: NonEmpty<LocalTranscript>,
        context: &mut Context,
    ) -> Result<Option<Lease>, Unavailable> {
        let me = &self.address().who;
        let mut guard = self.exarchate().lock()?;
        if !matches!(poll(&guard, me, guard.live_agent(me.id).ok()), Step::Wake) {
            return Ok(None);
        }
        let opened = NonEmpty::one(LocalControl::JobOpened);
        let rows = rows_of(opened, rows.map(Authored::from));
        let _ = guard.local(me.id, rows, Some(context), None)?;
        let exchange = Lease::under(&me.home);
        let live = guard.live_agent_mut(me.id)?;
        live.begin(InHand::Exchange(exchange.node()));
        live.yields = true;
        drop(guard);
        Ok(Some(exchange))
    }

    /// Fire what is due, then offer every waiting item that does not rewrite the context.
    pub(crate) fn drain(&mut self) -> Result<OfferedItems<'_>, Unavailable> {
        let address = self.address();
        let id = address.id();
        let mut guard = address.exarchate().lock()?;
        guard.fire_due(id, Timestamp::now())?;
        let attached = guard.live_agent(id).is_ok_and(|live| live.attached);
        let units = if attached {
            guard.offer_prefix(id)
        } else {
            VecDeque::new()
        };
        drop(guard);
        Ok(OfferedItems {
            mailbox: self,
            units,
        })
    }
}
