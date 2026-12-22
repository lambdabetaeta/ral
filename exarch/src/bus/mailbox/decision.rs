//! Decisions that cross agents: each writes under one lock, then certifies and
//! cancels outside it.

use super::super::desk::Queued;
use super::super::post::Source;
use super::super::run::Guard;
use super::super::seam::rows_of;
use super::{Admission, AgentAddress, AgentIdentity, AgentMailbox, AgentMessage, Input, Refused};
use crate::app::now_unix_ms;
use crate::bus::AgentLog;
use crate::failure::notice;
use crate::record::context::Context;
use crate::record::{
    AgentId, Cause, Commit, Decision, Forensic, Inherited, Line, LocalControl, LocalRow, NonEmpty,
    PostId, Presentation, SeedKind, Started, Status, Unavailable,
};
use ral_core::data::FOValue;
use ral_core::process::{CancelCause, ScopeNode};
use std::sync::Arc;

/// Why a dismissal did not complete.
#[derive(Debug)]
pub(crate) enum DismissError {
    /// Nothing was written.
    Unwritten(Unavailable),
    /// The dismissal is written, but stable storage failed.
    Uncertified(Unavailable),
}

fn presentation(rows: NonEmpty<Presentation>) -> NonEmpty<LocalRow> {
    rows.map(|row| LocalRow::Authored(row.into()))
}

impl Guard<'_> {
    /// Refuse unless `post` is a command of `agent`'s that its `Hand` holds.
    fn lent_command(&self, agent: AgentId, post: PostId) -> Result<(), Unavailable> {
        let command = self
            .log
            .control(agent)
            .and_then(|control| control.mail().post(post))
            .is_some_and(|post| {
                matches!(
                    Source::of(&post.sender),
                    Source::Read | Source::Rewrite | Source::Model
                )
            });
        let lent = self
            .desks
            .get(&agent)
            .is_some_and(|desk| !desk.payloads.contains_key(&post));
        (command && lent).then_some(()).ok_or(Unavailable::Ended)
    }

    /// The homes of those of `agents` whose owners live.
    fn homes(&self, agents: &[AgentId]) -> Vec<ScopeNode> {
        agents
            .iter()
            .filter_map(|agent| self.desks.get(agent).map(|desk| desk.home.clone()))
            .collect()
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
        self.live(id, actor.scope_node())?;
        if let Some(take) = take {
            self.lent_command(id, take)?;
        }
        let closed = self.log.subtree(id);
        let owes = self.view(&actor.0)?.owes();
        let (text, item) = owes
            .then(|| actor.report(Status::Failed(cause.clone())))
            .unzip();
        let arrival = actor.parent_id().zip(item);
        let line = self
            .decide(id, None, arrival, now_unix_ms(), |pre| {
                pre.close(id, take, cause, text)
            })?
            .number;
        Ok((line, self.homes(&closed)))
    }

    /// Write a clear or rebind: the line, the owner's new generation, and the
    /// homes of those it closed.
    fn write_epoch(
        &mut self,
        owner: &AgentAddress,
        take: Option<PostId>,
        system: Option<String>,
        context: &mut Context,
    ) -> Result<(u64, u64, Vec<ScopeNode>), Unavailable> {
        let id = owner.id();
        let _ = self.owner(id, owner.scope_node())?;
        let mut closed = self.log.subtree(id);
        closed.retain(|&agent| agent != id);
        let line = self
            .decide(id, Some(context), None, now_unix_ms(), |pre| match take {
                Some(command) => pre.clear(id, command),
                None => pre.rebind(id, system.expect("a rebind has a system prompt")),
            })?
            .number;
        let homes = self.homes(&closed);
        let desk = self.desks.get_mut(&id).expect("a live owner");
        desk.joins.clear();
        desk.generation += 1;
        Ok((line, desk.generation, homes))
    }
}

impl AgentAddress {
    /// Cancel the homes of the closed, and let their owners see it.
    fn cancel(&self, homes: &[ScopeNode], cause: CancelCause) {
        for home in homes {
            home.cancel(cause);
        }
        self.wake();
    }

    pub(super) fn finish_close(
        &self,
        line: u64,
        homes: &[ScopeNode],
        cancellation: CancelCause,
    ) -> Result<(), Unavailable> {
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::CloseCommitted);
        self.run().certify(line)?;
        self.cancel(homes, cancellation);
        Ok(())
    }

    /// Write the newborn's birth and give it its desk, in one critical section:
    /// the owner's end of the newborn and its slice of the line.
    #[allow(
        clippy::too_many_arguments,
        reason = "a birth takes prepared resources and both participants' rows"
    )]
    pub(crate) fn birth(
        &self,
        child: AgentIdentity,
        started: Started,
        task: Option<AgentMessage>,
        take: Option<PostId>,
        inheritance: Option<(&Inherited, &mut Context)>,
        rows: Vec<Presentation>,
        system: String,
    ) -> Result<(AgentMailbox, Commit), Unavailable> {
        let (inherited, context) = inheritance.map_or((None, None), |(snapshot, source)| {
            (Some(snapshot.clone()), Some(source))
        });
        let newborn = child.id;
        let birth = {
            let mut guard = self.run().lock()?;
            guard.live(self.id(), self.scope_node())?;
            let decision = if let Some(task) = &task {
                assert!(take.is_none(), "a spawn does not take a command");
                Decision::Spawn {
                    child: newborn,
                    started,
                    task: task.text.clone(),
                    inherited,
                    system,
                    rows,
                }
            } else {
                let command = take.expect("a hatch takes a command");
                guard.lent_command(self.id(), command)?;
                Decision::Hatch {
                    child: newborn,
                    started,
                    command,
                    inherited,
                    system,
                    rows,
                }
            };
            let birth = guard
                .append(Line::Decision(decision), context, None)?
                .commits
                .into_iter()
                .find(|commit| commit.agent() == newborn)
                .expect("the birth includes the newborn slice");
            #[cfg(any(test, feature = "test-util"))]
            crate::crash::hit(crate::crash::Point::BirthCommitted);
            let initial = task.map(|task| (PostId::of(&birth), Input::Task(task)));
            guard.seat(&child, initial);
            birth
        };
        Ok((AgentMailbox(Self::new(child)), birth))
    }

    /// Note `text` to `target`; `rows` records, for this agent, whether it was
    /// accepted, and must not call back into the bus.
    pub(crate) fn message(
        &self,
        target: &Self,
        text: String,
        rows: impl FnOnce(bool) -> NonEmpty<Presentation>,
    ) -> Result<(), Refused> {
        let line = {
            let mut guard = self.run().lock()?;
            if self.id() == target.id() {
                let _ = guard.local(self.id(), presentation(rows(false)), None, None)?;
                return Err(Refused::SelfTarget);
            }
            guard.live(self.id(), self.scope_node())?;
            let at_work = guard
                .log
                .control(target.id())
                .is_some_and(|control| control.mail().job().is_some());
            let refused = match guard.live(target.id(), target.scope_node()) {
                Err(Unavailable::Ended) => Some(Refused::Ended),
                Err(failure) => return Err(failure.into()),
                Ok(())
                    if matches!(target.0.admission, Admission::Parent { .. })
                        && !at_work
                        && target.parent_id() != Some(self.id()) =>
                {
                    Some(Refused::Resting)
                }
                Ok(()) => None,
            };
            if let Some(refused) = refused {
                let _ = guard.local(self.id(), presentation(rows(false)), None, None)?;
                return Err(refused);
            }
            let message = AgentMessage {
                from: self.id(),
                from_name: self.name().into(),
                text,
            };
            let decision = Decision::Message {
                actor: self.id(),
                target: target.id(),
                text: message.render(),
                rows: rows(true).into_iter().collect(),
            };
            let item = Queued::Input(Input::Message(message));
            guard
                .append(Line::Decision(decision), None, Some((target.id(), item)))?
                .number
        };
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::MessageCommitted);
        self.run().certify(line).map_err(Refused::Unsynced)
    }

    /// What the parent is told, and the payload it takes up.
    fn report(&self, status: Status<FOValue>) -> (String, Queued) {
        let elapsed = self.elapsed();
        let text = notice(self.name(), &status, elapsed);
        let item = Queued::Input(Input::Child {
            id: self.id(),
            name: Arc::clone(self.name_arc()),
            status,
            elapsed,
        });
        (text, item)
    }

    pub(crate) fn deliver_report(&self, status: Status<FOValue>) -> Result<(), Unavailable> {
        let line = {
            let mut guard = self.run().lock()?;
            guard.live(self.id(), self.scope_node())?;
            let view = guard.view(&self.0)?;
            if self.parent().is_none() && !view.mail().answering() {
                return Ok(());
            }
            let (text, item) = view.owes().then(|| self.report(status.clone())).unzip();
            if let Some(parent) = self.parent().filter(|_| item.is_some()) {
                guard.live(parent.id(), parent.scope_node())?;
            }
            let id = self.id();
            let arrival = self.parent_id().zip(item);
            guard
                .decide(id, None, arrival, now_unix_ms(), |pre| {
                    pre.pay(id, status, text)
                })?
                .number
        };
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::ReportCommitted);
        self.run().certify(line)
    }

    /// End this agent and its open descendants.
    pub(crate) fn close(&self, cause: Cause, take: Option<PostId>) -> Result<(), Unavailable> {
        let (line, homes) = self.run().lock()?.write_close(self, cause, take)?;
        self.finish_close(line, &homes, CancelCause::Cancelled)
    }

    /// Close a direct helper; `false` if it had already ended. `rows` records,
    /// for this agent, whether it was dismissed, and must not call back into
    /// the bus.
    pub(crate) fn dismiss(
        &self,
        helper: &Self,
        rows: impl FnOnce(bool) -> NonEmpty<Presentation>,
    ) -> Result<bool, DismissError> {
        assert_eq!(
            helper.parent_id(),
            Some(self.id()),
            "dismiss requires a direct helper"
        );
        let written = (|| {
            let mut guard = self.run().lock()?;
            guard.live(self.id(), self.scope_node())?;
            let closed = guard.log.subtree(helper.id());
            if closed.is_empty() {
                let _ = guard.local(self.id(), presentation(rows(false)), None, None)?;
                return Ok(None);
            }
            let (actor, target) = (self.id(), helper.id());
            let shown = rows(true).into_iter().collect();
            let line = guard
                .decide(actor, None, None, now_unix_ms(), |pre| {
                    pre.dismiss(actor, target, shown)
                })?
                .number;
            Ok(Some((line, guard.homes(&closed))))
        })()
        .map_err(DismissError::Unwritten)?;
        let Some((line, homes)) = written else {
            return Ok(false);
        };
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::DismissCommitted);
        self.run()
            .certify(line)
            .map_err(DismissError::Uncertified)?;
        self.cancel(&homes, CancelCause::Cancelled);
        Ok(true)
    }

    /// Take the `/clear` command and start afresh: the new generation, or
    /// `None` where the clear is refused.
    pub(crate) fn clear(
        &self,
        take: PostId,
        log: &mut AgentLog,
    ) -> Result<Option<u64>, Unavailable> {
        assert_eq!(log.id(), self.id(), "a clear requires its owner's context");
        let (line, generation, homes) = {
            let mut guard = self.run().lock()?;
            guard.live(self.id(), self.scope_node())?;
            guard.lent_command(self.id(), take)?;
            if self.parent().is_some() && guard.view(&self.0)?.mail().answering() {
                let taken = LocalControl::Taken {
                    posts: NonEmpty::one(take),
                };
                let refusal = Forensic::Error {
                    text: "Cannot clear while answering a parent request. Finish or stop the job, or close the agent.".into(),
                };
                let rows = rows_of(NonEmpty::one(taken), [Presentation::from(refusal).into()]);
                let _ = guard.local(self.id(), rows, None, None)?;
                return Ok(None);
            }
            guard.write_epoch(self, Some(take), None, log.context_mut())?
        };
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::ClearCommitted);
        self.run().certify(line)?;
        self.cancel(&homes, CancelCause::Cancelled);
        Ok(Some(generation))
    }

    /// Start afresh under a new system prompt: the new generation.
    pub(crate) fn rebound(&self, system: String, log: &mut AgentLog) -> Result<u64, Unavailable> {
        assert_eq!(log.id(), self.id(), "a rebind requires its owner's context");
        let (line, generation, homes) =
            self.run()
                .lock()?
                .write_epoch(self, None, Some(system), log.context_mut())?;
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::RebindCommitted);
        self.run().certify(line)?;
        self.cancel(&homes, CancelCause::Cancelled);
        Ok(generation)
    }
}

/// Post every seed on one line.
pub(crate) fn stage(
    mut seeds: Vec<(AgentAddress, SeedKind, String)>,
) -> Result<Vec<(AgentId, PostId)>, Refused> {
    seeds.sort_unstable_by_key(|(address, _, _)| address.id());
    let Some(planned) = NonEmpty::collect(
        seeds
            .iter()
            .map(|(address, kind, text)| (address.id(), *kind, text.clone())),
    ) else {
        return Ok(Vec::new());
    };
    assert!(
        seeds.windows(2).all(|pair| pair[0].0.id() < pair[1].0.id()),
        "stage has distinct targets"
    );
    let run = Arc::clone(seeds[0].0.run());
    let (line, posted) = {
        let mut guard = run.lock()?;
        for (address, ..) in &seeds {
            guard.live(address.id(), address.scope_node())?;
        }
        let appended = guard.append(Line::Decision(Decision::Stage(planned)), None, None)?;
        let posted = seeds
            .iter()
            .zip(appended.commits)
            .map(|((_, kind, text), commit)| {
                let post = PostId::of(&commit);
                if let Some(desk) = guard.desks.get_mut(&commit.agent()) {
                    let seed = Input::Seed {
                        kind: *kind,
                        text: text.clone(),
                    };
                    desk.enqueue(post, Queued::Input(seed));
                }
                (commit.agent(), post)
            })
            .collect();
        drop(guard);
        (appended.number, posted)
    };
    run.certify(line).map_err(Refused::Unsynced)?;
    Ok(posted)
}
