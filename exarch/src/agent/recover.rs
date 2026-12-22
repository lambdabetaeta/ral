//! Preflight reads and boots; assembly wires owners without releasing them.

use super::build::{FIRST_ID, Parent, PreparedAgent, unstarted};
use super::fleet::{Fleet, PreparedFleet, Registry};
use super::location::Location;
use super::nursery::{Joined, Teardown};
use super::spawn::PendingOwner;
use super::{LaunchConfig, LaunchEngine};
use crate::bus::{AgentAddress, AgentIdentity, AgentLog, AgentMailbox, Input, Publisher, Run};
use crate::provider::Provider;
use crate::record::context::Context;
use crate::record::recover::{Due, Outcome, ResumeOptions, ValidatedTree, instant};
use crate::record::{
    AgentId, Cause, Decision, PostId, Replay, Resumed, ScheduleOrigin, Sender, Started, Unavailable,
};
use crate::schedule::{CronSchedule, Trigger};
use ral_core::process::{RootCause, SessionScope};
use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use std::time::Instant;

/// Everything acquired before the run's head is written.
pub(crate) struct PreparedRun {
    fleet: PreparedFleet,
    owners: BTreeMap<AgentId, PreparedAgent>,
    resumed: BTreeMap<AgentId, Resumed>,
    /// Every recorded helper's birth line, parent and head, to address the retained ones.
    helpers: BTreeMap<AgentId, (u64, AgentId, Started)>,
}

/// Whether `agent` can be reopened, and which of its bookings are due.
pub(crate) fn reopenable(id: AgentId, replay: &Replay, options: &ResumeOptions) -> io::Result<Due> {
    let started = &replay.head(id).started;
    let control = replay.control(id);
    let unusable = |what: String| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("agent {id} ({}) {what}", started.name),
        )
    };
    started
        .grants
        .open()
        .map_err(|why| unusable(format!("has unusable recorded grants: {}", why.plain())))?;
    let selected = control.model().selected();
    if [&selected.account, &selected.service, &selected.model]
        .into_iter()
        .any(|field| field.trim().is_empty())
    {
        return Err(unusable(
            "has a recorded selection without an account, service or model".into(),
        ));
    }
    let now =
        instant(options.now).ok_or_else(|| io::Error::other("resume time is out of range"))?;
    let mut due = Due::new();
    for (label, schedule) in control.schedules().iter() {
        if instant(schedule.next_unix_ms).is_none() {
            return Err(unusable(format!(
                "has booking {label:?} with an out-of-range due time"
            )));
        }
        let trigger = schedule
            .cron
            .as_ref()
            .map(|expr| {
                CronSchedule::parse(expr)
                    .map(|schedule| Trigger::Cron {
                        schedule,
                        expr: expr.clone(),
                    })
                    .map_err(|why| {
                        unusable(format!(
                            "has booking {label:?} with invalid cron {expr:?}: {:?}",
                            why.cause
                        ))
                    })
            })
            .transpose()?;
        if schedule.next_unix_ms > options.now
            || (schedule.origin == ScheduleOrigin::ProviderReset && !options.resume_on_reset)
        {
            continue;
        }
        let next = trigger
            .map(|trigger| {
                trigger
                    .next_after(now)
                    .and_then(|at| u64::try_from(at.as_millisecond()).ok())
                    .filter(|&next| next > options.now)
                    .ok_or_else(|| {
                        unusable(format!(
                            "has booking {label:?} with no successor after the resume time"
                        ))
                    })
            })
            .transpose()?;
        due.push((label.into(), next));
    }
    Ok(due)
}

/// Acquire what every open agent needs, writing nothing. A root that cannot
/// reopen fails the resume; a helper that cannot is `Lost`, and its descendants
/// are never booted.
pub(crate) fn preflight(
    cfg: LaunchConfig,
    system: String,
    engine: LaunchEngine,
    provider: &Arc<Provider>,
    tree: &ValidatedTree,
    options: &ResumeOptions,
) -> io::Result<(PreparedRun, BTreeMap<AgentId, Outcome>)> {
    if !matches!(engine, LaunchEngine::Identity { .. }) || cfg.tools.is_empty() {
        return Err(io::Error::other(
            "resume needs an in-process launch with harness tools",
        ));
    }
    let replay = &tree.replay;
    let open = || replay.forest().iter().filter(|(_, node)| node.is_open());
    let first_root = open()
        .find_map(|(id, node)| node.lineage.parent().is_none().then_some(id))
        .ok_or_else(|| io::Error::other("no open human root to resume"))?;
    let (fleet, first_engine) = Fleet::prepare(
        cfg,
        system,
        engine,
        &crate::ENGINE_DEFINITIONS,
        replay.head(first_root).started.grants.clone(),
    )?;
    let recipe = fleet.launch.recipe();
    let mut first_engine = Some(first_engine);
    let mut owners = BTreeMap::<AgentId, PreparedAgent>::new();
    let mut resumed = BTreeMap::new();
    let mut outcomes = BTreeMap::new();
    // Ascending ID: a parent comes before its children.
    for (id, node) in open() {
        let parent = node.lineage.parent();
        let above = match parent {
            None => Parent::Human,
            Some(parent) => match owners.get(&parent) {
                Some(owner) => Parent::Helper {
                    home: &owner.terms.home,
                    fuel: owner.terms.fuel,
                },
                None => continue,
            },
        };
        let terms = above.terms(&fleet.launch.policy, &fleet.registry.root);
        let started = &replay.head(id).started;
        let opened = reopenable(id, replay, options)
            .map_err(|why| why.to_string())
            .and_then(|due| {
                let name = fleet
                    .registry
                    .name(&started.name)
                    .map_err(|why| why.to_string())?;
                let saved = replay.control(id).model().selected();
                let chosen = if parent.is_none() || saved == provider.selected() {
                    provider.clone()
                } else {
                    fleet.launch.policy.bureau.reopen(saved)?
                };
                let grants = started.grants.clone();
                let engine = match first_engine.take_if(|_| id == first_root) {
                    Some(engine) => engine,
                    None => fleet
                        .launch
                        .location
                        .make(recipe.fresh(grants.clone(), parent.is_none()))
                        .map_err(|why| unstarted(why, fleet.launch.run_dir()).to_string())?,
                };
                let owner = PreparedAgent::new(
                    &fleet.launch,
                    &recipe,
                    name,
                    id,
                    parent.is_some(),
                    terms,
                    engine,
                    chosen,
                    grants,
                )
                .map_err(|why| why.plain())?;
                Ok((owner, due))
            });
        match opened {
            Ok((owner, due)) => {
                outcomes.insert(
                    id,
                    Outcome::Ready {
                        selected: Box::new(owner.started.selected.clone()),
                        system: owner.system.clone(),
                        due,
                    },
                );
                let turn = replay.context(id).and_then(Context::current_turn);
                resumed.insert(
                    id,
                    Resumed {
                        turn: turn.unwrap_or(0),
                        bytes: replay.written().end,
                    },
                );
                owners.insert(id, owner);
            }
            Err(why) if parent.is_some() => {
                outcomes.insert(id, Outcome::Lost(why));
            }
            Err(why) => {
                return Err(io::Error::other(format!("cannot resume agent {id}: {why}")));
            }
        }
    }
    let helpers = replay
        .forest()
        .iter()
        .filter_map(|(id, node)| {
            let parent = node.lineage.parent()?;
            Some((id, (node.birth, parent, replay.head(id).started.clone())))
        })
        .collect();
    Ok((
        PreparedRun {
            fleet,
            owners,
            resumed,
            helpers,
        },
        outcomes,
    ))
}

impl PreparedRun {
    pub(super) fn found(fleet: PreparedFleet, root: PreparedAgent) -> Self {
        Self {
            fleet,
            owners: BTreeMap::from([(FIRST_ID, root)]),
            resumed: BTreeMap::new(),
            helpers: BTreeMap::new(),
        }
    }

    pub(crate) fn registry(&self) -> &Arc<Registry> {
        &self.fleet.registry
    }

    pub(crate) fn publisher(&self) -> &Arc<Publisher> {
        &self.fleet.bus
    }

    pub(crate) fn root_scope(&self) -> &SessionScope {
        &self.fleet.registry.root
    }

    pub(crate) fn founding(&self) -> Decision {
        let root = &self.owners[&FIRST_ID];
        let launch = &self.fleet.launch;
        Decision::Found {
            started: root.started.clone(),
            resumable: matches!(launch.location, Location::Identity { .. })
                && !launch.policy.tools.is_empty(),
            system: root.system.clone(),
        }
    }

    #[cfg(test)]
    pub(super) fn probe_grants(&self, id: AgentId) -> ral_core::protocol::RecordedGrants {
        self.owners[&id]
            .engine
            .read(|engine| engine.recorded_grants())
            .expect("an uninstalled recovery engine reports its grants")
    }

    /// The founded root, attached and on its engine, but driven by no thread.
    #[cfg(test)]
    pub(super) fn drive_found(mut self) -> io::Result<super::Agent> {
        let founding = self.founding();
        let owner = self
            .owners
            .remove(&FIRST_ID)
            .expect("founding has its root");
        let dir = self.fleet.launch.run_dir();
        let (run, commit) = Run::found(dir, self.root_scope(), self.publisher().clone(), founding)?;
        let log = AgentLog::born(run.emitter(FIRST_ID), dir, &owner.started, &commit, None);
        let fleet = self.fleet.install(run);
        owner.attempt();
        let mailbox = AgentMailbox::new(owner.identity(&fleet, None), None);
        let (pending, thread) = owner.into_owner(fleet, mailbox, log, None);
        let (mut agent, engine) = pending.unlaunched();
        drop(thread);
        super::testkit::attach(&agent);
        engine.install(agent.address(), 0);
        agent.state = super::EngineState::Live { engine };
        Ok(agent)
    }

    /// `contexts` holds every open agent's, `seeds` the post each seeded one awaits.
    pub(crate) fn assemble(
        self,
        run: Arc<Run>,
        mut contexts: BTreeMap<AgentId, Context>,
        seeds: &[(AgentId, PostId)],
    ) -> Assembled {
        let Self {
            fleet,
            owners,
            resumed,
            helpers,
        } = self;
        let fleet = fleet.install(run);
        // Declared first, so that unwinding drops every owner before joining a thread.
        let mut threads = BTreeMap::<AgentId, (AgentAddress, Joined<Teardown>)>::new();
        let mut assembled = Assembled {
            fleet: fleet.clone(),
            owners: BTreeMap::new(),
        };
        for (id, prepared) in owners {
            let parent = helpers.get(&id).map(|&(_, parent, _)| {
                fleet
                    .registry
                    .get(parent)
                    .expect("parents are assembled first")
            });
            let initial = seeds
                .iter()
                .find(|(agent, _)| *agent == id)
                .map(|&(_, post)| (post, seed_input(&fleet.log, id, post)));
            let log = AgentLog::recovered(
                fleet.log.emitter(id),
                &prepared.started,
                contexts.remove(&id).expect("an open life has a context"),
            );
            prepared.attempt();
            let mailbox = AgentMailbox::new(prepared.identity(&fleet, parent), initial);
            let (owner, thread) =
                prepared.into_owner(fleet.clone(), mailbox, log, resumed.get(&id).copied());
            threads.insert(id, (owner.agent().address().clone(), thread));
            assembled.owners.insert(id, owner);
        }
        let retained = fleet
            .log
            .retained_helpers()
            .expect("a newly installed run is readable");
        let mut children: Vec<_> = threads
            .keys()
            .copied()
            .chain(retained)
            .filter_map(|id| {
                helpers
                    .get(&id)
                    .map(|(birth, parent, started)| (*birth, id, *parent, started))
            })
            .collect();
        // A nursery lists in birth order, so that a name finds the newest.
        children.sort_unstable_by_key(|&(birth, ..)| birth);
        for (_, id, parent_id, started) in children {
            let parent = assembled
                .owners
                .get_mut(&parent_id)
                .expect("a live or retained helper's parent is open")
                .agent_mut();
            if let Some((address, thread)) = threads.remove(&id) {
                parent.body.nursery.adopt(address, thread);
            } else {
                let address = retained_address(&fleet, parent.address(), id, started);
                parent.body.nursery.retain(address);
            }
        }
        for (address, thread) in threads.into_values() {
            fleet.adopt(address, thread);
        }
        assembled
    }
}

fn seed_input(run: &Run, agent: AgentId, id: PostId) -> Input {
    let post = run.post(agent, id).expect("a seed is pending");
    let Sender::Seed(kind) = post.sender else {
        unreachable!("only a seed is reserved or staged at launch")
    };
    Input::Seed {
        kind,
        text: post.text,
    }
}

fn retained_address(
    fleet: &Fleet,
    parent: &AgentAddress,
    id: AgentId,
    started: &Started,
) -> AgentAddress {
    let terms = Parent::of(parent).terms(&fleet.launch.policy, &fleet.registry.root);
    AgentAddress::new(AgentIdentity {
        id,
        name: started.name.as_str().into(),
        started: Instant::now(),
        parent: Some(parent.clone()),
        fuel: terms.fuel,
        home: terms.home,
        admission: terms.admission,
        returns: terms.returns,
        journal: fleet.log.emitter(id),
    })
}

/// A fleet whose owners are assembled but not started, keyed so that parents
/// come first. Dropping it with an owner still pending aborts the launch.
pub(crate) struct Assembled {
    fleet: Arc<Fleet>,
    owners: BTreeMap<AgentId, PendingOwner>,
}

impl Assembled {
    pub(crate) fn fleet(&self) -> &Arc<Fleet> {
        &self.fleet
    }

    pub(crate) fn restore_timers(&mut self) -> io::Result<()> {
        self.owners
            .values_mut()
            .try_for_each(PendingOwner::restore_timers)
    }

    /// Attach parents first, then start children first.
    pub(crate) fn activate(&mut self) -> Result<(), Unavailable> {
        self.fleet.log.check_available()?;
        self.owners.values().try_for_each(PendingOwner::attach)?;
        while let Some((id, owner)) = self.owners.pop_last() {
            if let Err((owner, why)) = owner.activate() {
                self.owners.insert(id, owner);
                return Err(why);
            }
        }
        Ok(())
    }

    /// End a launch that will not complete; nothing once every owner has started.
    pub(crate) fn abort(&mut self) -> Vec<String> {
        if self.owners.is_empty() {
            return Vec::new();
        }
        self.fleet.registry.exit_run(RootCause::Cancelled);
        let mut failures = Vec::new();
        // Children first: a parent's teardown joins its children's threads.
        while let Some((_, owner)) = self.owners.pop_last() {
            failures.extend(owner.abort(Cause::Cancelled));
        }
        failures.extend(self.fleet.join_children());
        failures
    }
}

impl Drop for Assembled {
    fn drop(&mut self) {
        let _failures = self.abort();
    }
}
