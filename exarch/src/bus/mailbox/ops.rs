//! One agent's operations on itself and on what it spawned: each locks once.

use super::super::desk::Queued;
use super::super::run::Guard;
use super::super::seam::rows_of;
use super::super::{ScheduleId, surface_notice};
use super::queue::{Group, joined, pending};
use super::{
    Admission, AgentAddress, Command, Ended, Gate, Input, RebindMode, RebindOutcome, RebindRequest,
    Refused,
};
use crate::record::{
    Authored, JobId, LocalControl, LocalPost, LocalRow, LocalSender, NonEmpty, PostId,
    Presentation, Schedule, ScheduleOrigin, Unavailable,
};
use ral_core::authority::policy::GrantStack;
use ral_core::path::CwdPath;
use ral_core::shell::runtime::DoneEvent;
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

/// One control row and what is shown with it, as a line's rows.
fn line(control: LocalControl, tail: Vec<Presentation>) -> NonEmpty<LocalRow> {
    rows_of(NonEmpty::one(control), tail.into_iter().map(Authored::from))
}

impl Guard<'_> {
    /// Withdraw the pending human runs, lent ones too: their texts and the line.
    fn recall(&mut self, owner: &AgentAddress) -> Result<(Vec<String>, Option<u64>), Unavailable> {
        let mail = self.view(&owner.0)?.control.mail();
        let runs: Vec<_> = pending(mail)
            .filter_map(|group| match group {
                Group::Run(run) => Some(run),
                Group::One(_) => None,
            })
            .collect();
        let texts = runs.iter().map(joined).collect();
        let posts = NonEmpty::collect(runs.iter().flatten().map(|(id, _)| *id));
        let written = posts
            .map(|posts| {
                let withdrawn = line(LocalControl::Withdrawn { posts }, Vec::new());
                self.local(owner.id(), withdrawn, None, None)
            })
            .transpose()?
            .map(|commit| commit.number());
        Ok((texts, written))
    }

    /// Whether `job`, or whichever job is open when `None`, can be stopped.
    fn stoppable(&self, target: &AgentAddress, job: Option<JobId>) -> bool {
        self.owner(target.id(), target.scope_node()).is_ok()
            && self
                .log
                .control(target.id())
                .and_then(|control| control.mail().job())
                .is_some_and(|open| job.is_none_or(|job| job == open))
    }

    fn interrupt(&mut self, target: &AgentAddress) {
        if let Some(desk) = self.desks.get_mut(&target.id()) {
            desk.interrupt();
        }
    }
}

impl AgentAddress {
    /// Post `post`, carrying `item`, and return once it is durable.
    fn queue_external(&self, post: LocalPost, item: Queued) -> Result<PostId, Refused> {
        let commit = {
            let mut guard = self.run().lock()?;
            let _ = guard.owner(self.id(), self.scope_node())?;
            let posted = line(LocalControl::Posted(post), Vec::new());
            guard.local(self.id(), posted, None, Some(item))?
        };
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::PostCommitted);
        self.run()
            .certify(commit.number())
            .map_err(Refused::Unsynced)?;
        Ok(PostId::of(&commit))
    }

    pub(crate) fn command(&self, command: Command) -> Result<PostId, Refused> {
        let post = LocalPost {
            sender: LocalSender::Command(command.verb()),
            text: command.to_string(),
        };
        self.queue_external(post, Queued::Command(command))
    }

    pub(crate) fn steer(&self, text: String, preface: Option<String>) -> Result<PostId, Refused> {
        let post = LocalPost {
            sender: LocalSender::Human {
                preface: preface.clone(),
            },
            text: text.clone(),
        };
        self.queue_external(post, Queued::Input(Input::Human { text, preface }))
    }

    /// Commits `[Posted] + tail` iff the agent is live and `generation` current.
    pub(crate) fn post_surface(
        &self,
        generation: u64,
        done: Option<DoneEvent>,
        tail: Vec<Presentation>,
    ) {
        let Ok(mut guard) = self.run().lock() else {
            return;
        };
        if guard
            .owner(self.id(), self.scope_node())
            .is_ok_and(|desk| desk.generation == generation)
        {
            let post = LocalPost {
                sender: LocalSender::Surface,
                text: surface_notice(done.as_ref()),
            };
            // A refused write has already told the run why.
            let _ = guard.local(
                self.id(),
                line(LocalControl::Posted(post), tail),
                None,
                Some(Queued::Input(Input::Surface { done })),
            );
        }
    }

    pub(crate) fn recall(&self) -> Result<Vec<String>, Unavailable> {
        let (texts, written) = {
            let mut guard = self.run().lock()?;
            match guard.live(self.id(), self.scope_node()) {
                Ok(()) => guard.recall(self)?,
                Err(Unavailable::Ended) => (Vec::new(), None),
                Err(failure) => return Err(failure),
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
        if guard.owner(self.id(), self.scope_node()).is_err() {
            return;
        }
        let desk = guard.desks.get_mut(&self.id()).expect("a live owner");
        let rung = desk.rung.entry(label).or_insert(id);
        if rung.get() < id.get() {
            *rung = id;
        }
    }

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

    /// Tell the owner a helper's thread has ended.
    pub(crate) fn queue_join(&self, helper: crate::record::AgentId) {
        let Ok(mut guard) = self.run().lock() else {
            return;
        };
        if guard.owner(self.id(), self.scope_node()).is_err() {
            return;
        }
        let desk = guard.desks.get_mut(&self.id()).expect("a live owner");
        desk.joins.push_back(helper);
        desk.waiting_for_input = false;
    }

    pub(crate) fn stop_current(&self) -> bool {
        let Ok(mut guard) = self.run().lock() else {
            return false;
        };
        let stopped = guard.stoppable(self, None);
        if stopped {
            guard.interrupt(self);
        }
        stopped
    }

    /// Stop `job` and take back what was queued for it; `None` if it is not open.
    pub(crate) fn stop(&self, job: JobId) -> Result<Option<Vec<String>>, Unavailable> {
        let (texts, written) = {
            let mut guard = self.run().lock()?;
            match guard.live(self.id(), self.scope_node()) {
                Ok(()) => {}
                Err(Unavailable::Ended) => return Ok(None),
                Err(failure) => return Err(failure),
            }
            if !guard.stoppable(self, Some(job)) {
                return Ok(None);
            }
            guard.interrupt(self);
            guard.recall(self)?
        };
        if let Some(line) = written {
            self.run().certify(line)?;
        }
        Ok(Some(texts))
    }

    /// Stop `target`'s current exchange, recording `rows` as this agent's in the
    /// same critical section; `rows` must not call back into the bus.
    pub(crate) fn stop_descendant(
        &self,
        target: &Self,
        rows: impl FnOnce(StopAttempt) -> Vec<Presentation>,
    ) -> Result<StopAttempt, Unavailable> {
        let mut guard = self.run().lock()?;
        let attempt = match guard.live(target.id(), target.scope_node()) {
            Ok(()) if guard.stoppable(target, None) => StopAttempt::Stopped,
            Ok(()) => StopAttempt::AtRest,
            Err(Unavailable::Ended) => StopAttempt::Ended,
            Err(failure) => return Err(failure),
        };
        if let Some(shown) = NonEmpty::collect(rows(attempt)) {
            let shown = shown.map(|row| LocalRow::Authored(row.into()));
            let _ = guard.local(self.id(), shown, None, None)?;
        }
        if attempt == StopAttempt::Stopped {
            guard.interrupt(target);
        }
        drop(guard);
        Ok(attempt)
    }

    /// Open a gated root's gate for one job; `false` once it has ended.
    pub(crate) fn release(&self) -> bool {
        let Ok(mut guard) = self.run().lock() else {
            return false;
        };
        if guard.owner(self.id(), self.scope_node()).is_err() {
            return false;
        }
        let job_open = guard
            .log
            .control(self.id())
            .is_some_and(|control| control.mail().job().is_some());
        if self.0.admission == Admission::Gated && !job_open {
            let desk = guard.desks.get_mut(&self.id()).expect("a live owner");
            desk.released = true;
        }
        true
    }

    /// Withdraws a gated root's unused release; `None` once it has ended.
    pub(crate) fn revoke(&self) -> Option<Gate> {
        let mut guard = self.run().lock().ok()?;
        let desk = guard.owner(self.id(), self.scope_node()).ok()?;
        let job_open = guard
            .log
            .control(self.id())
            .is_some_and(|control| control.mail().job().is_some());
        let gate = if desk.exchange.is_some() || job_open {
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

    pub(crate) fn rebind(
        &self,
        grants: GrantStack,
        cwd: Option<CwdPath>,
        system: Option<String>,
        mode: RebindMode,
    ) -> Result<RebindOutcome, Ended> {
        let ended = || Ended(self.id());
        let (reply, outcome) = std::sync::mpsc::sync_channel(1);
        let request = RebindRequest {
            grants,
            cwd,
            system,
            mode,
            reply,
        };
        {
            let mut guard = self.run().lock().map_err(|_| ended())?;
            let queued = guard
                .owner(self.id(), self.scope_node())
                .map_err(|_| ended())?;
            assert!(queued.rebind.is_none(), "rebind request already pending");
            let desk = guard.desks.get_mut(&self.id()).expect("a live owner");
            desk.rebind = Some(request);
            drop(guard);
        }
        outcome.recv().map_err(|_| ended())
    }

    /// Record the provider's smaller window for `model`, where it is smaller.
    pub(crate) fn narrow_window(&self, model: &str, limit: u64) -> Result<bool, Unavailable> {
        let mut guard = self.run().lock()?;
        if !guard.view(&self.0)?.model().narrows(model, limit) {
            return Ok(false);
        }
        let narrowed = LocalControl::WindowNarrowed {
            model: model.to_string(),
            context_window: limit,
        };
        guard.live(self.id(), self.scope_node())?;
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
        schedule.fires = match guard.view(&self.0)?.schedules().get(label) {
            None => 0,
            Some(current)
                if current.origin == ScheduleOrigin::ProviderReset
                    && schedule.origin == ScheduleOrigin::ProviderReset =>
            {
                current.fires
            }
            Some(_) => return Err(ScheduleBookError::Duplicate),
        };
        guard.live(self.id(), self.scope_node())?;
        let booked = LocalControl::Scheduled {
            label: label.to_string(),
            schedule,
        };
        let _ = guard.local(self.id(), line(booked, tail), None, None)?;
        let booking = guard.view(&self.0)?.schedules().booked(label);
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
        if guard.view(&self.0)?.schedules().get(label).is_none() {
            return Ok(false);
        }
        guard.live(self.id(), self.scope_node())?;
        let removed = LocalControl::Unscheduled {
            label: label.to_string(),
        };
        let _ = guard.local(self.id(), line(removed, tail), None, None)?;
        drop(guard);
        Ok(true)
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
        guard.live(self.id(), self.scope_node())?;
        let schedules = guard.view(&self.0)?.schedules();
        if schedules.booked(label) != Some(booking)
            || schedules
                .get(label)
                .is_none_or(|schedule| schedule.next_unix_ms > now)
        {
            return Ok(false);
        }
        let agent = self.id();
        let wakeup = Queued::Input(Input::Wakeup { text: text.clone() });
        let _ = guard.decide(agent, None, Some((agent, wakeup)), now, |pre| {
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
