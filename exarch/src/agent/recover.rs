//! Preflight reads and boots; assembly wires owners without releasing them.

use super::build::{FIRST_ID, Parent, PreparedAgent, unstarted};
use super::fleet::{Fleet, PreparedFleet};
use super::spawn::Waiting;
use super::{LaunchConfig, LaunchEngine};
use crate::bus::{AgentAddress, AgentIdentity, AgentMailbox, Input, Publisher};
use crate::provider::{Choice, Provider};
use crate::record::context::Context;
use crate::record::recover::{Prepared, ValidatedTree};
use crate::record::{
    AgentId, AgentLog, Cause, ControlState, PostId, Resumed, RunLog, Schedule, Selected, Sender,
    Started, Unavailable,
};
use crate::schedule::{CronSchedule, Trigger};
use ral_core::process::{RootCause, SessionScope};
use ral_core::sync::LockExt;
use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use std::time::Instant;

pub(crate) struct PreparedRun {
    fleet: PreparedFleet,
    owners: BTreeMap<AgentId, PreparedAgent>,
    resumed: BTreeMap<AgentId, Resumed>,
    fallbacks: BTreeMap<AgentId, String>,
    /// Both live and retained helpers, in birth order within each nursery.
    children: BTreeMap<AgentId, Vec<AgentId>>,
    retained: BTreeMap<AgentId, Started>,
}

pub(crate) fn preflight(
    cfg: LaunchConfig,
    system: String,
    engine: LaunchEngine,
    provider: &Arc<Provider>,
    tree: &ValidatedTree,
) -> io::Result<PreparedRun> {
    if !matches!(engine, LaunchEngine::Identity { .. }) || cfg.tools.is_empty() {
        return Err(io::Error::other(
            "resume needs an in-process launch with harness tools",
        ));
    }
    let first_root = tree
        .forest
        .iter()
        .find_map(|(id, node)| (node.is_open() && node.lineage.parent().is_none()).then_some(id))
        .ok_or_else(|| io::Error::other("no open human root to resume"))?;
    let (fleet, first_engine) = Fleet::prepare(
        cfg,
        system,
        engine,
        &crate::ENGINE_DEFINITIONS,
        tree.agents[&first_root].started.grants.clone(),
    )?;
    let recipe = fleet.launch.recipe();
    let mut first_engine = Some(first_engine);
    let mut owners = BTreeMap::<AgentId, PreparedAgent>::new();
    let mut resumed = BTreeMap::new();
    let mut fallbacks = BTreeMap::new();
    let mut retained = BTreeMap::new();
    let mut children = BTreeMap::<AgentId, Vec<(u64, AgentId)>>::new();
    let mut retain_child =
        |parent, birth, id| children.entry(parent).or_default().push((birth, id));
    for id in tree.retained_helpers() {
        let node = tree.forest.get(id).expect("a retained helper has a head");
        retain_child(
            node.lineage
                .parent()
                .expect("a retained helper has a parent"),
            node.birth,
            id,
        );
        retained.insert(id, tree.agents[&id].started.clone());
    }
    for (id, node) in tree.forest.iter().filter(|(_, node)| node.is_open()) {
        let facts = &tree.agents[&id];
        let parent = node.lineage.parent();
        if let Some(parent) = parent {
            retain_child(parent, node.birth, id);
        }
        let scope = parent.map_or(Parent::Human, |id| {
            let terms = &owners[&id].terms;
            Parent::Helper {
                home: &terms.home,
                fuel: terms.fuel,
            }
        });
        let terms = scope.terms(&fleet.launch.policy, &fleet.registry.root);
        let name = fleet
            .registry
            .name(&facts.started.name)
            .map_err(|why| io::Error::other(format!("cannot resume agent {id}: {why}")))?;
        let chosen = if parent.is_none() {
            provider.clone()
        } else {
            let selected = facts.control.model().selected();
            match rebuild(&fleet.launch.policy, provider, selected) {
                Ok(chosen) => chosen,
                Err(why) => {
                    fallbacks.insert(
                        id,
                        format!(
                            "could not reopen {}: {why}; using {}",
                            selected.model,
                            provider.selected().model
                        ),
                    );
                    provider.clone()
                }
            }
        };
        let grants = facts.started.grants.clone();
        let engine = if id == first_root {
            first_engine
                .take()
                .expect("first root engine already booted")
        } else {
            fleet
                .launch
                .location
                .make(recipe.fresh(grants.clone(), parent.is_none()))
                .map_err(|why| unstarted(why, fleet.launch.run_dir()))?
        };
        let owner = PreparedAgent::new(
            &fleet.launch,
            &recipe,
            name,
            id,
            node.lineage,
            terms,
            engine,
            chosen,
            grants,
        )
        .map_err(|why| io::Error::other(format!("cannot resume agent {id}: {why}")))?;
        resumed.insert(id, facts.resumed(tree.written));
        owners.insert(id, owner);
    }
    let children = children
        .into_iter()
        .map(|(id, mut children)| {
            children.sort_unstable();
            (id, children.into_iter().map(|(_, id)| id).collect())
        })
        .collect();
    Ok(PreparedRun {
        fleet,
        owners,
        resumed,
        fallbacks,
        children,
        retained,
    })
}

fn rebuild(
    cfg: &LaunchConfig,
    launch: &Arc<Provider>,
    saved: &Selected,
) -> Result<Arc<Provider>, String> {
    let selected = launch.selected();
    if saved.account == selected.account
        && saved.model == selected.model
        && saved.via == selected.via
    {
        return Ok(launch.clone());
    }
    let holdings = cfg
        .bureau
        .holdings()
        .ok_or_else(|| "the launch has no credential store".to_owned())?;
    let account =
        crate::provider::accounts::find(&holdings.store.lock_ignore_poison(), &saved.account)?;
    cfg.bureau.build_for_recovery(
        Choice {
            account,
            model: saved.model.clone(),
            via: saved.via.clone(),
        },
        launch.tuning(),
        cfg.max_tokens,
    )
}

/// Parse a surviving trigger and compute its due successor against the admission clock.
pub(crate) fn timer_successor(
    id: AgentId,
    label: &str,
    schedule: &Schedule,
    now: u64,
) -> io::Result<Option<u64>> {
    let timestamp = |ms| {
        i64::try_from(ms)
            .ok()
            .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
    };
    let time = timestamp(now).ok_or_else(|| io::Error::other("resume time is out of range"))?;
    let due = timestamp(schedule.next_unix_ms).ok_or_else(|| {
        io::Error::other(format!(
            "agent {id}'s booking {label:?} has an out-of-range due time"
        ))
    })?;
    let Some(expr) = &schedule.cron else {
        return Ok(None);
    };
    let schedule = CronSchedule::parse(expr).map_err(|why| {
        io::Error::other(format!(
            "agent {id}'s booking {label:?} has invalid cron {expr:?}: {:?}",
            why.cause
        ))
    })?;
    let trigger = Trigger::Cron {
        schedule,
        expr: expr.clone(),
    };
    Ok((due <= time)
        .then(|| trigger.next_after(time))
        .flatten()
        .and_then(|at| u64::try_from(at.as_millisecond()).ok()))
}

impl PreparedRun {
    pub(super) fn found(fleet: PreparedFleet, root: PreparedAgent) -> Self {
        Self {
            fleet,
            owners: BTreeMap::from([(FIRST_ID, root)]),
            resumed: BTreeMap::new(),
            fallbacks: BTreeMap::new(),
            children: BTreeMap::new(),
            retained: BTreeMap::new(),
        }
    }

    pub(crate) fn publisher(&self) -> &Arc<Publisher> {
        &self.fleet.bus
    }

    pub(crate) fn root_scope(&self) -> &SessionScope {
        &self.fleet.registry.root
    }

    pub(crate) fn founding(&self) -> (&Started, &str) {
        let root = &self.owners[&FIRST_ID];
        (&root.started, &root.system)
    }

    pub(crate) fn configure(&self) -> BTreeMap<AgentId, Prepared> {
        self.owners
            .iter()
            .map(|(&id, owner)| {
                (
                    id,
                    Prepared {
                        selection: owner.provider.selected().clone(),
                        system: owner.system.clone(),
                        fallback: self.fallbacks.get(&id).cloned(),
                    },
                )
            })
            .collect()
    }

    #[cfg(test)]
    pub(super) fn probe_grants(&self, id: AgentId) -> ral_core::protocol::RecordedGrants {
        self.owners[&id]
            .engine
            .read(|engine| engine.recorded_grants())
            .expect("an uninstalled recovery engine reports its grants")
    }

    #[cfg(test)]
    pub(super) fn drive_found(mut self) -> io::Result<super::Agent> {
        let mut owner = self
            .owners
            .remove(&FIRST_ID)
            .expect("founding has its root");
        let dir = self.fleet.launch.run_dir();
        let (log, control, commit) = RunLog::found(
            dir,
            self.root_scope(),
            self.publisher().sink(),
            owner.started.clone(),
            owner.system.clone(),
        )?;
        let context = AgentLog::born(log.emitter(FIRST_ID), dir, &owner.started, &commit, None);
        let mut agent = owner.assemble(self.fleet.install(log), None, context, control, None);
        super::testkit::attach(&agent);
        owner.engine.install(agent.address(), 0);
        agent.state = super::EngineState::Live {
            engine: owner.engine,
        };
        Ok(agent)
    }

    pub(crate) fn assemble(
        self,
        log: RunLog,
        mut folded: impl FnMut(AgentId) -> (ControlState, Option<Context>),
    ) -> AssembledRun {
        let Self {
            fleet,
            owners,
            resumed,
            children,
            retained,
            ..
        } = self;
        let fleet = fleet.install(log);
        let mut assembled = AssembledRun {
            fleet: fleet.clone(),
            owners: BTreeMap::new(),
            handed_off: false,
        };
        for (id, mut owner) in owners {
            if resumed.contains_key(&id) {
                owner.attempt();
            }
            let (state, context) = folded(id);
            let initial = pending_seed(&state);
            let parent = owner
                .started
                .lineage
                .parent()
                .map(|id| fleet.registry.get(id).expect("parents are assembled first"));
            let log = AgentLog::recovered(
                fleet.log.emitter(id),
                &owner.started,
                context.expect("an open life has a context"),
            );
            let agent = owner.assemble(fleet.clone(), parent, log, state, initial);
            assembled.owners.insert(
                id,
                Waiting::new(agent, owner.engine, owner.parked, resumed.get(&id).copied()),
            );
        }
        let mut retained = retained;
        for owner in assembled.owners.values_mut() {
            let address = owner.agent().address().clone();
            if address.parent().is_none() {
                fleet.adopt(address, owner.take_thread());
            }
        }
        for (parent_id, children) in children {
            let parent = assembled.owners[&parent_id].agent().address().clone();
            for id in children {
                if let Some(waiting) = assembled.owners.get_mut(&id) {
                    let address = waiting.agent().address().clone();
                    let thread = waiting.take_thread();
                    assembled
                        .owners
                        .get_mut(&parent_id)
                        .expect("parent is parked")
                        .agent_mut()
                        .body
                        .nursery
                        .adopt(address, thread);
                } else {
                    let started = retained.remove(&id).expect("a non-live helper is retained");
                    let (state, _) = folded(id);
                    let address = retained_address(&fleet, &parent, id, started, state);
                    assembled
                        .owners
                        .get_mut(&parent_id)
                        .expect("parent is parked")
                        .agent_mut()
                        .body
                        .nursery
                        .retain(address);
                }
            }
        }
        assembled
    }
}

fn pending_seed(state: &ControlState) -> Option<(PostId, Input)> {
    let mut pending = state.mail().pending();
    let (id, post) = pending.next()?;
    assert!(
        pending.next().is_none(),
        "reconciliation retains at most one staged seed"
    );
    let Sender::Seed(kind) = &post.sender else {
        unreachable!("reconciliation retains only the reserved seed")
    };
    Some((
        id,
        Input::Seed {
            kind: *kind,
            text: post.text.clone(),
        },
    ))
}

fn retained_address(
    fleet: &Fleet,
    parent: &AgentAddress,
    id: AgentId,
    started: Started,
    state: ControlState,
) -> AgentAddress {
    let terms = Parent::of(parent).terms(&fleet.launch.policy, &fleet.registry.root);
    let mailbox = AgentMailbox::new(
        AgentIdentity {
            id,
            name: started.name.into(),
            started: Instant::now(),
            parent: Some(parent.clone()),
            fuel: terms.fuel,
            home: terms.home,
            admission: terms.admission,
            returns: terms.returns,
            journal: fleet.log.emitter(id),
            barrier: fleet.barrier.clone(),
        },
        state,
        None,
    );
    mailbox.address().clone()
}

pub(crate) struct AssembledRun {
    fleet: Arc<Fleet>,
    owners: BTreeMap<AgentId, Waiting>,
    handed_off: bool,
}

impl AssembledRun {
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn was_resumed(&self) -> bool {
        self.owners
            .values()
            .next()
            .is_some_and(Waiting::was_resumed)
    }

    pub(crate) fn fleet(&self) -> &Arc<Fleet> {
        &self.fleet
    }

    pub(crate) fn restore_timers(&mut self) -> io::Result<()> {
        for owner in self.owners.values_mut() {
            let agent = owner.agent_mut();
            let address = agent.address().clone();
            agent.body.schedules.restore(&address)?;
        }
        Ok(())
    }

    pub(crate) fn activate(&mut self) -> Result<(), Unavailable> {
        let first = self
            .owners
            .iter()
            .find_map(|(&id, owner)| owner.agent().address().parent().is_none().then_some(id))
            .expect("a launch has an open human root");
        self.fleet.log.check_available()?;
        if self
            .owners
            .values()
            .any(|owner| !owner.agent().seam().is_synced())
        {
            return Err(Unavailable::Ended);
        }
        self.owners[&first].attach()?;
        for (&id, owner) in &self.owners {
            if id != first {
                owner.attach()?;
            }
        }
        for owner in self.owners.values_mut().rev() {
            owner.activate()?;
        }
        self.handed_off = true;
        self.owners.clear();
        Ok(())
    }

    pub(crate) fn abort(&mut self) -> Vec<String> {
        self.fleet.registry.exit_run(RootCause::Cancelled);
        for owner in self.owners.values_mut() {
            owner.disconnect();
        }
        let mut failures = Vec::new();
        for owner in self.owners.values_mut().rev() {
            failures.extend(owner.discard(Cause::Cancelled));
        }
        self.owners.clear();
        self.handed_off = true;
        failures.extend(self.fleet.join_children());
        failures
    }
}

impl Drop for AssembledRun {
    fn drop(&mut self) {
        if !self.handed_off {
            let _failures = self.abort();
        }
    }
}
