//! Decisions that cross agents: each writes under one lock, then certifies and
//! cancels outside it.

use super::super::emitter::rows_of;
use super::super::run::Guard;
use super::{AgentAddress, AgentIdentity, AgentMailbox, PostDetail, Refused};
use crate::app::now_unix_ms;
use crate::bus::{AgentLog, NameReservation};
use crate::crash::Point;
use crate::failure::{AgentFailure, notice};
use crate::record::context::Context;
use crate::record::{
    AgentId, Birth, BirthKind, Cause, Commit, Decision, Forensic, JobId, Life, Line, LocalControl,
    LocalRow, NonEmpty, PostId, PreState, Refusal, SideRow, Started, Status, Unavailable,
    message_text,
};
use ral_core::data::FOValue;
use ral_core::process::{CancelCause, Cancellation, Scope, ScopeNode};
use std::sync::Arc;

/// Why a dismissal did not complete.
#[derive(Debug)]
pub(crate) enum DismissError {
    /// This call dismissed nothing; its rows may have been written.
    NotDismissed(Unavailable),
    /// The helper was dismissed, but stable storage failed.
    Uncertified(Unavailable),
}

fn shown(row: SideRow) -> NonEmpty<LocalRow> {
    NonEmpty::one(LocalRow::Authored(row.into()))
}

impl Guard<'_> {
    /// Refuse unless `agent`'s `OfferedItems` holds `post`.
    fn require_taken_post(&self, agent: AgentId, post: PostId) -> Result<(), Unavailable> {
        let taken = self
            .live_agents
            .get(&agent)
            .is_some_and(|live| live.offered_posts.contains(&post));
        taken.then_some(()).ok_or(Unavailable::Ended)
    }

    /// The homes of those of `agents` whose owners live.
    fn homes(&self, agents: &[AgentId]) -> Vec<ScopeNode> {
        agents
            .iter()
            .filter_map(|agent| {
                self.live_agents
                    .get(agent)
                    .map(|live| live.who.home.clone())
            })
            .collect()
    }

    /// Build the post and metadata for the parent's report.
    fn report(
        &self,
        who: &Arc<AgentIdentity>,
        status: Status<FOValue>,
    ) -> Result<(String, PostDetail), Unavailable> {
        let elapsed = self.view(who)?.elapsed();
        let text = notice(&who.name, &status, elapsed);
        let extra = PostDetail::Ended {
            name: Arc::clone(&who.name),
            outcome: status,
            elapsed,
        };
        Ok((text, extra))
    }

    /// Write `actor`'s payment, posting what it owes its parent, then certify it unlocked.
    pub(super) fn write_pay(
        mut self,
        actor: &AgentAddress,
        status: Status<FOValue>,
        settles: Option<(JobId, bool)>,
        rows: Vec<SideRow>,
    ) -> Result<(), Unavailable> {
        let id = actor.id();
        let (text, extra) = self.report(&actor.who, status.clone())?;
        let arrival = actor.who.parent_id().map(|parent| (parent, extra));
        let line = self
            .decide(id, None, arrival, now_unix_ms(), |pre| {
                pre.pay(id, status, text, settles, rows)
            })?
            .number;
        drop(self);
        crate::crash::hit(Point::ReportCommitted);
        actor.run().certify(line)
    }

    /// Write `actor`'s close, posting what it owes its parent: the line, and the
    /// homes of those it closed.
    pub(super) fn write_close(
        &mut self,
        actor: &AgentAddress,
        cause: Cause,
        take: Option<PostId>,
    ) -> Result<(u64, Vec<ScopeNode>), Unavailable> {
        let id = actor.id();
        let _ = self.live_agent(id)?;
        if let Some(take) = take {
            self.require_taken_post(id, take)?;
        }
        let closed = self.log.subtree(id);
        let (text, extra) = self.report(&actor.who, Status::Failed(cause.clone()))?;
        let arrival = actor.who.parent_id().map(|parent| (parent, extra));
        let line = self
            .decide(id, None, arrival, now_unix_ms(), |pre| {
                pre.close(id, take, cause, text)
            })?
            .number;
        Ok((line, self.homes(&closed)))
    }

    /// Write `actor`'s dismissal of `helper`, shown by `row`: the line, and the
    /// homes of those it closed. `None` if the helper had already ended.
    fn write_dismiss(
        &mut self,
        actor: &AgentAddress,
        helper: AgentId,
        row: impl FnOnce(bool) -> SideRow,
    ) -> Result<Option<(u64, Vec<ScopeNode>)>, Unavailable> {
        let id = actor.id();
        let _ = self.live_agent(id)?;
        let closed = self.log.subtree(helper);
        if closed.is_empty() {
            let _ = self.local(id, shown(row(false)), None, None)?;
            return Ok(None);
        }
        let shown = vec![row(true)];
        let line = self
            .decide(id, None, None, now_unix_ms(), |pre| {
                Ok(pre.dismiss(id, helper, shown))
            })?
            .number;
        Ok(Some((line, self.homes(&closed))))
    }

    /// Write a clear or rebind: the line, the owner's new generation, and the
    /// homes of those it closed.
    fn write_epoch(
        &mut self,
        owner: &AgentAddress,
        build: impl FnOnce(&PreState<'_>) -> Result<Decision, Refusal>,
        context: &mut Context,
    ) -> Result<(u64, u64, Vec<ScopeNode>), Unavailable> {
        let id = owner.id();
        let _ = self.live_agent(id)?;
        let mut closed = self.log.subtree(id);
        closed.retain(|&agent| agent != id);
        let line = self
            .decide(id, Some(context), None, now_unix_ms(), build)?
            .number;
        let homes = self.homes(&closed);
        let live = self.live_agents.get_mut(&id).expect("a live owner");
        live.joins.clear();
        live.generation += 1;
        Ok((line, live.generation, homes))
    }
}

impl AgentAddress {
    /// Certify `line`, then cancel the `homes` that it closed and let their owners see it.
    pub(super) fn finish(
        &self,
        point: Point,
        (line, homes): (u64, Vec<ScopeNode>),
        cause: CancelCause,
    ) -> Result<(), Unavailable> {
        crate::crash::hit(point);
        self.run().certify(line)?;
        for home in homes {
            home.cancel(cause);
        }
        self.run().wake();
        Ok(())
    }

    /// Post one seed and certify it.
    #[cfg(test)]
    pub(crate) fn stage_for_test(
        &self,
        kind: crate::record::SeedKind,
        text: String,
    ) -> Result<PostId, Refused> {
        let (line, post) = {
            let mut guard = self.run().lock()?;
            let _ = guard.live_agent(self.id())?;
            let decision = Decision::Stage(NonEmpty::one((self.id(), kind, text)));
            let appended = guard.append(Line::Decision(decision), None, None)?;
            drop(guard);
            (appended.number, PostId::of(&appended.commits[0]))
        };
        self.run().certify(line).map_err(Refused::Unsynced)?;
        Ok(post)
    }
}

impl AgentMailbox {
    /// Write the child's birth and install its live state under one lock, while `within`
    /// stands. Return the child's mailbox and its slice of the line, or why it is over.
    pub(crate) fn birth(
        &self,
        (name, child): (NameReservation, Arc<AgentIdentity>),
        started: Started,
        kind: BirthKind,
        system: String,
        rows: Vec<SideRow>,
        within: &Scope,
    ) -> Result<Result<(Self, Commit), Cancellation>, Unavailable> {
        let birth = Birth {
            child: child.id,
            actor: self.id(),
            started,
            kind,
            system,
            rows,
        };
        let born = {
            let mut guard = self.run().lock()?;
            let _ = guard.live_agent(self.id())?;
            // A Stop strikes under this lock: it is before the birth or after it.
            if let Err(over) = within.poll() {
                return Ok(Err(over));
            }
            if let Some(command) = birth.command() {
                guard.require_taken_post(self.id(), command)?;
            }
            let born = guard
                .append(Line::Decision(Decision::Birth(birth)), None, None)?
                .commits
                .into_iter()
                .find(|commit| commit.agent() == child.id)
                .expect("the birth includes the newborn slice");
            crate::crash::hit(crate::crash::Point::BirthCommitted);
            guard.seat(&child);
            born
        };
        let newborn = Self {
            _name: name,
            address: AgentAddress::new(child, Arc::clone(&self.run)),
        };
        Ok(Ok((newborn, born)))
    }

    /// Note `text` to `target`; `row` records, for this agent, whether it was
    /// accepted, and must not call back into the bus.
    pub(crate) fn message(
        &self,
        target: &AgentAddress,
        text: &str,
        row: impl FnOnce(Result<(), &Refused>) -> SideRow,
    ) -> Result<(), Refused> {
        let line = {
            let mut guard = self.run().lock()?;
            if self.id() == target.id() {
                let refused = Refused::SelfTarget;
                let _ = guard.local(self.id(), shown(row(Err(&refused))), None, None)?;
                return Err(refused);
            }
            let _ = guard.live_agent(self.id())?;
            let working = (guard.log.control(target.id()))
                .is_some_and(|control| matches!(control.mail().life(), Life::Working(_)));
            let refused = if guard.living(target.id())?.is_none() {
                Some(Refused::Ended)
            } else if !working && target.parent().is_some_and(|parent| parent.id != self.id()) {
                Some(Refused::Resting)
            } else {
                None
            };
            if let Some(refused) = refused {
                let _ = guard.local(self.id(), shown(row(Err(&refused))), None, None)?;
                return Err(refused);
            }
            let decision = Decision::Message {
                actor: self.id(),
                target: target.id(),
                text: message_text(self.id(), self.name(), text),
                rows: vec![row(Ok(()))],
            };
            guard.append(Line::Decision(decision), None, None)?.number
        };
        crate::crash::hit(crate::crash::Point::MessageCommitted);
        self.run().certify(line).map_err(Refused::Unsynced)
    }

    pub(crate) fn deliver_report(&self, status: Status<FOValue>) -> Result<(), Unavailable> {
        let guard = self.run().lock()?;
        let _ = guard.live_agent(self.id())?;
        if self.parent().is_none() && !guard.view(&self.who)?.mail().answering() {
            return Ok(());
        }
        guard.write_pay(self, status, None, Vec::new())
    }

    /// Pay `value` as this agent's reply, shown by `row`, unless it is refused.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "`reply` of exarch-agents still pays at the batch's end"
        )
    )]
    pub(crate) fn reply(
        &self,
        value: FOValue,
        row: SideRow,
    ) -> Result<Result<(), AgentFailure>, Unavailable> {
        let guard = self.run().lock()?;
        let _ = guard.live_agent(self.id())?;
        let parent = self.who.parent_id();
        let mail = guard.view(&self.who)?.mail();
        let refused = match mail.life() {
            _ if !self.who.returns() => AgentFailure::NoReturnRecipient,
            _ if parent.is_none() && !mail.answering() => AgentFailure::AlreadyReplied,
            Life::Stopping(_) => AgentFailure::NotStarted(CancelCause::Interrupted),
            _ if !mail.answering() && mail.owes(parent) => AgentFailure::AskedAgain,
            _ => {
                let status = Status::Replied(value);
                return guard.write_pay(self, status, None, vec![row]).map(Ok);
            }
        };
        drop(guard);
        Ok(Err(refused))
    }

    /// End this agent and its open descendants.
    pub(crate) fn close(&self, cause: Cause, take: Option<PostId>) -> Result<(), Unavailable> {
        let closed = self.run().lock()?.write_close(self, cause, take)?;
        self.finish(Point::CloseCommitted, closed, CancelCause::Cancelled)
    }

    /// Close a direct helper; `false` if it had already ended. `row` records,
    /// for this agent, whether it was dismissed, and must not call back into
    /// the bus.
    pub(crate) fn dismiss(
        &self,
        helper: &AgentAddress,
        row: impl FnOnce(bool) -> SideRow,
    ) -> Result<bool, DismissError> {
        let written = self
            .run()
            .lock()
            .and_then(|mut guard| guard.write_dismiss(self, helper.id(), row))
            .map_err(DismissError::NotDismissed)?;
        let finish = |closed| self.finish(Point::DismissCommitted, closed, CancelCause::Cancelled);
        let Some(closed) = written else {
            let ended = self.run().closed_at(helper.id());
            return ended
                .map_or(Ok(()), |line| finish((line, vec![helper.who.home.clone()])))
                .map(|()| false)
                .map_err(DismissError::NotDismissed);
        };
        finish(closed).map_err(DismissError::Uncertified)?;
        Ok(true)
    }

    /// Take the `/clear` command and start afresh: the new generation, or
    /// `None` where the clear is refused, as it is once `within` is over.
    pub(crate) fn clear(
        &self,
        take: PostId,
        log: &mut AgentLog,
        within: &Scope,
    ) -> Result<Option<u64>, Unavailable> {
        let (line, generation, homes) = {
            let mut guard = self.run().lock()?;
            let _ = guard.live_agent(self.id())?;
            guard.require_taken_post(self.id(), take)?;
            let answers = self.parent().is_some() && guard.view(&self.who)?.mail().answering();
            let refused = if answers {
                Some("Cannot clear while answering a parent request. Finish or stop the job, or close the agent.".into())
            } else {
                let over = within.poll().err();
                over.map(|over| format!("cannot clear: {}", AgentFailure::NotStarted(over.cause)))
            };
            if let Some(text) = refused {
                let taken = LocalControl::Taken {
                    posts: NonEmpty::one(take),
                };
                let refusal = Forensic::Error { text };
                let rows = rows_of(NonEmpty::one(taken), [SideRow::from(refusal).into()]);
                let _ = guard.local(self.id(), rows, None, None)?;
                return Ok(None);
            }
            guard.write_epoch(self, |pre| pre.clear(self.id(), take), log.context_mut())?
        };
        self.finish(Point::ClearCommitted, (line, homes), CancelCause::Cancelled)?;
        Ok(Some(generation))
    }

    /// Start afresh under a new system prompt: the new generation.
    pub(crate) fn rebound(&self, system: String, log: &mut AgentLog) -> Result<u64, Unavailable> {
        let (line, generation, homes) = self.run().lock()?.write_epoch(
            self,
            |pre| pre.rebind(self.id(), system),
            log.context_mut(),
        )?;
        self.finish(
            Point::RebindCommitted,
            (line, homes),
            CancelCause::Cancelled,
        )?;
        Ok(generation)
    }
}
