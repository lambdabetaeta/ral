//! A birth prepares the engine and thread before it changes the run.

use super::build::{FIRST_ID, FIRST_NAME, Parent, PreparedAgent};
use super::fleet::{Fleet, PreparedFleet};
use super::nursery::{Joined, Teardown};
use super::{Agent, Body, EngineState, engine::Engine};
use crate::bus::{AgentAddress, AgentMessage, Hand, Input, Then, WORKER_PANIC_PREFIX, panic_msg};
use crate::enquiry::{Selection, Start};
use crate::failure::{AgentFailure, ExarchFailure};
use crate::provider::Provider;
use crate::record::{
    AgentId, AgentLog, Cause, Commit, ControlState, Display, EnquiryAction, Forensic,
    InheritanceSeeds, Inherited, Lineage, Memory, NonEmpty, PostId, Record, Resumed, Transient,
    Unavailable, act_line,
};
use ral_core::error::Error;
use ral_core::fact::Reason;
use ral_core::process::{CancelCause, ScopeNode};
use ral_core::protocol::{Origin, RecordedGrants};
use std::io;
use std::sync::{
    Arc,
    mpsc::{SyncSender, sync_channel},
};
use std::thread;

pub(super) struct Parked {
    sender: Option<SyncSender<Agent>>,
    thread: Option<Joined<Teardown>>,
}

pub(super) fn park(id: AgentId) -> io::Result<Parked> {
    let (sender, receipt) = sync_channel(1);
    let thread = thread::Builder::new()
        .name(format!("exarch-agent-{id}"))
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            receipt.recv().map_or_else(
                |_| Teardown {
                    failures: Vec::new(),
                },
                live,
            )
        })?;
    Ok(Parked {
        sender: Some(sender),
        thread: Some(Joined::new(thread)),
    })
}

impl Parked {
    pub(super) fn take_thread(&mut self) -> Joined<Teardown> {
        self.thread.take().expect("a parked thread is adopted once")
    }

    pub(super) fn disconnect(&mut self) {
        drop(self.sender.take());
    }

    fn handoff(&mut self, agent: Agent) {
        let sender = self
            .sender
            .take()
            .expect("a parked owner is handed off once");
        assert!(
            sender.send(agent).is_ok(),
            "the joined thread awaits its owner"
        );
    }
}

/// A committed owner that has not yet installed its engine or entered attendance.
pub(super) struct Waiting {
    agent: Option<Agent>,
    engine: Option<Engine>,
    parked: Parked,
    resumed: Option<Resumed>,
}

impl Waiting {
    pub(super) fn new(
        agent: Agent,
        engine: Engine,
        parked: Parked,
        resumed: Option<Resumed>,
    ) -> Self {
        Self {
            agent: Some(agent),
            engine: Some(engine),
            parked,
            resumed,
        }
    }

    pub(super) fn agent(&self) -> &Agent {
        self.agent.as_ref().expect("owner is still parked")
    }

    pub(super) fn agent_mut(&mut self) -> &mut Agent {
        self.agent.as_mut().expect("owner is still parked")
    }

    #[cfg(any(test, feature = "test-util"))]
    pub(super) fn was_resumed(&self) -> bool {
        self.resumed.is_some()
    }

    pub(super) fn take_thread(&mut self) -> Joined<Teardown> {
        self.parked.take_thread()
    }

    pub(super) fn attach(&self) -> Result<(), Unavailable> {
        let agent = self.agent();
        let address = agent.address();
        agent.seam().attach(
            address.name().to_owned(),
            address.parent().map(AgentAddress::id),
            self.resumed,
            address.scope_node(),
        )
    }

    pub(super) fn activate(&mut self) -> Result<(), Unavailable> {
        let agent = self.agent.as_mut().expect("owner is still parked");
        agent.seam().admit(agent.address().scope_node())?;
        self.engine
            .as_ref()
            .expect("a parked owner has an engine")
            .install(agent.address(), 0);
        agent.state = EngineState::Live {
            engine: self.engine.take().expect("a parked owner has an engine"),
        };
        self.parked
            .handoff(self.agent.take().expect("owner is still parked"));
        Ok(())
    }

    pub(super) fn disconnect(&mut self) {
        self.parked.disconnect();
    }

    pub(super) fn discard(&mut self, reason: Cause) -> Vec<String> {
        self.disconnect();
        drop(self.engine.take());
        self.agent.take().map_or_else(Vec::new, |agent| {
            if agent.fleet.log.closed_at(agent.id()).is_none() && agent.seam().fault().is_none() {
                agent
                    .fleet
                    .registry
                    .exit_root(agent.address().root().id(), reason.clone());
            }
            finish(agent, reason).failures
        })
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let _failures = self.discard(Cause::Ended);
    }
}

impl PreparedFleet {
    pub(crate) fn found(
        self,
        first: Engine,
        provider: Arc<Provider>,
    ) -> io::Result<super::recover::PreparedRun> {
        let name = self
            .registry
            .name(FIRST_NAME)
            .map_err(|why| io::Error::other(why.to_string()))?;
        let terms = Parent::Human.terms(&self.launch.policy, &self.registry.root);
        let resumable = matches!(
            self.launch.location,
            super::location::Location::Identity { .. }
        ) && !self.launch.policy.tools.is_empty();
        let grants = first.read(|t| t.recorded_grants()).map_err(|why| {
            io::Error::other(super::EngineLost::starting(&why, self.launch.run_dir()))
        })?;
        let root = PreparedAgent::new(
            &self.launch,
            &self.launch.recipe(),
            name,
            FIRST_ID,
            Lineage::Found { resumable },
            terms,
            first,
            provider,
            grants,
        )
        .map_err(io::Error::other)?;
        root.attempt();
        Ok(super::recover::PreparedRun::found(self, root))
    }
}

fn live(mut agent: Agent) -> Teardown {
    let reason = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| agent.run()))
        .unwrap_or_else(|payload| {
            let failure = format!("{WORKER_PANIC_PREFIX}{}", panic_msg(&payload));
            let reason = Cause::Panicked(failure.clone());
            agent.seam().emit_or_end(Forensic::Error { text: failure });
            agent.end_after_work(reason.clone());
            reason
        });
    finish(agent, reason)
}

fn finish(mut agent: Agent, mut reason: Cause) -> Teardown {
    let address = agent.address().clone();
    let writer = agent.seam().clone();
    let publisher = Arc::clone(&agent.fleet.bus);
    if let Some(close) = agent.fleet.log.closed_at(address.id()) {
        let _certified = agent.fleet.log.ensure_synced(close);
    }
    address.scope_node().cancel(CancelCause::Cancelled);
    address.wake();
    let mut teardown = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| agent.teardown()))
        .unwrap_or_else(|payload| {
            let mut failures = std::mem::take(&mut agent.body.failures);
            failures.push(format!("agent teardown panicked: {}", panic_msg(&payload)));
            Teardown { failures }
        });
    if let Some(fault) = writer.fault() {
        reason = fault.cause().clone();
        if !matches!(reason, Cause::Ended | Cause::Cancelled) {
            let text = fault.to_string();
            publisher.transient(address.id(), Transient::Fault { text: text.clone() });
            if !teardown.failures.contains(&text) {
                teardown.failures.push(text);
            }
        }
    }
    drop(agent);
    publisher.transient(
        address.id(),
        Transient::Died {
            reason,
            failures: teardown.failures.clone(),
        },
    );
    if let Some(parent) = address.parent() {
        parent.queue_join(address.id());
    }
    teardown
}

pub(crate) enum BirthError {
    Refused(Error),
    Committed { id: AgentId, cause: Unavailable },
}

fn agent_failure(cause: AgentFailure) -> Error {
    Error::new(Reason::host(&ExarchFailure::Agent(cause)))
}

fn unavailable(why: &Unavailable) -> Error {
    Error::new(Reason::host(&ExarchFailure::Recording(why.failure())))
}

/// An attempted birth keeps its root safe even if the append panics before binding.
struct BirthGuard<'a> {
    fleet: &'a Fleet,
    id: AgentId,
    root: AgentId,
    home: ScopeNode,
    armed: bool,
}

impl Drop for BirthGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Some(close) = self.fleet.log.closed_at(self.id) {
            let _certified = self.fleet.log.ensure_synced(close);
        } else if self.fleet.log.has_head(self.id) {
            self.fleet.registry.exit_root(self.root, Cause::Ended);
        }
        self.home.cancel(CancelCause::Cancelled);
    }
}

/// Child construction runs on the actor's thread without borrowing its engine.
pub(crate) fn helper(
    fleet: &Arc<Fleet>,
    actor: &AgentAddress,
    body: &mut Body,
    Start { spec, parent }: Start,
    rows: impl FnOnce(AgentId) -> Vec<Record>,
) -> Result<AgentAddress, BirthError> {
    let prep = (|| {
        if actor.fuel() == 0 {
            return Err(agent_failure(AgentFailure::NoFuel));
        }
        let id = fleet.log.allocate().map_err(|why| unavailable(&why))?;
        let name = fleet
            .registry
            .name(&spec.name.0)
            .map_err(|why| agent_failure(why.failure()))?;
        let provider = match &spec.model {
            Selection::Inherit => body.client.clone(),
            Selection::Role(role) => fleet.launch.policy.roles.get(role).map_err(agent_failure)?,
        };
        let inheritance = (spec.memory == Memory::Mnemon)
            .then(|| body.log.prepare_inheritance())
            .transpose()
            .map_err(|why| unavailable(&why))?;
        let recipe = fleet.launch.recipe();
        let engine = fleet
            .launch
            .location
            .make(Origin::Child(parent))
            .map_err(Error::from)?;
        let grants = engine
            .read(|t| t.recorded_grants())
            .map_err(|why| super::engine::failure(crate::failure::EngineStep::Starting, &why))?;
        let terms = Parent::of(actor).terms(&fleet.launch.policy, &fleet.registry.root);
        let child = PreparedAgent::new(
            &fleet.launch,
            &recipe,
            name,
            id,
            Lineage::Helper { parent: actor.id() },
            terms,
            engine,
            provider,
            grants,
        )?;
        Ok((child, inheritance))
    })()
    .map_err(BirthError::Refused)?;
    let (child, inheritance) = prep;
    let task = AgentMessage {
        from: actor.id(),
        from_name: actor.name().to_owned(),
        text: spec.prompt,
    };
    let rows = rows(child.id);
    birth(
        fleet,
        actor,
        body,
        child,
        inheritance,
        Some(task),
        None,
        rows,
    )
    .map(|address| address.expect("a helper takes no command"))
}

pub(super) fn human_child(
    fleet: &Arc<Fleet>,
    hand: &mut Hand<'_>,
    post: PostId,
    body: &mut Body,
    memory: Memory,
    requested: Option<String>,
) -> Result<(), Unavailable> {
    let actor = hand.address().clone();
    let id = fleet.log.allocate()?;
    let prep = (|| {
        let name = match requested {
            Some(name) => fleet
                .registry
                .name(&name)
                .map_err(|why| agent_failure(why.failure()))?,
            None => fleet.registry.unnamed(),
        };
        let inheritance = (memory == Memory::Mnemon)
            .then(|| body.log.prepare_inheritance())
            .transpose()
            .map_err(|why| unavailable(&why))?;
        let recipe = fleet.launch.recipe();
        let engine = fleet
            .launch
            .location
            .make(recipe.fresh(RecordedGrants::default(), true))
            .map_err(Error::from)?;
        let grants = engine
            .read(|t| t.recorded_grants())
            .map_err(|why| super::engine::failure(crate::failure::EngineStep::Starting, &why))?;
        let lineage = match memory {
            Memory::Amnemon => Lineage::New { actor: actor.id() },
            Memory::Mnemon => Lineage::Branch { actor: actor.id() },
        };
        let terms = Parent::Human.terms(&fleet.launch.policy, &fleet.registry.root);
        let child = PreparedAgent::new(
            &fleet.launch,
            &recipe,
            name,
            id,
            lineage,
            terms,
            engine,
            body.client.clone(),
            grants,
        )?;
        Ok((child, inheritance))
    })();
    let refused = match prep {
        Ok((child, inheritance)) => {
            let verb = match memory {
                Memory::Amnemon => EnquiryAction::New,
                Memory::Mnemon => EnquiryAction::Branch,
            };
            let name = &child.started.name;
            let rows = vec![
                Display::HarnessCall {
                    verb,
                    subject: Some(name.clone()),
                    payload: String::new(),
                    failed: false,
                }
                .into(),
                Forensic::HarnessResult {
                    text: act_line(verb, Some(name), Some(id), false),
                }
                .into(),
            ];
            match birth(
                fleet,
                &actor,
                body,
                child,
                inheritance,
                None,
                Some(post),
                rows,
            ) {
                Ok(_) => return Ok(()),
                Err(BirthError::Committed { cause, .. }) => return Err(cause),
                Err(BirthError::Refused(why)) => why,
            }
        }
        Err(why) => why,
    };
    let rows = vec![
        Forensic::Error {
            text: format!("could not open a session: {refused}"),
        }
        .into(),
    ];
    if let Some((commit, _)) = hand.take(Then::Nothing, rows)? {
        body.log.advance(&commit);
    }
    Ok(())
}

#[allow(
    clippy::too_many_arguments,
    reason = "the birth takes prepared resources and authored evidence"
)]
fn birth(
    fleet: &Arc<Fleet>,
    actor: &AgentAddress,
    body: &mut Body,
    child: PreparedAgent,
    inherited: Option<(Inherited, InheritanceSeeds)>,
    task: Option<AgentMessage>,
    take: Option<PostId>,
    rows: Vec<Record>,
) -> Result<Option<AgentAddress>, BirthError> {
    let id = child.id;
    let helper = task.is_some();
    child.attempt();
    let started = child.started.clone();
    let (snapshot, seeds) = inherited.map_or((None, None), |(snapshot, seeds)| {
        (Some(snapshot), Some(seeds))
    });
    let system = child.system.clone();
    let home = child.terms.home.clone();
    let mut child = Some(child);
    let mut waiting = None;
    let mut rollback = BirthGuard {
        fleet,
        id,
        root: if helper { actor.root().id() } else { id },
        home,
        armed: true,
    };
    let adopt = |control: ControlState, commit: Commit, slot: Option<(PostId, Input)>| {
        let prepared = child.as_mut().expect("unbound child");
        let log = AgentLog::born(
            fleet.log.emitter(id),
            fleet.launch.run_dir(),
            &prepared.started,
            &commit,
            seeds,
        );
        let parent = helper.then(|| actor.clone());
        let agent = prepared.assemble(fleet.clone(), parent, log, control, slot);
        let PreparedAgent { engine, parked, .. } = child.take().expect("bound child");
        let address = agent.address().clone();
        let owner = waiting.insert(Waiting::new(agent, engine, parked, None));
        let thread = owner.take_thread();
        if helper {
            body.nursery.adopt(address, thread);
        } else {
            fleet.adopt(address, thread);
        }
    };
    let commit = match actor.birth(
        started,
        id,
        task,
        take,
        snapshot.as_ref().map(|rows| (rows, body.log.context())),
        rows,
        system,
        adopt,
    ) {
        Ok(commit) => commit,
        Err(Unavailable::Ended) if take.is_some() => return Ok(None),
        Err(why) => return Err(BirthError::Refused(unavailable(&why))),
    };
    body.log.advance(&commit);
    let owner = waiting
        .as_mut()
        .expect("the committed owner is adopted under the actor's cell");
    let address = owner.agent().address().clone();
    let activated = fleet
        .log
        .sync_through(commit.number())
        .and_then(|()| owner.attach())
        .and_then(|()| owner.activate());
    if let Err(cause) = activated {
        drop(rollback);
        body.failures.extend(owner.discard(Cause::Ended));
        return Err(BirthError::Committed { id, cause });
    }
    rollback.armed = false;
    Ok(Some(address))
}

pub(crate) fn dismiss(
    fleet: &Fleet,
    actor: &AgentAddress,
    body: &mut Body,
    helper: &AgentAddress,
    rows: impl FnOnce(bool) -> NonEmpty<Record>,
    committed: impl FnOnce(),
) -> Result<(), Unavailable> {
    let id = helper.id();
    let dismissed = if body.nursery.holds(id) {
        actor.dismiss(helper, rows, |id| fleet.registry.get(id), committed)?
    } else {
        drop(body.log.seam().commit(rows(false))?);
        false
    };
    if !dismissed && let Some(close) = fleet.log.closed_at(id) {
        fleet.log.ensure_synced(close)?;
        helper.scope_node().cancel(CancelCause::Cancelled);
        helper.wake();
    }
    body.failures.extend(body.nursery.join(id));
    Ok(())
}

#[cfg(test)]
pub(super) fn attend_test(agent: Agent) -> io::Result<Joined<Teardown>> {
    let mut parked = park(agent.id())?;
    let thread = parked.take_thread();
    parked.handoff(agent);
    Ok(thread)
}

#[cfg(test)]
pub(super) fn launch_test(agent: Agent) -> io::Result<()> {
    let fleet = agent.fleet.clone();
    let address = agent.address().clone();
    let mut parked = park(agent.id())?;
    fleet.adopt(address, parked.take_thread());
    parked.handoff(agent);
    Ok(())
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
