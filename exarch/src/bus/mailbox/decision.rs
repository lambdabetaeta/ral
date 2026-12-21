//! Cross-cell decisions. Forest order and lock order are independent.

use super::guard::Guards;
use super::{Admission, AgentAddress, AgentMessage, Cell, Input, Item, Queued, Refused, Txn};
use crate::record::context::Context;
use crate::record::judge as lines;
use crate::record::{
    AgentId, AgentLog, Cause, Commit, Control, ControlState, Forensic, Group, Inherited, NonEmpty,
    PostId, Record, SeedKind, Started, Status, Unavailable,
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

fn step(agent: AgentId, cell: &mut Cell, records: NonEmpty<Record>) -> Group<'_> {
    Group::Steps {
        agent,
        state: &mut cell.control,
        records,
    }
}

fn steps<'a>(guards: &'a mut Guards<'_>, line: lines::DecisionLine) -> NonEmpty<Group<'a>> {
    let mut cells: std::collections::BTreeMap<_, _> = guards
        .iter_mut()
        .map(|cell| (cell.shared.id, cell))
        .collect();
    let mut group = |(id, rows)| {
        step(
            id,
            cells.remove(&id).expect("each line participant is locked"),
            rows,
        )
    };
    NonEmpty {
        first: group(line.first),
        rest: line.rest.into_iter().map(group).collect(),
    }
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
        inheritance: Option<(&Inherited, &Context)>,
        actor_rows: Vec<Record>,
        system: String,
        bind: impl FnOnce(ControlState, Commit, Option<(PostId, Input)>),
    ) -> Result<Commit, Unavailable> {
        let (inherited, inherited_from) =
            inheritance.map_or((None, None), |(rows, source)| (Some(rows), Some(source)));
        let commit = self.try_transact(|txn| {
            txn.shared.writable()?;
            let actor = self.id();
            let NonEmpty {
                first: (author, rows),
                mut rest,
            } = if let Some(task) = &task {
                assert!(take.is_none(), "a spawn does not take a command");
                lines::spawn(
                    actor,
                    child,
                    started,
                    task.text.clone(),
                    inherited,
                    system,
                    actor_rows,
                )
            } else {
                let take = take.expect("a hatch takes a command");
                lent_command(txn.cell, take)?;
                lines::hatch(actor, child, started, take, inherited, system, actor_rows)
            };
            assert_eq!(author, actor, "a live birth has actor rows");
            let (agent, records) = rest.pop().expect("birth has a newborn slice");
            let author = if take.is_some() {
                step(actor, txn.cell, rows)
            } else {
                Group::Rows {
                    agent: actor,
                    records: rows,
                }
            };
            let mut commits = txn
                .shared
                .journal
                .run()
                .commit_with(NonEmpty {
                    first: author,
                    rest: vec![Group::Born {
                        agent,
                        records,
                        inherited_from,
                    }],
                })?
                .into_iter();
            let (actor, _) = commits.next().expect("the birth includes the actor slice");
            let (birth, state) = commits
                .next()
                .expect("the birth includes the newborn slice");
            #[cfg(any(test, feature = "test-util"))]
            crate::crash::hit(crate::crash::Point::BirthCommitted);
            let initial = task.map(|task| (PostId::of(&birth), Input::Task(task)));
            bind(
                state.expect("the birth installs the newborn fold"),
                birth,
                initial,
            );
            txn.cell.prune();
            Ok(actor)
        })?;
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::BirthBound);
        Ok(commit)
    }

    pub(crate) fn message(
        &self,
        target: &Self,
        text: String,
        rows: impl FnOnce(bool) -> NonEmpty<Record>,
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
                    && guards[destination].control.mail().parent() != Some(self.id()) =>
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
        let item = Queued::Input(Input::Message(AgentMessage {
            from: self.id(),
            from_name: self.name().into(),
            text,
        }));
        let NonEmpty {
            first: (agent, records),
            mut rest,
        } = lines::message(
            self.id(),
            target.id(),
            item.posted().text,
            rows(true).into_iter().collect(),
        );
        let (id, post) = rest.pop().expect("message includes its target");
        let destination: &mut Cell = &mut guards[destination];
        let mut commits = journal
            .run()
            .commit_with(NonEmpty {
                first: Group::Rows { agent, records },
                rest: vec![step(id, destination, post)],
            })?
            .into_iter();
        let (commit, _) = commits
            .nth(1)
            .expect("the message includes the target slice");
        destination.enqueue(PostId::of(&commit), item);
        drop(guards);
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::MessageCommitted);
        journal
            .run()
            .sync_through(commit.number())
            .map_err(Refused::Unsynced)
    }

    fn report(&self, status: Status<FOValue>) -> Queued {
        Queued::Input(Input::Child {
            id: self.id(),
            name: Arc::clone(self.name_arc()),
            status,
            elapsed: self.elapsed(),
        })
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
        let notice = mail.owes().then(|| self.report(status.clone()));
        if let Some(parent) = self.parent().filter(|_| notice.is_some()) {
            parent.0.writable()?;
        }
        let line = lines::payment(
            self.id(),
            control,
            status,
            notice
                .as_ref()
                .map_or_else(String::new, |notice| notice.posted().text),
        );
        let mut commits = self
            .0
            .journal
            .run()
            .commit_with(steps(&mut guards, line))?
            .into_iter();
        let (commit, _) = commits.next().expect("the payment includes its author");
        guards
            .last_mut()
            .expect("the author follows its parent")
            .prune();
        if let Some(notice) = notice {
            let (post, _) = commits.next().expect("owed payment posts to the parent");
            guards[0].enqueue(PostId::of(&post), notice);
        }
        drop(guards);
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::ReportCommitted);
        self.0.journal.run().sync_through(commit.number())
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
                && cell.next_index(Admission::Parent { idle }).is_none()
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
            let notice = owner
                .control
                .mail()
                .owes()
                .then(|| self.report(Status::Failed(cause.clone())));
            let run = journal.run();
            let decision = run.with_forest(|forest| {
                lines::self_close(
                    forest,
                    |id| state(guards, id),
                    self.id(),
                    cause,
                    take,
                    notice
                        .as_ref()
                        .map_or_else(String::new, |notice| notice.posted().text),
                )
            })?;
            let mut commits = run.commit_with(steps(guards, decision))?;
            let line = commits[0].0.number();
            if let Some(notice) = notice {
                let (post, _) = commits.pop().expect("close reports last");
                guards[0].enqueue(PostId::of(&post), notice);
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
        journal.run().sync_through(line)?;
        cancel(&subtree, cancellation);
        Ok(true)
    }

    pub(crate) fn dismiss(
        &self,
        helper: &Self,
        rows: impl FnOnce(bool) -> NonEmpty<Record>,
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
            let run = journal.run();
            let rows = rows(true).into_iter().collect();
            let decision = run.with_forest(|forest| {
                lines::dismiss(forest, |id| state(guards, id), self.id(), helper.id(), rows)
            })?;
            let commits = run.commit_with(steps(guards, decision))?;
            guards
                .iter_mut()
                .filter(|cell| cell.shared.id != self.id())
                .for_each(|cell| cell.prune());
            Ok(Some(commits[0].0.number()))
        })?;
        let Some(line) = line else { return Ok(false) };
        committed();
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::DismissCommitted);
        journal.run().sync_through(line)?;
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
                if owner.control.mail().parent().is_some() && owner.control.mail().answering() {
                    let owner: &mut Cell = guards
                        .iter_mut()
                        .find(|cell| cell.shared.id == self.id())
                        .expect("epoch holds its owner");
                    let mut txn = Txn { shared, cell: owner };
                    drop(txn.commit(NonEmpty::one(Control::Taken { posts: NonEmpty::one(take) }), vec![Forensic::Error {
                        text: "Cannot clear while answering a parent request. Finish or stop the job, or close the agent.".into(),
                    }.into()])?);
                    return Ok(None);
                }
            }
            let run = shared.journal.run();
            let decision = run.with_forest(|forest| match take {
                Some(take) => lines::clear(forest, |id| state(guards, id), self.id(), take),
                None => lines::rebind(forest, |id| state(guards, id), self.id(), system.expect("rebind has a system prompt")),
            })?;
            let mut commits = run.commit_with_context(steps(guards, decision), None, (self.id(), log.context()))?;
            let (commit, _) = commits.pop().expect("the epoch publishes its owner last");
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
        log.advance(&commit);
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(if take.is_some() {
            crate::crash::Point::ClearCommitted
        } else {
            crate::crash::Point::RebindCommitted
        });
        shared.journal.run().sync_through(commit.number())?;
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
    let commits = run.commit_with(steps(&mut guards, lines::stage(planned)))?;
    let line = commits[0].0.number();
    let posted = guards
        .iter_mut()
        .zip(payloads)
        .zip(commits)
        .map(|((cell, item), (commit, _))| {
            let post = PostId::of(&commit);
            cell.enqueue(post, item);
            (commit.agent(), post)
        })
        .collect();
    drop(guards);
    run.sync_through(line).map_err(Refused::Unsynced)?;
    Ok(posted)
}
