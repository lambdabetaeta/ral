//! Preflight reads and boots; assembly connects owners without releasing them.

use super::build::{FIRST_ID, PreparedAgent, unstarted};
use super::factory::Factory;
use super::fleet::{Fleet, PreparedFleet};
use super::nursery::ChildThread;
use super::spawn::PendingAgent;
use super::{LaunchConfig, LaunchEngine};
use crate::bus::{AgentAddress, AgentLog, AgentMailbox, Run};
use crate::failure::{check_name, describe_invalid_agent_name};
use crate::provider::{Provider, Toolset};
use crate::record::context::Context;
use crate::record::recover::{Due, Outcome, ResumeOptions, ValidatedTree, instant};
use crate::record::{
    AgentId, Cause, Decision, Replay, Resumed, ScheduleOrigin, ShellLocation, Unavailable,
};
use crate::schedule::{CronSchedule, Trigger};
use ral_core::process::{RootCause, SessionScope};
use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

/// Everything acquired before the run's head is written.
pub(crate) struct PreparedRun {
    // Declared before `fleet`: the engines end before their scratch is cleared.
    owners: BTreeMap<AgentId, PreparedAgent>,
    fleet: PreparedFleet,
    /// Every recorded agent's name, to address the retained helpers.
    names: BTreeMap<AgentId, Arc<str>>,
}

impl PreparedRun {
    /// Recovery state for each reopened agent.
    pub(crate) fn resumed(&self) -> BTreeMap<AgentId, Resumed> {
        let owners = self.owners.iter();
        owners
            .filter_map(|(&id, owner)| Some((id, owner.resumed?)))
            .collect()
    }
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
    // A place's grants, and a machine's, are for its own engine to judge.
    if matches!(replay.location(), ShellLocation::Here | ShellLocation::Chat) {
        (started.grants.open()).map_err(|why| {
            unusable(format!(
                "has grants this exarch does not read ({}); was this session recorded by another version of exarch?",
                why.plain()
            ))
        })?;
    }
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
        // A look is never missed.
        if schedule.event.is_some()
            || schedule.next_unix_ms > options.now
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
    check_name(&started.name).map_err(|name| {
        unusable(format!(
            "cannot be reopened: {}",
            describe_invalid_agent_name(&name)
        ))
    })?;
    Ok(due)
}

/// Acquire what every open agent needs, writing nothing. A root takes `provider`
/// where the launch names a model, else its recorded one. A root that cannot
/// reopen fails the resume; a helper that cannot is `Lost`, and its descendants
/// are never booted.
pub(crate) fn preflight(
    cfg: LaunchConfig,
    system: String,
    engine: LaunchEngine,
    provider: Option<&Arc<Provider>>,
    tree: &ValidatedTree,
    options: &ResumeOptions,
) -> io::Result<(PreparedRun, BTreeMap<AgentId, Outcome>)> {
    let replay = &tree.replay;
    if location(&*engine.factory, &cfg.tools) != *replay.location() {
        return Err(io::Error::other(
            "resume needs a launch for where the run's agents worked",
        ));
    }
    let open = || replay.forest().iter().filter(|(_, node)| node.is_open());
    let first_root = open()
        .find_map(|(id, node)| node.lineage.parent().is_none().then_some(id))
        .ok_or_else(|| io::Error::other("no open human root to resume"))?;
    let (fleet, first_engine) = Fleet::prepare(
        cfg,
        system,
        engine,
        replay.head(first_root).started.grants.clone(),
    )?;
    let recipe = fleet.launch.recipe();
    let mut first_engine = Some(first_engine);
    let mut owners = BTreeMap::<AgentId, PreparedAgent>::new();
    let mut outcomes = BTreeMap::new();
    // Ascending ID: a parent comes before its children.
    for (id, node) in open() {
        let above = match node.lineage.parent() {
            None => None,
            Some(parent) => match owners.get(&parent) {
                Some(owner) => Some(Arc::clone(&owner.who)),
                None => continue,
            },
        };
        let started = &replay.head(id).started;
        let opened = reopenable(id, replay, options)
            .map_err(|why| why.to_string())
            .and_then(|due| {
                let saved = replay.control(id).model().selected();
                let chosen = match provider {
                    Some(named) if above.is_none() || saved == named.selected() => named.clone(),
                    _ => fleet.launch.policy.provider_source.reopen(saved)?,
                };
                let grants = started.grants.clone();
                let engine = match first_engine.take_if(|_| id == first_root) {
                    Some(engine) => engine,
                    None => fleet
                        .launch
                        .factory
                        .make(
                            recipe.fresh(grants.clone(), above.is_none()),
                            &fleet.launch.policy.stop,
                        )
                        .map_err(|why| unstarted(&why, fleet.launch.run_dir()).to_string())?,
                };
                let called = started.name.as_str().into();
                let who = match &above {
                    None => fleet.launch.root(id, called, &fleet.scope),
                    Some(above) => (fleet.launch).helper(above, id, called, node.lineage.woken()),
                };
                let owner = PreparedAgent::new(&fleet.launch, who, engine, chosen, grants)
                    .map_err(|why| why.plain())?;
                Ok((owner, due))
            });
        match opened {
            Ok((mut owner, due)) => {
                outcomes.insert(
                    id,
                    Outcome::Ready {
                        selected: Box::new(owner.started.selected.clone()),
                        system: owner.system.clone(),
                        due,
                    },
                );
                let turn = replay.context(id).and_then(Context::current_turn);
                owner.before = Some(replay.control(id).model().selected().clone());
                owner.resumed = Some(Resumed {
                    turn: turn.unwrap_or(0),
                    bytes: replay.written().end,
                });
                owners.insert(id, owner);
            }
            Err(why) if above.is_some() => {
                outcomes.insert(id, Outcome::Lost(why));
            }
            Err(why) => {
                return Err(io::Error::other(format!("cannot resume agent {id}: {why}")));
            }
        }
    }
    let names = replay
        .forest()
        .iter()
        .map(|(id, _)| (id, replay.head(id).started.name.as_str().into()))
        .collect();
    Ok((
        PreparedRun {
            owners,
            fleet,
            names,
        },
        outcomes,
    ))
}

/// Where agents with these engines and tools work.
fn location(factory: &dyn Factory, tools: &Toolset) -> ShellLocation {
    if tools.is_empty() {
        ShellLocation::Chat
    } else {
        factory.location()
    }
}

impl PreparedRun {
    pub(super) fn start(fleet: PreparedFleet, root: PreparedAgent) -> Self {
        Self {
            fleet,
            owners: BTreeMap::from([(FIRST_ID, root)]),
            names: BTreeMap::new(),
        }
    }

    pub(crate) fn root_scope(&self) -> &SessionScope {
        &self.fleet.scope
    }

    pub(crate) fn start_decision(&self) -> Decision {
        let root = &self.owners[&FIRST_ID];
        let launch = &self.fleet.launch;
        let location = location(&*launch.factory, &launch.policy.tools);
        Decision::Start {
            started: root.started.clone(),
            tools: location != ShellLocation::Chat,
            returns: launch.policy.returns,
            machine: location == ShellLocation::Machine,
            place: match location {
                ShellLocation::At(place) => Some(place),
                ShellLocation::Here | ShellLocation::Machine | ShellLocation::Chat => None,
            },
            system: root.system.clone(),
        }
    }

    #[cfg(test)]
    pub(super) fn probe_grants(&self, id: AgentId) -> ral_core::protocol::RecordedGrants {
        self.owners[&id]
            .engine
            .read(&self.fleet.launch.policy.stop, |engine| {
                engine.recorded_grants()
            })
            .expect("an uninstalled recovery engine reports its grants")
    }

    /// The started root, attached and on its engine, but driven by no thread.
    #[cfg(test)]
    pub(super) fn drive_start(mut self) -> io::Result<super::Agent> {
        let starting = self.start_decision();
        let owner = self
            .owners
            .remove(&FIRST_ID)
            .expect("a start line has its root");
        let dir = self.fleet.launch.run_dir();
        let (run, commit) = Run::start(dir, self.root_scope(), starting)?;
        let fleet = self.fleet.install(run);
        let mailbox = AgentMailbox::new(Arc::clone(&owner.who), Arc::clone(&fleet.log));
        let dir = fleet.launch.run_dir();
        let log = AgentLog::born(mailbox.emitter(), dir, &owner.started, &commit, None);
        let (pending, thread) = owner.into_owner(fleet, mailbox, log);
        let (mut agent, engine) = pending.unlaunched();
        drop(thread);
        super::testkit::attach(&agent);
        engine.install(agent.address(), 0);
        agent.state = super::EngineState::Live { engine };
        Ok(agent)
    }

    /// `contexts` holds every open agent's.
    pub(crate) fn assemble(
        self,
        run: Arc<Run>,
        mut contexts: BTreeMap<AgentId, Context>,
    ) -> Assembled {
        let Self {
            fleet,
            owners,
            names,
        } = self;
        let fleet = fleet.install(run);
        // Declared first, so that unwinding drops every owner before joining a thread.
        let mut threads = BTreeMap::<AgentId, (AgentAddress, ChildThread)>::new();
        let mut assembled = Assembled {
            fleet: fleet.clone(),
            owners: BTreeMap::new(),
        };
        for (id, prepared) in owners {
            let mailbox = AgentMailbox::new(Arc::clone(&prepared.who), Arc::clone(&fleet.log));
            let log = AgentLog::recovered(
                mailbox.emitter(),
                &prepared.started,
                contexts.remove(&id).expect("an open life has a context"),
            );
            let (owner, thread) = prepared.into_owner(fleet.clone(), mailbox, log);
            threads.insert(id, (owner.agent().address().clone(), thread));
            assembled.owners.insert(id, owner);
        }
        // Each child's parent, and whether events woke it. A nursery lists in birth order,
        // so that a name finds the newest: a parent's births are sequential and IDs only rise.
        let children: BTreeMap<AgentId, (AgentId, bool)> = fleet
            .log
            .retained_helpers()
            .expect("a newly installed run is readable")
            .into_iter()
            .filter_map(|(id, lineage)| Some((id, (lineage.parent()?, lineage.woken()))))
            .chain(threads.iter().filter_map(|(&id, (address, _))| {
                Some((id, (address.who().parent_id()?, address.who().woken())))
            }))
            .collect();
        for (id, (parent, woken)) in children {
            let parent = assembled
                .owners
                .get_mut(&parent)
                .expect("a live or retained helper's parent is open")
                .agent_mut();
            if let Some((address, thread)) = threads.remove(&id) {
                parent.body.nursery.adopt(address, thread);
            } else {
                let name = Arc::clone(&names[&id]);
                let who = (fleet.launch).helper(parent.address().who(), id, name, woken);
                let address = AgentAddress::new(who, Arc::clone(&fleet.log));
                parent.body.nursery.retain(address);
            }
        }
        for (address, thread) in threads.into_values() {
            fleet.adopt(address, thread);
        }
        assembled
    }
}

/// A fleet whose owners are assembled but not started, keyed so that parents
/// come first. Dropping it with an owner still pending aborts the launch.
pub(crate) struct Assembled {
    fleet: Arc<Fleet>,
    owners: BTreeMap<AgentId, PendingAgent>,
}

impl Assembled {
    pub(crate) fn fleet(&self) -> &Arc<Fleet> {
        &self.fleet
    }

    #[cfg(test)]
    pub(super) fn agent(&self, id: AgentId) -> &super::Agent {
        self.owners[&id].agent()
    }

    pub(crate) fn restore_timers(&mut self) -> io::Result<()> {
        self.owners
            .values_mut()
            .try_for_each(PendingAgent::restore_timers)
    }

    /// Attach parents first, then start children first.
    pub(crate) fn activate(&mut self) -> Result<(), Unavailable> {
        self.fleet.log.health()?;
        self.owners.values().try_for_each(PendingAgent::attach)?;
        while let Some(owner) = self.owners.last_entry() {
            owner.get().admit()?;
            owner.remove().activate();
        }
        Ok(())
    }

    /// End a launch that will not complete; nothing once every owner has started.
    pub(crate) fn abort(&mut self) -> Vec<String> {
        if self.owners.is_empty() {
            return Vec::new();
        }
        self.fleet.log.exit_run(RootCause::Cancelled);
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
