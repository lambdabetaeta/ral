//! One agent's operations on itself and on what it spawned: each locks once.

use super::super::emitter::rows_of;
use super::super::live_agent::InHand;
use super::super::run::Guard;
use super::super::{ScheduleId, surface_notice};
use super::{Actor, AgentAddress, AgentMailbox, PostDetail};
use crate::record::{
    AgentId, Authored, Brief, Forensic, LocalControl, LocalPost, LocalRow, LocalSender, NonEmpty,
    PostId, RemoteEngine, Schedule, ScheduleOrigin, Sender, SideRow, Unavailable,
};
use ral_core::data::datum::Datum as _;
use ral_core::process::{CancelCause, Cancellation, Scope};
use ral_core::shell::runtime::{Done, DoneEvent};
use std::collections::BTreeMap;

#[derive(Debug)]
pub(crate) enum ScheduleBookError {
    /// A live schedule bears the label.
    Duplicate,
    /// The work that asked for it is over.
    Over(Cancellation),
    Unavailable(Unavailable),
}

impl From<Unavailable> for ScheduleBookError {
    fn from(why: Unavailable) -> Self {
        Self::Unavailable(why)
    }
}

/// The result of trying to stop a descendant's job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StopAttempt {
    Stopped,
    AtRest,
    Ended,
}

/// The bytes of surface posts that may wait to be read; past them only endings are kept.
pub(super) const UNREAD_SURFACE: usize = if cfg!(test) { 1 << 20 } else { 64 << 20 };

/// Each post counts this many bytes in addition to its rows.
const POST_WEIGHT: usize = 1024;

const DROPPED: &str = "[EXARCH // Your shell's workers have surfaced more than 64 MiB that you have \
    not read. Until you have, the rest is dropped, though you still hear when a worker finishes.]";

fn weight(value: &impl serde::Serialize) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len())
}

/// Over [`UNREAD_SURFACE`], keep at most this many bytes of each ending string.
const ENDING_WORDS: usize = 1024;

/// An ending with its strings, which the engine chose, cut short.
fn brief(mut done: DoneEvent) -> DoneEvent {
    let head = |words: &str| words[..words.floor_char_boundary(ENDING_WORDS)].to_owned();
    let cut = |words: &mut String| *words = head(words);
    cut(&mut done.title);
    match &mut done.outcome {
        Done::Err(error) => {
            cut(&mut error.frame);
            cut(&mut error.message);
            error.site.script = head(&error.site.script).into();
        }
        Done::Panic(text) => cut(text),
        Done::Ok(()) | Done::Exited(_) | Done::Stopped(_) => {}
    }
    done
}

/// One control row and what is shown with it, as a line's rows.
fn line(control: LocalControl, tail: Vec<SideRow>) -> NonEmpty<LocalRow> {
    rows_of(NonEmpty::one(control), tail.into_iter().map(Authored::from))
}

impl Guard<'_> {
    fn surface_post(
        &mut self,
        owner: AgentId,
        text: String,
        tail: Vec<SideRow>,
        done: Option<DoneEvent>,
        size: Option<usize>,
    ) {
        let post = LocalPost {
            sender: LocalSender::Surface,
            text,
            pictures: Vec::new(),
        };
        let rows = line(LocalControl::Posted(post), tail);
        // A refused write has already told the run why.
        if let Ok(commit) = self.local(owner, rows, None, done.map(PostDetail::Done))
            && let Ok(live) = self.live_agent_mut(owner)
        {
            let _ = live.surfaced.insert(PostId::of(&commit), size);
        }
    }

    /// The row that withdraws the born `agent`'s pending human posts, offered ones too.
    pub(in crate::bus) fn withdrawal(&self, agent: AgentId) -> Option<LocalControl> {
        let mail = self.log.control(agent).expect("a born agent").mail();
        let human = mail
            .pending()
            .filter(|(_, post)| matches!(post.sender, Sender::Human));
        let posts = NonEmpty::collect(human.map(|(id, _)| id));
        posts.map(|posts| LocalControl::Withdrawn { posts })
    }

    /// Whether there is something of `agent`'s to stop: a command in hand, which only the person
    /// stops, or else a job.
    pub(in crate::bus) fn stoppable(&self, agent: AgentId, by_person: bool) -> bool {
        (self.live_agent(agent)).is_ok_and(|live| match live.in_hand {
            Some(InHand::Command(_)) => by_person,
            Some(InHand::Exchange(_)) | None => self.job(agent).is_some(),
        })
    }

    /// Strike what `agent` has in hand: the row that says so, to be written next under this lock.
    /// The strike does not wait for a slow disk.
    pub(in crate::bus) fn strike(&self, agent: AgentId) -> LocalControl {
        if let Ok(live) = self.live_agent(agent)
            && let Some(InHand::Exchange(scope) | InHand::Command(scope)) = &live.in_hand
        {
            scope.cancel(CancelCause::Interrupted);
        }
        LocalControl::Stopped
    }

    /// Stop `agent`, if it has something to stop.
    pub(in crate::bus) fn stop(
        &mut self,
        agent: AgentId,
        by_person: bool,
    ) -> Result<bool, Unavailable> {
        let stoppable = self.stoppable(agent, by_person);
        if stoppable {
            let _ = self.local(agent, line(self.strike(agent), Vec::new()), None, None)?;
        }
        Ok(stoppable)
    }
}

impl AgentAddress {
    /// Commits `[Posted] + tail` iff the agent is live and `generation` current. Past
    /// [`UNREAD_SURFACE`] a delivery keeps only the worker's ending it has, [`brief`].
    pub(crate) fn post_surface(
        &self,
        generation: u64,
        mut done: Option<DoneEvent>,
        mut tail: Vec<SideRow>,
    ) {
        let ending = |done: Option<&DoneEvent>| {
            let words = done.map_or(0, |done| weight(&done.clone().encode()));
            POST_WEIGHT.saturating_add(words)
        };
        let mut size = ending(done.as_ref()).saturating_add(weight(&tail));
        let Ok(mut guard) = self.run().lock() else {
            return;
        };
        let Ok(live) = guard.live_agent(self.id()) else {
            return;
        };
        if live.generation != generation {
            return;
        }
        let unread = (live.surfaced.values().flatten()).fold(0, |a: usize, &b| a.saturating_add(b));
        let told = live.surfaced.values().any(Option::is_none);
        // With nothing unread, a delivery of any size is kept.
        if unread > 0 && unread.saturating_add(size) > UNREAD_SURFACE {
            if !told {
                let shown = Forensic::SystemNote {
                    text: DROPPED.into(),
                };
                guard.surface_post(self.id(), DROPPED.into(), vec![shown.into()], None, None);
            }
            done = done.map(brief);
            if done.is_none() {
                return;
            }
            tail.clear();
            size = ending(done.as_ref());
        }
        let text = surface_notice(done.as_ref());
        guard.surface_post(self.id(), text, tail, done, Some(size));
    }

    /// Ring the label's timer for the owner to fire.
    pub(crate) fn ring(&self, label: String, id: ScheduleId) {
        let Ok(mut guard) = self.run().lock() else {
            return;
        };
        let Ok(live) = guard.live_agent_mut(self.id()) else {
            return;
        };
        let fired = live.fired.entry(label).or_insert(id);
        if fired.get() < id.get() {
            *fired = id;
        }
    }

    /// Whether its server's last post is yet to be read; `None` once this agent does not listen.
    pub(crate) fn unread(&self) -> Option<bool> {
        self.inspect(|view| {
            let _ = view.listening().filter(|_| view.is_live())?;
            Some(view.mail().heard().is_some())
        })
        .ok()?
    }

    /// Give this agent `text`, moving its cursor in the same line; without one it listens no more.
    pub(crate) fn hear(&self, text: String, cursor: Option<String>) -> Result<(), Unavailable> {
        let mut guard = self.run().lock()?;
        let _ = guard.live_agent(self.id())?;
        let control = guard.log.control(self.id());
        if control.is_none_or(|control| control.listening().is_none()) {
            return Err(Unavailable::Ended);
        }
        let sender = LocalSender::Server { cursor };
        let posted = LocalControl::Posted(LocalPost {
            sender,
            text,
            pictures: Vec::new(),
        });
        let rows = NonEmpty::one(LocalRow::Control(posted));
        guard.local(self.id(), rows, None, None).map(drop)
    }

    /// Say whether this agent's fuse is blown; `true` as it blows.
    pub(crate) fn hold(&self, held: bool) -> bool {
        self.run().lock().is_ok_and(|mut guard| {
            let live = guard.live_agent_mut(self.id());
            live.is_ok_and(|live| !std::mem::replace(&mut live.held, held) && held)
        })
    }

    /// Tell the owner a helper's thread has ended.
    pub(crate) fn queue_join(&self, helper: crate::record::AgentId) {
        let Ok(mut guard) = self.run().lock() else {
            return;
        };
        let Ok(live) = guard.live_agent_mut(self.id()) else {
            return;
        };
        live.joins.push_back(helper);
    }

    pub(crate) fn stop_current(&self) -> bool {
        (self.run().lock())
            .and_then(|mut guard| guard.stop(self.id(), true))
            .unwrap_or(false)
    }
}

impl AgentMailbox {
    pub(crate) fn take_fired(&self) -> Result<BTreeMap<String, ScheduleId>, Unavailable> {
        let mut guard = self.run().lock()?;
        if guard
            .live_agents
            .get(&self.id())
            .is_none_or(|live| live.held || live.fired.is_empty())
        {
            return Ok(BTreeMap::new());
        }
        let live = guard.live_agents.get_mut(&self.id()).expect("read above");
        let fired = std::mem::take(&mut live.fired);
        drop(guard);
        Ok(fired)
    }

    /// Answer the change of folders `post`, certified.
    pub(crate) fn briefed(&self, post: PostId, brief: Brief) -> Result<(), Unavailable> {
        let mut guard = self.run().lock()?;
        let rows = NonEmpty {
            first: LocalControl::Taken {
                posts: NonEmpty::one(post),
            },
            rest: vec![LocalControl::Briefed(brief)],
        };
        let commit = guard.local(self.id(), rows.map(LocalRow::Control), None, None)?;
        drop(guard);
        self.run().certify(commit.number())
    }
}

impl Actor {
    /// Stop `target`'s current exchange, recording `row` as this agent's in the
    /// same critical section; `row` must not call back into the bus.
    pub(crate) fn stop_descendant(
        &self,
        target: &AgentAddress,
        row: impl FnOnce(StopAttempt) -> SideRow,
    ) -> Result<StopAttempt, Unavailable> {
        let mut guard = self.run().lock()?;
        let _ = self.stands(&guard)?;
        let attempt = match guard.living(target.id())? {
            Some(_) if guard.stoppable(target.id(), false) => StopAttempt::Stopped,
            Some(_) => StopAttempt::AtRest,
            None => StopAttempt::Ended,
        };
        let shown = NonEmpty::one(LocalRow::Authored(row(attempt).into()));
        let _ = guard.local(self.id(), shown, None, None)?;
        if attempt == StopAttempt::Stopped {
            let _ = guard.stop(target.id(), false)?;
        }
        drop(guard);
        Ok(attempt)
    }
}

impl AgentMailbox {
    /// Certify that the agent's shell is now `engine`.
    pub(crate) fn engine_made(&self, engine: RemoteEngine) -> Result<(), Unavailable> {
        let made = self.control(LocalControl::EngineMade(engine), Vec::new())?;
        self.run().certify(made)
    }

    /// Record the provider's smaller window for `model`, where it is smaller.
    pub(crate) fn narrow_window(&self, model: &str, limit: u64) -> Result<bool, Unavailable> {
        let mut guard = self.run().lock()?;
        if !guard.view(&self.who)?.model().narrows(model, limit) {
            return Ok(false);
        }
        let narrowed = LocalControl::WindowNarrowed {
            model: model.to_string(),
            context_window: limit,
        };
        let _ = guard.live_agent(self.id())?;
        let _ = guard.local(self.id(), line(narrowed, Vec::new()), None, None)?;
        drop(guard);
        Ok(true)
    }

    /// Book `schedule` under `label` while `within` stands, returning the booking. Only a
    /// provider reset replaces a live one, keeping its count of fires.
    pub(crate) fn schedule(
        &self,
        label: &str,
        mut schedule: Schedule,
        tail: Vec<SideRow>,
        within: &Scope,
    ) -> Result<u64, ScheduleBookError> {
        let mut guard = self.run().lock()?;
        // A Stop strikes under this lock: it is before the booking or after it.
        within.poll().map_err(ScheduleBookError::Over)?;
        schedule.fires = match guard.view(&self.who)?.schedules().get(label) {
            None => 0,
            Some(current)
                if current.origin == ScheduleOrigin::ProviderReset
                    && schedule.origin == ScheduleOrigin::ProviderReset =>
            {
                current.fires
            }
            Some(_) => return Err(ScheduleBookError::Duplicate),
        };
        let _ = guard.live_agent(self.id())?;
        let booked = LocalControl::Scheduled {
            label: label.to_string(),
            schedule,
        };
        let _ = guard.local(self.id(), line(booked, tail), None, None)?;
        let booking = guard.view(&self.who)?.schedules().booked(label);
        drop(guard);
        Ok(booking.expect("the committed schedule has a booking"))
    }

    /// Whether a schedule was under `label`, and is no longer.
    pub(crate) fn unschedule(&self, label: &str, tail: Vec<SideRow>) -> Result<bool, Unavailable> {
        let mut guard = self.run().lock()?;
        if guard.view(&self.who)?.schedules().get(label).is_none() {
            return Ok(false);
        }
        let _ = guard.live_agent(self.id())?;
        let removed = LocalControl::Unscheduled {
            label: label.to_string(),
        };
        let _ = guard.local(self.id(), line(removed, tail), None, None)?;
        drop(guard);
        Ok(true)
    }

    /// Write `control` and `tail` as one line: its number.
    pub(crate) fn control(
        &self,
        control: LocalControl,
        tail: Vec<SideRow>,
    ) -> Result<u64, Unavailable> {
        let mut guard = self.run().lock()?;
        let _ = guard.live_agent(self.id())?;
        let commit = guard.local(self.id(), line(control, tail), None, None)?;
        drop(guard);
        Ok(commit.number())
    }

    /// Fire `booking` of `label` at `now`, to recur at `next`; `false` if it is no longer the
    /// current one. The agent is woken with any `text`.
    pub(crate) fn fire_schedule(
        &self,
        label: &str,
        booking: u64,
        now: u64,
        next: Option<u64>,
        text: String,
    ) -> Result<bool, Unavailable> {
        let mut guard = self.run().lock()?;
        let _ = guard.live_agent(self.id())?;
        if guard.view(&self.who)?.schedules().booked(label) != Some(booking) {
            return Ok(false);
        }
        let agent = self.id();
        let _ = guard.decide(agent, None, None, now, |pre| {
            pre.fire(agent, label, next, text)
        })?;
        drop(guard);
        Ok(true)
    }
}

#[cfg(test)]
impl AgentAddress {
    pub(crate) fn set_model_for_test(
        &self,
        selected: crate::provider::ModelSelection,
    ) -> Result<(), Unavailable> {
        let mut guard = self.run().lock()?;
        let changed = LocalControl::ModelChanged { selected };
        let _ = guard.local(self.id(), line(changed, Vec::new()), None, None)?;
        drop(guard);
        Ok(())
    }
}
