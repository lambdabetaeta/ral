//! Preflight reads and boots; assembly connects owners without releasing them.

use super::build::{FIRST_ID, PreparedAgent, unstarted};
use super::factory::Factory;
use super::fleet::{Fleet, PreparedFleet};
use super::spawn::PendingAgent;
use super::{LaunchConfig, LaunchEngine};
use crate::exarchate::{AgentLog, AgentMailbox, Exarchate};
use crate::failure::{check_name, describe_invalid_agent_name};
use crate::provider::{Provider, Toolset};
use crate::record::context::Context;
use crate::record::recover::{Outcome, ValidatedTree};
use crate::record::{AgentId, Cause, Decision, Replay, Resumed, ShellLocation, Unavailable};
use ral_core::process::{RootCause, SessionScope};
use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

/// Everything acquired before the log's head is written.
pub(crate) struct PreparedExarchate {
    // Declared before `fleet`: the engines end before their scratch is cleared.
    owners: BTreeMap<AgentId, PreparedAgent>,
    fleet: PreparedFleet,
}

impl PreparedExarchate {
    /// Recovery state for each reopened agent.
    pub(crate) fn resumed(&self) -> BTreeMap<AgentId, Resumed> {
        let owners = self.owners.iter();
        owners
            .filter_map(|(&id, owner)| Some((id, owner.resumed?)))
            .collect()
    }
}

/// Whether `agent` can be reopened.
pub(crate) fn reopenable(id: AgentId, replay: &Replay) -> io::Result<()> {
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
    check_name(&started.name).map_err(|name| {
        unusable(format!(
            "cannot be reopened: {}",
            describe_invalid_agent_name(&name)
        ))
    })?;
    Ok(())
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
) -> io::Result<(PreparedExarchate, BTreeMap<AgentId, Outcome>)> {
    let replay = &tree.replay;
    if location(&*engine.factory, &cfg.tools) != *replay.location() {
        return Err(io::Error::other(
            "resume needs a launch for where the exarchate's agents worked",
        ));
    }
    let first_root = (replay.forest().open_roots().next())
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
    for (id, node) in replay.forest().iter().filter(|(_, node)| node.is_open()) {
        let above = match node.lineage.parent() {
            None => None,
            Some(parent) => match owners.get(&parent) {
                Some(owner) => Some(Arc::clone(&owner.who)),
                None => continue,
            },
        };
        let started = &replay.head(id).started;
        let opened = reopenable(id, replay)
            .map_err(|why| why.to_string())
            .and_then(|()| {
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
                        .map_err(|why| {
                            let launch = &fleet.launch;
                            unstarted(&*launch.factory, &why, launch.dir()).to_string()
                        })?,
                };
                let called = started.name.as_str().into();
                let who = match &above {
                    None => fleet.launch.root(id, called, &fleet.scope),
                    Some(above) => (fleet.launch).helper(above, id, called, node.lineage.listens()),
                };
                let owner = PreparedAgent::new(&fleet.launch, who, engine, chosen, grants)
                    .map_err(|why| why.plain())?;
                Ok(owner)
            });
        match opened {
            Ok(mut owner) => {
                outcomes.insert(
                    id,
                    Outcome::Ready {
                        selected: Box::new(owner.started.selected.clone()),
                        system: owner.system.clone(),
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
    Ok((PreparedExarchate { owners, fleet }, outcomes))
}

/// Where agents with these engines and tools work.
fn location(factory: &dyn Factory, tools: &Toolset) -> ShellLocation {
    if tools.is_empty() {
        ShellLocation::Chat
    } else {
        factory.location()
    }
}

impl PreparedExarchate {
    pub(super) fn start(fleet: PreparedFleet, root: PreparedAgent) -> Self {
        Self {
            fleet,
            owners: BTreeMap::from([(FIRST_ID, root)]),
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
        let dir = self.fleet.launch.dir();
        let (exarchate, commit) = Exarchate::start(dir, self.root_scope(), starting)?;
        let fleet = self.fleet.install(exarchate);
        let mailbox = AgentMailbox::new(Arc::clone(&owner.who), Arc::clone(&fleet.exarchate));
        let dir = fleet.launch.dir();
        let log = AgentLog::born(mailbox.emitter(), dir, &owner.started, &commit, None);
        let (mut agent, engine) = owner.into_owner(fleet, mailbox, log).unlaunched();
        super::testkit::attach(&agent);
        engine.install(agent.address(), 0, &agent.fleet);
        agent.state = super::EngineState::Live { engine };
        Ok(agent)
    }

    /// `contexts` holds every open agent's.
    pub(crate) fn assemble(
        self,
        exarchate: Arc<Exarchate>,
        mut contexts: BTreeMap<AgentId, Context>,
    ) -> Assembled {
        let Self { fleet, owners } = self;
        let fleet = fleet.install(exarchate);
        let mut assembled = Assembled {
            fleet: fleet.clone(),
            owners: BTreeMap::new(),
        };
        for (id, prepared) in owners {
            let mailbox =
                AgentMailbox::new(Arc::clone(&prepared.who), Arc::clone(&fleet.exarchate));
            let log = AgentLog::recovered(
                mailbox.emitter(),
                &prepared.started,
                contexts.remove(&id).expect("an open life has a context"),
            );
            let owner = prepared.into_owner(fleet.clone(), mailbox, log);
            assembled.owners.insert(id, owner);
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

    /// Attach parents first, then start children first.
    pub(crate) fn activate(&mut self) -> Result<(), Unavailable> {
        self.fleet.exarchate.health()?;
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
        self.fleet.exarchate.end(RootCause::Cancelled);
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
