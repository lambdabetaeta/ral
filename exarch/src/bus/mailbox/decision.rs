//! Cross-cell decisions. Forest order and lock order are independent.

use super::guard::Guards;
use super::{Admission, AgentAddress, AgentMessage, Cell, Input, Item, Queued, Refused, Txn};
use crate::bus::AgentLog;
use crate::failure::notice;
use crate::record::context::Context;
use crate::record::{
    AgentId, Cause, Commit, ControlState, Decision, Forensic, Inherited, LocalControl, NonEmpty,
    PostId, Presentation, SeedKind, Started, Status, Unavailable,
};
use ral_core::data::FOValue;
use ral_core::process::CancelCause;
use std::sync::Arc;
use std::time::Duration;

fn ordered(addresses: impl IntoIterator<Item = AgentAddress>) -> Vec<AgentAddress> {
    let mut addresses: Vec<_> = addresses.into_iter().collect();
    addresses.sort_unstable_by_key(AgentAddress::id);
    addresses.dedup_by_key(|address| address.id());
    addresses
}

/// Every locked cell's control fold, for a decision to step in place.
fn held<'a>(guards: &'a mut Guards<'_>) -> impl Iterator<Item = (AgentId, &'a mut ControlState)> {
    guards
        .iter_mut()
        .map(|cell| (cell.shared.id, &mut cell.control))
}

fn state<'a>(guards: &'a Guards<'_>, id: AgentId) -> &'a ControlState {
    &guards[guards
        .binary_search_by_key(&id, |cell| cell.shared.id)
        .expect("the decision holds this participant")]
    .control
}

fn lent_command(cell: &Cell, post: PostId) -> Result<(), Unavailable> {
    cell.queue.iter().any(|item| matches!(item, Item::Lent(id, source) if *id == post && matches!(source, super::Source::Read | super::Source::Rewrite | super::Source::Model)))
        .then_some(()).ok_or(Unavailable::Ended)
}

fn cancel(addresses: &[AgentAddress], cause: CancelCause) {
    for address in addresses {
        address.0.home.cancel(cause);
        address.wake();
    }
}

impl AgentAddress {
    fn with_subtree<T>(
        &self,
        target: &Self,
        extra: Option<&Self>,
        resolve: &impl Fn(AgentId) -> Option<Self>,
        decide: impl FnOnce(&[AgentId], &mut Guards<'_>) -> Result<T, Unavailable>,
    ) -> Result<(T, Vec<Self>), Unavailable> {
        let run = self.0.journal.run();
        loop {
            self.0.writable()?;
            let ids = run.subtree(target.id())?;
            let Some(subtree) = ids
                .iter()
                .map(|&id| {
                    if id == target.id() {
                        Some(target.clone())
                    } else {
                        resolve(id)
                    }
                })
                .collect::<Option<Vec<_>>>()
            else {
                std::thread::yield_now();
                continue;
            };
            let addresses = ordered(
                subtree
                    .iter()
                    .cloned()
                    .chain([self.clone()])
                    .chain(extra.cloned()),
            );
            let mut guards = Guards::lock(&addresses)?;
            if run.subtree(target.id())? != ids {
                continue;
            }
            let value = decide(&ids, &mut guards)?;
            drop(guards);
            return Ok((value, subtree));
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "a birth takes prepared resources and both participants' rows"
    )]
    pub(crate) fn birth(
        &self,
        started: Started,
        child: AgentId,
        task: Option<AgentMessage>,
        take: Option<PostId>,
        inheritance: Option<(&Inherited, &mut Context)>,
        actor_rows: Vec<Presentation>,
        system: String,
        bind: impl FnOnce(ControlState, Commit, Option<(PostId, Input)>),
    ) -> Result<Commit, Unavailable> {
        let (inherited, context) = inheritance.map_or((None, None), |(snapshot, source)| {
            (Some(snapshot.clone()), Some(source))
        });
        let commit = self.try_transact(|txn| {
            txn.shared.writable()?;
            let actor = self.id();
            let decision = if let Some(task) = &task {
                assert!(take.is_none(), "a spawn does not take a command");
                Decision::Spawn {
                    child,
                    started,
                    task: task.text.clone(),
                    inherited,
                    system,
                    rows: actor_rows,
                }
            } else {
                let command = take.expect("a hatch takes a command");
                lent_command(txn.cell, command)?;
                Decision::Hatch {
                    child,
                    started,
                    command,
                    inherited,
                    system,
                    rows: actor_rows,
                }
            };
            let appended = txn.shared.journal.run().decide(
                decision,
                [(actor, &mut txn.cell.control)],
                context,
                None,
            )?;
            let birth = appended
                .commits
                .into_iter()
                .find(|commit| commit.agent() == child)
                .expect("the birth includes the newborn slice");
            #[cfg(any(test, feature = "test-util"))]
            crate::crash::hit(crate::crash::Point::BirthCommitted);
            let initial = task.map(|task| (PostId::of(&birth), Input::Task(task)));
            let written = birth.clone();
            bind(
                appended.born.expect("the birth installs the newborn fold"),
                birth,
                initial,
            );
            txn.cell.prune();
            Ok(written)
        })?;
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::BirthBound);
        Ok(commit)
    }

    pub(crate) fn message(
        &self,
        target: &Self,
        text: String,
        rows: impl FnOnce(bool) -> NonEmpty<Presentation>,
    ) -> Result<(), Refused> {
        let journal = &self.0.journal;
        if self.id() == target.id() {
            drop(journal.commit(rows(false))?);
            return Err(Refused::SelfTarget);
        }
        let addresses = ordered([self.clone(), target.clone()]);
        let mut guards = match Guards::lock(&addresses) {
            Ok(guards) => guards,
            Err(why) => {
                if self.0.writable().is_ok() {
                    drop(journal.commit(rows(false))?);
                }
                return Err(why.into());
            }
        };
        self.0.writable()?;
        let destination = guards
            .binary_search_by_key(&target.id(), |cell| cell.shared.id)
            .expect("target cell held");
        let refused = match target.0.writable() {
            Err(Unavailable::Ended) => Some(Refused::Ended),
            Err(failure) => return Err(failure.into()),
            Ok(())
                if matches!(target.0.admission, Admission::Parent { .. })
                    && guards[destination].control.mail().job().is_none()
                    && target.0.parent_id() != Some(self.id()) =>
            {
                Some(Refused::Resting)
            }
            Ok(()) => None,
        };
        if let Some(refused) = refused {
            drop(guards);
            drop(journal.commit(rows(false))?);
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
        let commit = journal
            .run()
            .decide(decision, held(&mut guards), None, None)?
            .commits
            .into_iter()
            .nth(1)
            .expect("the message includes the target slice");
        guards[destination].enqueue(PostId::of(&commit), item);
        drop(guards);
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::MessageCommitted);
        journal
            .run()
            .certify(commit.number())
            .map_err(Refused::Unsynced)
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
        let addresses = ordered(self.parent().cloned().into_iter().chain([self.clone()]));
        let mut guards = Guards::lock(&addresses)?;
        self.0.writable()?;
        let control = state(&guards, self.id());
        let mail = control.mail();
        if self.parent().is_none() && !mail.answering() {
            return Ok(());
        }
        let (text, item) = mail
            .owes(self.0.parent_id())
            .then(|| self.report(status.clone()))
            .unzip();
        if let Some(parent) = self.parent().filter(|_| item.is_some()) {
            parent.0.writable()?;
        }
        let mut commits = self
            .0
            .journal
            .run()
            .decide_by(
                self.id(),
                |pre| pre.pay(self.id(), status, text),
                held(&mut guards),
                None,
                None,
            )?
            .commits
            .into_iter();
        let commit = commits.next().expect("the payment includes its author");
        guards
            .last_mut()
            .expect("the author follows its parent")
            .prune();
        if let Some(item) = item {
            let post = commits.next().expect("owed payment posts to the parent");
            guards[0].enqueue(PostId::of(&post), item);
        }
        drop(guards);
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::ReportCommitted);
        self.0.journal.run().certify(commit.number())
    }

    pub(crate) fn close(
        &self,
        cause: Cause,
        take: Option<PostId>,
        resolve: impl Fn(AgentId) -> Option<Self>,
    ) -> Result<(), Unavailable> {
        self.close_when(cause, take, CancelCause::Cancelled, &resolve, |_| true)
            .map(|_| ())
    }

    pub(super) fn close_idle(
        &self,
        owing: bool,
        idle: Duration,
        resolve: &impl Fn(AgentId) -> Option<Self>,
    ) -> Result<bool, Unavailable> {
        self.close_when(Cause::Ended, None, CancelCause::TimedOut, resolve, |cell| {
            cell.control.mail().job().is_none()
                && !owing
                && cell.rebind.is_none()
                && cell.rung.is_empty()
                && cell.control.schedules().is_empty()
                && cell.next_index(&self.0).is_none()
                && cell.since.elapsed() >= idle
        })
    }

    fn close_when(
        &self,
        cause: Cause,
        take: Option<PostId>,
        cancellation: CancelCause,
        resolve: &impl Fn(AgentId) -> Option<Self>,
        ready: impl FnOnce(&Cell) -> bool,
    ) -> Result<bool, Unavailable> {
        let journal = &self.0.journal;
        let (line, subtree) = self.with_subtree(self, self.parent(), resolve, |ids, guards| {
            self.0.writable()?;
            let owner: &Cell = guards
                .iter()
                .find(|guard| guard.shared.id == self.id())
                .expect("close holds its author");
            if !ready(owner) {
                return Ok(None);
            }
            if let Some(take) = take {
                lent_command(owner, take)?;
            }
            let (text, item) = owner
                .control
                .mail()
                .owes(self.0.parent_id())
                .then(|| self.report(Status::Failed(cause.clone())))
                .unzip();
            let mut appended = journal.run().decide_by(
                self.id(),
                |pre| pre.close(self.id(), take, cause, text),
                held(guards),
                None,
                None,
            )?;
            let line = appended.number;
            if let Some(item) = item {
                let post = appended.commits.pop().expect("close reports last");
                guards[0].enqueue(PostId::of(&post), item);
            }
            for cell in guards
                .iter_mut()
                .filter(|cell| ids.contains(&cell.shared.id))
            {
                cell.prune();
            }
            Ok(Some(line))
        })?;
        let Some(line) = line else { return Ok(false) };
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::CloseCommitted);
        journal.run().certify(line)?;
        cancel(&subtree, cancellation);
        Ok(true)
    }

    pub(crate) fn dismiss(
        &self,
        helper: &Self,
        rows: impl FnOnce(bool) -> NonEmpty<Presentation>,
        resolve: impl Fn(AgentId) -> Option<Self>,
        committed: impl FnOnce(),
    ) -> Result<bool, Unavailable> {
        assert_eq!(
            helper.parent().map(Self::id),
            Some(self.id()),
            "dismiss requires a direct helper"
        );
        let journal = &self.0.journal;
        let (line, subtree) = self.with_subtree(helper, None, &resolve, |ids, guards| {
            if ids.is_empty() {
                drop(journal.commit(rows(false))?);
                return Ok(None);
            }
            let rows = rows(true).into_iter().collect();
            let appended = journal.run().decide_by(
                self.id(),
                |pre| pre.dismiss(self.id(), helper.id(), rows),
                held(guards),
                None,
                None,
            )?;
            guards
                .iter_mut()
                .filter(|cell| cell.shared.id != self.id())
                .for_each(|cell| cell.prune());
            Ok(Some(appended.number))
        })?;
        let Some(line) = line else { return Ok(false) };
        committed();
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::DismissCommitted);
        journal.run().certify(line)?;
        cancel(&subtree, CancelCause::Cancelled);
        Ok(true)
    }

    pub(crate) fn clear(
        &self,
        take: PostId,
        resolve: impl Fn(AgentId) -> Option<Self>,
        log: &mut AgentLog,
    ) -> Result<Option<u64>, Unavailable> {
        self.epoch(Some(take), None, resolve, log)
    }

    pub(crate) fn rebound(
        &self,
        system: String,
        resolve: impl Fn(AgentId) -> Option<Self>,
        log: &mut AgentLog,
    ) -> Result<u64, Unavailable> {
        Ok(self
            .epoch(None, Some(system), resolve, log)?
            .expect("a rebind is not a clear refusal"))
    }

    fn epoch(
        &self,
        take: Option<PostId>,
        system: Option<String>,
        resolve: impl Fn(AgentId) -> Option<Self>,
        log: &mut AgentLog,
    ) -> Result<Option<u64>, Unavailable> {
        assert_eq!(log.id(), self.id(), "epoch requires its owner's context");
        let shared = &self.0;
        let (epoch, subtree) = self.with_subtree(self, None, &resolve, |ids, guards| {
            shared.writable()?;
            let owner = guards.iter().find(|cell| cell.shared.id == self.id()).expect("epoch holds its owner");
            if let Some(take) = take {
                lent_command(owner, take)?;
                if self.parent().is_some() && owner.control.mail().answering() {
                    let owner: &mut Cell = guards
                        .iter_mut()
                        .find(|cell| cell.shared.id == self.id())
                        .expect("epoch holds its owner");
                    let mut txn = Txn { shared, cell: owner };
                    drop(txn.commit(NonEmpty::one(LocalControl::Taken { posts: NonEmpty::one(take) }), vec![Forensic::Error {
                        text: "Cannot clear while answering a parent request. Finish or stop the job, or close the agent.".into(),
                    }.into()])?);
                    return Ok(None);
                }
            }
            let mut appended = shared.journal.run().decide_by(
                self.id(),
                |pre| match take {
                    Some(command) => pre.clear(self.id(), command),
                    None => pre.rebind(self.id(), system.expect("rebind has a system prompt")),
                },
                held(guards),
                Some(log.context_mut()),
                None,
            )?;
            let commit = appended.commits.pop().expect("the epoch publishes its owner last");
            for cell in guards.iter_mut().filter(|cell| ids.contains(&cell.shared.id)) {
                cell.prune();
            }
            let owner = guards.iter_mut().find(|cell| cell.shared.id == self.id()).expect("epoch holds its owner");
            owner.queue.retain(|item| !matches!(item, Item::Join(_)));
            owner.generation += 1;
            Ok(Some((commit, owner.generation)))
        })?;
        let Some((commit, generation)) = epoch else {
            return Ok(None);
        };
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(if take.is_some() {
            crate::crash::Point::ClearCommitted
        } else {
            crate::crash::Point::RebindCommitted
        });
        shared.journal.run().certify(commit.number())?;
        cancel(&subtree[1..], CancelCause::Cancelled);
        Ok(Some(generation))
    }
}

pub(crate) fn stage(
    mut seeds: Vec<(AgentAddress, SeedKind, String)>,
) -> Result<Vec<(AgentId, PostId)>, Refused> {
    seeds.sort_unstable_by_key(|(address, _, _)| address.id());
    let (addresses, payloads): (Vec<_>, Vec<_>) = seeds
        .into_iter()
        .map(|(address, kind, text)| (address, Queued::Input(Input::Seed { kind, text })))
        .unzip();
    let Some(first) = addresses.first() else {
        return Ok(Vec::new());
    };
    assert!(
        addresses.windows(2).all(|pair| pair[0].id() < pair[1].id()),
        "stage has distinct targets"
    );
    let mut guards = Guards::lock(&addresses)?;
    for cell in &*guards {
        cell.shared.writable()?;
    }
    let planned = NonEmpty::collect(addresses.iter().zip(&payloads).map(|(address, item)| {
        let Queued::Input(Input::Seed { kind, text }) = item else {
            unreachable!("stage has only seeds")
        };
        (address.id(), *kind, text.clone())
    }))
    .expect("stage has a target");
    let run = first.0.journal.run();
    let appended = run.decide(Decision::Stage(planned), held(&mut guards), None, None)?;
    let line = appended.number;
    let posted = guards
        .iter_mut()
        .zip(payloads)
        .zip(appended.commits)
        .map(|((cell, item), commit)| {
            let post = PostId::of(&commit);
            cell.enqueue(post, item);
            (commit.agent(), post)
        })
        .collect();
    drop(guards);
    run.certify(line).map_err(Refused::Unsynced)?;
    Ok(posted)
}
