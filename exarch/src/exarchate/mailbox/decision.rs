//! Decisions that cross agents: each writes under one lock, then certifies and
//! cancels outside it.

use super::super::Guard;
use super::super::emitter::rows_of;
use super::{Actor, AgentAddress, AgentIdentity, AgentMailbox, PostDetail};
use crate::app::now_unix_ms;
use crate::crash::Point;
use crate::exarchate::{AgentLog, NameReservation};
use crate::failure::{AgentFailure, ExarchFailure, notice};
use crate::record::context::Context;
use crate::record::posting::{Posting, Said, notice_text};
use crate::record::{
    AgentId, Audience, Authored, Birth, BirthKind, Cause, Commit, ControlState, Decision,
    Dismisser, Forensic, JobId, Life, Line, LocalControl, LocalRow, NonEmpty, PostId, PreState,
    Refusal, Sender, SideRow, Started, Status, Unavailable, ViewEvent,
};
use ral_core::data::FOValue;
use ral_core::process::{CancelCause, Cancellation, Scope, ScopeNode};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How a helper ended last, and at which line.
type Ended = (u64, Status<FOValue>);

/// Why a dismissal did not complete.
#[derive(Debug)]
pub(crate) enum DismissError {
    /// This call dismissed nothing; its rows may have been written.
    NotDismissed(Unavailable),
    /// The helper was dismissed, but stable storage failed.
    Uncertified(Unavailable),
}

/// What a parent is told beside the report, which it gets of the person's dismissals alone.
const BY_PERSON: &str = "[EXARCH // The person dismissed it, so only the person can wake it.]";

pub(super) fn shown(row: SideRow) -> NonEmpty<LocalRow> {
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

    /// How `helper` ended last, for `actor`, which takes its reports that are not in hand. A
    /// worker of an agent that returns takes none.
    fn hear(&mut self, actor: &Actor, helper: AgentId) -> Result<Option<Ended>, Unavailable> {
        let (id, live) = (actor.id(), actor.stands(self)?);
        let takes = actor.shell.is_none() || !actor.who.returns();
        let report = Sender::Report { child: helper };
        let mail = self.log.control(id).expect("a live agent").mail();
        let (posts, rows): (Vec<_>, Vec<_>) = (mail.pending())
            .filter(|(at, post)| takes && post.sender == report && !live.offered_posts.contains(at))
            .map(|(at, _)| (at, live.extras.get(&at).map(PostDetail::row)))
            .unzip();
        if let Some(posts) = NonEmpty::collect(posts) {
            let taken = NonEmpty::one(LocalControl::Taken { posts });
            let shown = (rows.into_iter().flatten()).map(|row| Authored::Side(row.into()));
            let _ = self.local(id, rows_of(taken, shown), None, None)?;
        }
        Ok((self.log.control(helper)).and_then(|control| control.mail().status().cloned()))
    }

    /// Build the post and metadata for the parent's report.
    fn report(
        &self,
        who: &Arc<AgentIdentity>,
        status: &Status<FOValue>,
    ) -> Result<(String, PostDetail), Unavailable> {
        let elapsed = self.view(who)?.elapsed();
        let text = notice(&who.name, status, elapsed);
        let extra = PostDetail::Ended(ViewEvent::SubagentDone {
            name: who.name.to_string(),
            outcome: status.as_ref().map(|_| ()),
            elapsed_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
        });
        Ok((text, extra))
    }

    /// Write `who`'s payment, posting what it owes its parent, with the notice of its post
    /// under that: the line, which the caller certifies unlocked.
    pub(super) fn pay(
        &mut self,
        who: &Arc<AgentIdentity>,
        status: Status<FOValue>,
        settles: Option<(JobId, bool)>,
        rows: Vec<SideRow>,
        posting: Option<&Posting>,
    ) -> Result<u64, Unavailable> {
        let id = who.id;
        let (mut text, extra) = self.report(who, &status)?;
        if let Some(posting) = posting {
            text = format!("{text}\n{}", notice_text(posting));
        }
        let arrival = who.parent_id().map(|parent| (parent, extra));
        let posting = posting.map(|posting| posting.id);
        let line = self
            .decide(id, None, arrival, now_unix_ms(), |pre| {
                pre.pay(id, status, text, settles, rows, posting)
            })?
            .number;
        crate::crash::hit(Point::ReportCommitted);
        Ok(line)
    }

    /// Write `actor`'s close, posting what it owes its parent: the line, and the
    /// homes of those it closed.
    pub(super) fn write_close(
        &mut self,
        actor: &AgentAddress,
        cause: Cause,
    ) -> Result<(u64, Vec<ScopeNode>), Unavailable> {
        let id = actor.id();
        let _ = self.live_agent(id)?;
        let closed = self.log.subtree(id);
        let (text, extra) = self.report(&actor.who, &Status::Failed(cause.clone()))?;
        let arrival = actor.who.parent_id().map(|parent| (parent, extra));
        let line = self
            .decide(id, None, arrival, now_unix_ms(), |pre| {
                pre.close(id, cause, text)
            })?
            .number;
        Ok((line, self.homes(&closed)))
    }

    /// Dismiss `target` and all below it, posting what it owes its parent: the line, and who was
    /// dismissed. As of a Stop, each is struck before the disk is asked.
    pub(in crate::exarchate) fn dismiss(
        &mut self,
        by: Dismisser,
        target: AgentId,
    ) -> Result<(u64, Vec<AgentId>), Unavailable> {
        let who = Arc::clone(&self.live_agent(target)?.who);
        let dismissed = self.log.subtree(target);
        for agent in &dismissed {
            if let Some(live) = self.live_agents.get_mut(agent) {
                live.dismiss();
            }
        }
        let (text, extra) = self.report(&who, &Status::Failed(Cause::Dismissed))?;
        let text = format!("{text}\n{BY_PERSON}");
        let told = who.parent_id().filter(|_| by.is_person());
        let arrival = told.map(|parent| (parent, extra));
        let line = self
            .decide(target, None, arrival, now_unix_ms(), |pre| {
                pre.dismiss(by, target, text)
            })?
            .number;
        crate::crash::hit(Point::DismissCommitted);
        Ok((line, dismissed))
    }

    /// Write `actor`'s dismissal of `helper`, or that it had ended, shown by `row`: the line, and
    /// who was dismissed.
    fn dismiss_helper(
        &mut self,
        actor: &Actor,
        helper: AgentId,
        row: impl FnOnce(bool) -> SideRow,
    ) -> Result<(u64, Vec<AgentId>), Unavailable> {
        let _ = actor.stands(self)?;
        let (agent, open) = (actor.id(), self.open(helper));
        let row = row(open);
        if open {
            let rows = vec![row];
            return self.dismiss(Dismisser::Agent { agent, rows }, helper);
        }
        let told = self.local(agent, shown(row), None, None)?;
        Ok((told.number(), Vec::new()))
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
        live.since = Instant::now();
        Ok((line, live.change_shell(), homes))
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
        self.exarchate().certify(line)?;
        for home in homes {
            home.cancel(cause);
        }
        self.exarchate().wake();
        Ok(())
    }

    /// As [`AgentMailbox::close`], which the owner alone has.
    fn end(&self, cause: Cause) -> Result<(), Unavailable> {
        let mut guard = self.exarchate().lock()?;
        let closed = guard.write_close(self, cause)?;
        // It may have held its parent's clock until now, as one that expires has not.
        if let Some(parent) = self.who.parent_id()
            && let Some(live) = guard.live_agents.get_mut(&parent)
        {
            live.used = Instant::now();
        }
        drop(guard);
        self.finish(Point::CloseCommitted, closed, CancelCause::Cancelled)
    }

    /// End this agent, as its owner does.
    #[cfg(test)]
    pub(crate) fn close_for_test(&self) {
        self.end(Cause::Ended).expect("the close is certified");
    }

    /// Post one seed and certify it.
    #[cfg(test)]
    pub(crate) fn stage_for_test(
        &self,
        kind: crate::record::SeedKind,
        text: String,
    ) -> Result<PostId, Unavailable> {
        let (line, post) = {
            let mut guard = self.exarchate().lock()?;
            let _ = guard.live_agent(self.id())?;
            let decision = Decision::Stage(NonEmpty::one((self.id(), kind, text)));
            let appended = guard.append(Line::Decision(decision), None, None)?;
            drop(guard);
            (appended.number, PostId::of(&appended.commits[0]))
        };
        self.exarchate().certify(line)?;
        Ok(post)
    }
}

impl Actor {
    /// Write the child's birth and install its live state under one lock, while `within`
    /// stands. Return the child's mailbox and its slice of the line, or why it is over.
    pub(crate) fn birth(
        &self,
        // Held until the line that bears the name is written.
        (_name, child): (NameReservation, Arc<AgentIdentity>),
        started: Started,
        kind: BirthKind,
        system: String,
        rows: Vec<SideRow>,
        within: &Scope,
    ) -> Result<Result<(AgentMailbox, Commit), Cancellation>, Unavailable> {
        let birth = Birth {
            child: child.id,
            actor: self.id(),
            started,
            kind,
            system,
            rows,
        };
        let born = {
            let mut guard = self.exarchate().lock()?;
            let _ = self.stands(&guard)?;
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
        let address = AgentAddress::new(child, Arc::clone(self.exarchate()));
        Ok(Ok((AgentMailbox::of(address), born)))
    }

    /// The newest of its helpers in this epoch that bears `name`, ended ones too.
    pub(crate) fn helper(&self, name: &str) -> Result<Option<AgentId>, Unavailable> {
        Ok(self.exarchate().lock()?.log.helper_of(self.id(), name))
    }

    /// Wait until `helper` owes this agent nothing or `within` is over: how it ended last, and at
    /// which line. Its notices that are still unread are taken with it.
    pub(crate) fn settled(
        &self,
        helper: AgentId,
        within: &Scope,
    ) -> Result<Result<Option<Ended>, Cancellation>, Unavailable> {
        let id = self.id();
        let mut guard = self.exarchate().lock()?;
        guard.live_agent_mut(id)?.awaited.push(helper);
        let over = loop {
            let mail = guard.log.control(helper).map(ControlState::mail);
            let owes = guard.open(helper) && mail.is_some_and(|mail| mail.owes(Some(id)));
            let over = within.poll();
            if over.is_err() || !owes || self.stands(&guard).is_err() {
                break over;
            }
            guard = guard.wait(Some(Duration::from_millis(100)))?;
        };
        let ended = over.map_or_else(|over| Ok(Err(over)), |()| guard.hear(self, helper).map(Ok));
        if let Some(live) = guard.live_agents.get_mut(&id) {
            let at = live.awaited.iter().position(|&one| one == helper);
            let _ = live.awaited.swap_remove(at.expect("pushed above"));
        }
        drop(guard);
        ended
    }

    /// Dismiss a direct helper and all below it, and wait until their shells have ended, `within`
    /// is over or this agent may act no more; `false` if the helper had already ended. `row`
    /// records, for this agent, whether it was dismissed, and must not call back into the exarchate.
    pub(crate) fn dismiss(
        &self,
        helper: AgentId,
        row: impl FnOnce(bool) -> SideRow,
        within: &Scope,
    ) -> Result<bool, DismissError> {
        let (line, dismissed) = (self.exarchate().lock())
            .and_then(|mut guard| guard.dismiss_helper(self, helper, row))
            .map_err(DismissError::NotDismissed)?;
        let failed = if dismissed.is_empty() {
            DismissError::NotDismissed
        } else {
            DismissError::Uncertified
        };
        self.exarchate().certify(line).map_err(failed)?;
        self.await_shells(&dismissed, within);
        Ok(!dismissed.is_empty())
    }

    /// Wait until no shell of `dismissed` is still to end.
    fn await_shells(&self, dismissed: &[AgentId], within: &Scope) {
        let Ok(mut guard) = self.exarchate().lock() else {
            return;
        };
        let ends = |guard: &Guard<'_>| {
            let mut live = dismissed.iter().filter_map(|id| guard.live_agents.get(id));
            live.any(|live| live.shell_ends)
        };
        while within.poll().is_ok() && self.stands(&guard).is_ok() && ends(&guard) {
            let Ok(woken) = guard.wait(Some(Duration::from_millis(100))) else {
                return;
            };
            guard = woken;
        }
    }
}

impl AgentMailbox {
    /// The request that a reply would answer now, if one is in hand; or why there may be none.
    pub(super) fn may_reply(&self, guard: &Guard<'_>) -> Result<Option<PostId>, ExarchFailure> {
        let _ = self.stands(guard)?;
        let parent = self.who.parent_id();
        let mail = guard.view(&self.who)?.mail();
        Err(ExarchFailure::Agent(match mail.life() {
            _ if !self.who.returns() => AgentFailure::NoReturnRecipient,
            Life::Stopping(_) => AgentFailure::OverFirst(CancelCause::Interrupted),
            _ if mail.answering().is_some() || parent.is_some() && !mail.owes(parent) => {
                return Ok(mail.answering());
            }
            _ if parent.is_none() => AgentFailure::AlreadyReplied,
            _ => AgentFailure::AskedAgain,
        }))
    }

    /// Pay `value` as this agent's reply, shown by `row`, unless it is refused.
    pub(crate) fn reply(&self, value: FOValue, row: SideRow) -> Result<(), ExarchFailure> {
        let answers = self.may_reply(&self.exarchate().lock()?)?;
        self.send_reply(answers, value, row)
    }

    /// Post `value` to the parent, with its payment for a line; if it may no longer be paid by then,
    /// it is a mere post. A board that fails holds up no payment.
    pub(super) fn send_reply(
        &self,
        answers: Option<PostId>,
        value: FOValue,
        row: SideRow,
    ) -> Result<(), ExarchFailure> {
        let (text, held) = match value.clone() {
            FOValue::String { value } => (value, None),
            value => (String::new(), Some(value)),
        };
        let said = Said {
            audience: Audience::Private,
            text,
            value: held,
        };
        let parent = self.who.parent().map(|up| (up.name.to_string(), up.id));
        let (mentions, themes) = (parent.into_iter().collect(), BTreeSet::new());
        let status = Status::Replied(value);
        let mut judged = Ok(());
        let posted = self.publish(said, mentions, themes, answers, |guard, posting| {
            judged = self.may_reply(guard).map(drop);
            if judged.is_err() {
                return self.tell(guard, posting);
            }
            let (status, rows) = (status.clone(), vec![row.clone()]);
            guard.pay(&self.who, status, None, rows, Some(posting))
        });
        let Err(ExarchFailure::Board(why)) = posted else {
            return posted.and(judged);
        };
        let text = format!("the reply is not on the board: {why}");
        let rows = vec![row, Forensic::SystemNote { text }.into()];
        let line = {
            let mut guard = self.exarchate().lock()?;
            let _ = self.may_reply(&guard)?;
            guard.pay(&self.who, status, None, rows, None)?
        };
        Ok(self.exarchate().certify(line)?)
    }

    /// End this agent and its open descendants.
    pub(crate) fn close(&self, cause: Cause) -> Result<(), Unavailable> {
        self.address().end(cause)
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
            let mut guard = self.exarchate().lock()?;
            let _ = guard.live_agent(self.id())?;
            guard.require_taken_post(self.id(), take)?;
            let mail = guard.view(&self.who)?.mail();
            let answers = self.parent().is_some() && mail.answering().is_some();
            let refused = if answers {
                Some(
                    "Cannot clear while answering a parent request. Finish or stop the job.".into(),
                )
            } else {
                let over = within.poll().err();
                over.map(|over| format!("cannot clear: {}", AgentFailure::OverFirst(over.cause)))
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
        let (line, generation, homes) = self.exarchate().lock()?.write_epoch(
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
