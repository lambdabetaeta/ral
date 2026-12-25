//! One agent's operations on itself and on what it spawned: each locks once.

use super::super::run::Guard;
use super::super::seam::rows_of;
use super::super::{ScheduleId, surface_notice};
use super::{Admission, AgentAddress, AgentMailbox, Answers, Command, Extra, Gate, Refused};
use crate::card::Card;
use crate::record::{
    AgentId, Authored, FarEngine, Forensic, JobId, LocalControl, LocalPost, LocalRow, LocalSender,
    NonEmpty, PostId, Presentation, Schedule, ScheduleOrigin, Sender, Unavailable, grouped, joined,
};
use ral_core::shell::runtime::{Done, DoneEvent};
use std::collections::BTreeMap;

#[derive(Debug)]
pub(crate) enum ScheduleBookError {
    /// A live schedule bears the label.
    Duplicate,
    Unavailable(Unavailable),
}

impl From<Unavailable> for ScheduleBookError {
    fn from(why: Unavailable) -> Self {
        Self::Unavailable(why)
    }
}

/// What a stop of a descendant found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StopAttempt {
    Stopped,
    AtRest,
    Ended,
}

/// The bytes of surface posts that may wait to be read; past them only endings are kept.
const UNREAD_SURFACE: usize = 64 * 1024 * 1024;

/// What a post weighs beyond its rows, however little it says.
const POST_WEIGHT: usize = 1024;

const DROPPED: &str = "[EXARCH // Your shell's workers have surfaced more than 64 MiB that you have \
    not read. Until you have, the rest is dropped, though you still hear when a worker finishes.]";

fn weight(value: &impl serde::Serialize) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len())
}

/// What is kept of each of an ending's strings past [`UNREAD_SURFACE`].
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
fn line(control: LocalControl, tail: Vec<Presentation>) -> NonEmpty<LocalRow> {
    rows_of(NonEmpty::one(control), tail.into_iter().map(Authored::from))
}

impl Guard<'_> {
    fn surface_post(
        &mut self,
        owner: AgentId,
        text: String,
        tail: Vec<Presentation>,
        done: Option<DoneEvent>,
        size: Option<usize>,
    ) {
        let post = LocalPost {
            sender: LocalSender::Surface,
            text,
        };
        let rows = line(LocalControl::Posted(post), tail);
        // A refused write has already told the run why.
        if let Ok(commit) = self.local(owner, rows, None, done.map(Extra::Done))
            && let Ok(desk) = self.desk_mut(owner)
        {
            let _ = desk.surfaced.insert(PostId::of(&commit), size);
        }
    }

    /// The texts of the born `agent`'s pending human runs, lent ones too, and
    /// the row that withdraws them.
    pub(in crate::bus) fn withdrawal(&self, agent: AgentId) -> (Vec<String>, Option<LocalControl>) {
        let mail = self.log.control(agent).expect("a born agent").mail();
        let runs: Vec<_> = grouped(mail.pending())
            .filter(|run| matches!(run.first.1.sender, Sender::Human { .. }))
            .collect();
        let texts = runs
            .iter()
            .map(|run| joined(run.iter().map(|&(_, post)| post)))
            .collect();
        let posts = NonEmpty::collect(runs.iter().flatten().map(|(id, _)| *id));
        (texts, posts.map(|posts| LocalControl::Withdrawn { posts }))
    }

    /// Withdraw the pending human runs: their texts and the line.
    fn recall(&mut self, agent: AgentId) -> Result<(Vec<String>, Option<u64>), Unavailable> {
        let (texts, withdrawn) = self.withdrawal(agent);
        let written = withdrawn
            .map(|row| self.local(agent, line(row, Vec::new()), None, None))
            .transpose()?
            .map(|commit| commit.number());
        Ok((texts, written))
    }

    /// Whether `job`, or whichever job is open when `None`, can be stopped.
    pub(in crate::bus) fn stoppable(&self, agent: AgentId, job: Option<JobId>) -> bool {
        self.desk(agent).is_ok()
            && self
                .job(agent)
                .is_some_and(|open| job.is_none_or(|job| job == open))
    }

    pub(in crate::bus) fn interrupt(&mut self, agent: AgentId) {
        if let Some(desk) = self.desks.get_mut(&agent) {
            desk.interrupt();
        }
    }
}

impl Command {
    /// The post that queues this command, and what the post cannot say.
    pub(in crate::bus) fn post(self) -> (LocalPost, Extra) {
        let post = LocalPost {
            sender: LocalSender::Command(self.verb()),
            text: self.to_string(),
        };
        (post, Extra::Command(self))
    }
}

impl AgentAddress {
    /// Post `post`, with its `extra`, and return once it is durable.
    fn queue_external(&self, post: LocalPost, extra: Option<Extra>) -> Result<PostId, Refused> {
        let commit = {
            let mut guard = self.run().lock()?;
            let _ = guard.desk(self.id())?;
            let posted = line(LocalControl::Posted(post), Vec::new());
            guard.local(self.id(), posted, None, extra)?
        };
        crate::crash::hit(crate::crash::Point::PostCommitted);
        self.run()
            .certify(commit.number())
            .map_err(Refused::Unsynced)?;
        Ok(PostId::of(&commit))
    }

    pub(crate) fn command(&self, command: Command) -> Result<PostId, Refused> {
        let (post, extra) = command.post();
        self.queue_external(post, Some(extra))
    }

    pub(crate) fn steer(&self, text: String, preface: Option<String>) -> Result<PostId, Refused> {
        let sender = LocalSender::Human { preface };
        self.queue_external(LocalPost { sender, text }, None)
    }

    /// Commits `[Posted] + tail` iff the agent is live and `generation` current. Past
    /// [`UNREAD_SURFACE`] a delivery keeps only the worker's ending it has, [`brief`].
    pub(crate) fn post_surface(
        &self,
        generation: u64,
        mut done: Option<DoneEvent>,
        mut tail: Vec<Presentation>,
    ) {
        let ending = |done: Option<&DoneEvent>| {
            let words = done.map_or(0, |done| weight(&done.clone().to_surface()));
            POST_WEIGHT.saturating_add(words)
        };
        let mut size = ending(done.as_ref()).saturating_add(weight(&tail));
        let Ok(mut guard) = self.run().lock() else {
            return;
        };
        let Ok(desk) = guard.desk(self.id()) else {
            return;
        };
        if desk.generation != generation {
            return;
        }
        let unread = (desk.surfaced.values().flatten()).fold(0, |a: usize, &b| a.saturating_add(b));
        let told = desk.surfaced.values().any(Option::is_none);
        // Where nothing waits, a delivery of any size fits.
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

    pub(crate) fn recall(&self) -> Result<Vec<String>, Unavailable> {
        let (texts, written) = {
            let mut guard = self.run().lock()?;
            match guard.living(self.id())? {
                Some(_) => guard.recall(self.id())?,
                None => (Vec::new(), None),
            }
        };
        if let Some(line) = written {
            self.run().certify(line)?;
        }
        Ok(texts)
    }

    /// Ring the label's timer for the owner to fire.
    pub(crate) fn ring(&self, label: String, id: ScheduleId) {
        let Ok(mut guard) = self.run().lock() else {
            return;
        };
        let Ok(desk) = guard.desk_mut(self.id()) else {
            return;
        };
        let rung = desk.rung.entry(label).or_insert(id);
        if rung.get() < id.get() {
            *rung = id;
        }
    }

    /// Tell the owner a helper's thread has ended.
    pub(crate) fn queue_join(&self, helper: crate::record::AgentId) {
        let Ok(mut guard) = self.run().lock() else {
            return;
        };
        let Ok(desk) = guard.desk_mut(self.id()) else {
            return;
        };
        desk.joins.push_back(helper);
        desk.waiting_for_input = false;
    }

    pub(crate) fn stop_current(&self) -> bool {
        let Ok(mut guard) = self.run().lock() else {
            return false;
        };
        let stopped = guard.stoppable(self.id(), None);
        if stopped {
            guard.interrupt(self.id());
        }
        stopped
    }

    /// Stop `job` and take back what was queued for it; `None` if it is not open.
    pub(crate) fn stop(&self, job: JobId) -> Result<Option<Vec<String>>, Unavailable> {
        let (texts, written) = {
            let mut guard = self.run().lock()?;
            guard.health()?;
            if !guard.stoppable(self.id(), Some(job)) {
                return Ok(None);
            }
            guard.interrupt(self.id());
            guard.recall(self.id())?
        };
        if let Some(line) = written {
            self.run().certify(line)?;
        }
        Ok(Some(texts))
    }

    /// Record what the host has to tell the agent.
    pub(crate) fn brief(&self, brief: String) -> Result<(), Unavailable> {
        let mut guard = self.run().lock()?;
        let _ = guard.desk(self.id())?;
        let row = line(LocalControl::Briefed { brief }, Vec::new());
        guard.local(self.id(), row, None, None).map(drop)
    }

    /// Open a gated root's gate for one job; `false` once it has ended.
    pub(crate) fn release(&self) -> bool {
        let Ok(mut guard) = self.run().lock() else {
            return false;
        };
        if guard.desk(self.id()).is_err() {
            return false;
        }
        if matches!(
            self.who.answers,
            Answers::Human {
                admission: Admission::Gated,
                ..
            }
        ) && guard.job(self.id()).is_none()
            && let Ok(desk) = guard.desk_mut(self.id())
        {
            desk.released = true;
        }
        true
    }

    /// Withdraws a gated root's unused release; `None` once it has ended.
    pub(crate) fn revoke(&self) -> Option<Gate> {
        let mut guard = self.run().lock().ok()?;
        let desk = guard.desk(self.id()).ok()?;
        let gate = if desk.exchange.is_some() || guard.job(self.id()).is_some() {
            Gate::Busy
        } else if desk.released {
            guard.desks.get_mut(&self.id())?.released = false;
            Gate::Revoked
        } else {
            Gate::Shut
        };
        drop(guard);
        Some(gate)
    }
}

impl AgentMailbox {
    pub(crate) fn take_rung(&self) -> Result<BTreeMap<String, ScheduleId>, Unavailable> {
        let mut guard = self.run().lock()?;
        if guard
            .desks
            .get(&self.id())
            .is_none_or(|desk| desk.rung.is_empty())
        {
            return Ok(BTreeMap::new());
        }
        let desk = guard.desks.get_mut(&self.id()).expect("read above");
        let rung = std::mem::take(&mut desk.rung);
        drop(guard);
        Ok(rung)
    }

    /// Stop `target`'s current exchange, recording `rows` as this agent's in the
    /// same critical section; `rows` must not call back into the bus.
    pub(crate) fn stop_descendant(
        &self,
        target: &AgentAddress,
        rows: impl FnOnce(StopAttempt) -> Vec<Presentation>,
    ) -> Result<StopAttempt, Unavailable> {
        let mut guard = self.run().lock()?;
        let attempt = match guard.living(target.id())? {
            Some(_) if guard.stoppable(target.id(), None) => StopAttempt::Stopped,
            Some(_) => StopAttempt::AtRest,
            None => StopAttempt::Ended,
        };
        if let Some(shown) = NonEmpty::collect(rows(attempt)) {
            let shown = shown.map(|row| LocalRow::Authored(row.into()));
            let _ = guard.local(self.id(), shown, None, None)?;
        }
        if attempt == StopAttempt::Stopped {
            guard.interrupt(target.id());
        }
        drop(guard);
        Ok(attempt)
    }

    /// Certify that the agent's shell is now `engine`.
    pub(crate) fn engine_made(&self, engine: FarEngine) -> Result<(), Unavailable> {
        let mut guard = self.run().lock()?;
        let _ = guard.desk(self.id())?;
        let made = line(LocalControl::EngineMade(engine), Vec::new());
        let commit = guard.local(self.id(), made, None, None)?;
        drop(guard);
        self.run().certify(commit.number())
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
        let _ = guard.desk(self.id())?;
        let _ = guard.local(self.id(), line(narrowed, Vec::new()), None, None)?;
        drop(guard);
        Ok(true)
    }

    /// Book `schedule` under `label`, returning the booking. Only a provider
    /// reset replaces a live one, keeping its count of fires.
    pub(crate) fn schedule(
        &self,
        label: &str,
        mut schedule: Schedule,
        tail: Vec<Presentation>,
    ) -> Result<u64, ScheduleBookError> {
        let mut guard = self.run().lock()?;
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
        let _ = guard.desk(self.id())?;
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
    pub(crate) fn unschedule(
        &self,
        label: &str,
        tail: Vec<Presentation>,
    ) -> Result<bool, Unavailable> {
        let mut guard = self.run().lock()?;
        if guard.view(&self.who)?.schedules().get(label).is_none() {
            return Ok(false);
        }
        let _ = guard.desk(self.id())?;
        let removed = LocalControl::Unscheduled {
            label: label.to_string(),
        };
        let _ = guard.local(self.id(), line(removed, tail), None, None)?;
        drop(guard);
        Ok(true)
    }

    /// Set the slot `key` to `card`, or empty it.
    pub(crate) fn pin(
        &self,
        key: &str,
        card: Option<Card>,
        tail: Vec<Presentation>,
    ) -> Result<(), Unavailable> {
        let mut guard = self.run().lock()?;
        let _ = guard.desk(self.id())?;
        let pinned = LocalControl::Pinned {
            key: key.to_string(),
            card,
        };
        let _ = guard.local(self.id(), line(pinned, tail), None, None)?;
        drop(guard);
        Ok(())
    }

    /// Fire the due `booking` of `label` at `now`, to recur at `next`; `false`
    /// if the booking is no longer current or not yet due.
    pub(crate) fn fire_schedule(
        &self,
        label: &str,
        booking: u64,
        now: u64,
        next: Option<u64>,
        text: String,
    ) -> Result<bool, Unavailable> {
        let mut guard = self.run().lock()?;
        let _ = guard.desk(self.id())?;
        let schedules = guard.view(&self.who)?.schedules();
        if schedules.booked(label) != Some(booking)
            || schedules
                .get(label)
                .is_none_or(|schedule| schedule.next_unix_ms > now)
        {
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
        selected: crate::provider::Selected,
    ) -> Result<(), Unavailable> {
        let mut guard = self.run().lock()?;
        let changed = LocalControl::ModelChanged { selected };
        let _ = guard.local(self.id(), line(changed, Vec::new()), None, None)?;
        drop(guard);
        Ok(())
    }
}
