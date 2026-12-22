//! A birth prepares the engine and thread before it changes the run.

use super::build::{FIRST_ID, FIRST_NAME, Parent, PreparedAgent};
use super::fleet::{Fleet, Name, PreparedFleet};
use super::nursery::{Joined, Teardown};
use super::{Agent, Body, EngineState, engine::Engine};
use crate::bus::{
    AgentAddress, AgentLog, DismissError, Hand, InheritanceSeeds, Then, WORKER_PANIC_PREFIX,
    panic_msg,
};
use crate::enquiry::{Selection, Start};
use crate::failure::{AgentFailure, ExarchFailure};
use crate::provider::Provider;
use crate::record::{
    AgentId, Birth, BirthKind, Cause, Display, Forensic, Memory, NonEmpty, PostId, Presentation,
    Resumed, Transient, Unavailable, act_line,
};
use ral_core::error::Error;
use ral_core::fact::Reason;
use ral_core::process::CancelCause;
use ral_core::protocol::{Origin, RecordedGrants};
use std::io;
use std::sync::{
    Arc,
    mpsc::{SyncSender, sync_channel},
};
use std::thread;

/// A thread awaiting the agent it will attend; dropping the sender ends it.
pub(super) fn park(id: AgentId) -> io::Result<(SyncSender<Agent>, Joined<Teardown>)> {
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
    Ok((sender, Joined::new(thread)))
}

fn hand_off(sender: &SyncSender<Agent>, agent: Agent) {
    assert!(
        sender.send(agent).is_ok(),
        "the joined thread awaits its owner"
    );
}

/// Assembled but not started.
pub(crate) struct PendingOwner {
    /// Vacated once the agent is started or aborted.
    held: Option<Box<Held>>,
    resumed: Option<Resumed>,
}

struct Held {
    agent: Agent,
    engine: Engine,
    sender: SyncSender<Agent>,
}

impl PendingOwner {
    pub(super) fn new(
        agent: Agent,
        engine: Engine,
        sender: SyncSender<Agent>,
        resumed: Option<Resumed>,
    ) -> Self {
        Self {
            held: Some(Box::new(Held {
                agent,
                engine,
                sender,
            })),
            resumed,
        }
    }

    pub(super) fn agent(&self) -> &Agent {
        &self.held.as_ref().expect("the owner is pending").agent
    }

    pub(super) fn agent_mut(&mut self) -> &mut Agent {
        &mut self.held.as_mut().expect("the owner is pending").agent
    }

    fn take(&mut self) -> Held {
        *self.held.take().expect("the owner is pending")
    }

    pub(crate) fn restore_timers(&mut self) -> io::Result<()> {
        let agent = self.agent_mut();
        let address = agent.address().clone();
        agent.body.schedules.restore(&address)
    }

    pub(crate) fn attach(&self) -> Result<(), Unavailable> {
        let agent = self.agent();
        let address = agent.address();
        agent.seam().attach(
            address.name().to_owned(),
            address.parent().map(AgentAddress::id),
            self.resumed,
            address.scope_node(),
        )
    }

    /// Admit once more, install the engine, hand the agent to its thread.
    pub(crate) fn activate(mut self) -> Result<(), (Self, Unavailable)> {
        let agent = self.agent();
        if let Err(why) = agent.seam().admit(agent.address().scope_node()) {
            return Err((self, why));
        }
        let Held {
            mut agent,
            engine,
            sender,
        } = self.take();
        engine.install(agent.address(), 0);
        agent.state = EngineState::Live { engine };
        hand_off(&sender, agent);
        Ok(())
    }

    pub(crate) fn abort(mut self, cause: Cause) -> Vec<String> {
        self.discard(cause)
    }

    fn discard(&mut self, cause: Cause) -> Vec<String> {
        if self.held.is_none() {
            return Vec::new();
        }
        let Held {
            agent,
            engine,
            sender,
        } = self.take();
        drop(sender);
        drop(engine);
        if agent.fleet.log.closed_at(agent.id()).is_none() && agent.seam().fault().is_none() {
            agent
                .fleet
                .registry
                .exit_root(agent.address().root().id(), cause.clone());
        }
        finish(agent, cause).failures
    }

    /// The agent and its uninstalled engine, for a test that drives them itself.
    #[cfg(test)]
    pub(super) fn unlaunched(mut self) -> (Agent, Engine) {
        let Held { agent, engine, .. } = self.take();
        (agent, engine)
    }
}

impl Drop for PendingOwner {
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
        let grants = first.read(|t| t.recorded_grants()).map_err(|why| {
            io::Error::other(super::EngineLost::starting(&why, self.launch.run_dir()))
        })?;
        let root = PreparedAgent::new(
            &self.launch,
            &self.launch.recipe(),
            name,
            FIRST_ID,
            false,
            terms,
            first,
            provider,
            grants,
        )
        .map_err(io::Error::other)?;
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
        let _certified = agent.fleet.log.certify(close);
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

/// `E` is why a birth wrote nothing.
pub(crate) enum BirthError<E = Error> {
    Refused(E),
    Committed { id: AgentId, cause: Unavailable },
}

fn agent_failure(cause: AgentFailure) -> Error {
    Error::new(Reason::host(&ExarchFailure::Agent(cause)))
}

fn unavailable(why: &Unavailable) -> Error {
    Error::new(Reason::host(&ExarchFailure::Recording(why.failure())))
}

/// Boot a child of `parent`, or of the human.
fn prepare(
    fleet: &Fleet,
    parent: Option<&AgentAddress>,
    id: AgentId,
    name: Name,
    provider: Arc<Provider>,
    origin: Origin,
) -> Result<PreparedAgent, Error> {
    let recipe = fleet.launch.recipe();
    let engine = fleet.launch.location.make(origin).map_err(Error::from)?;
    let grants = engine
        .read(|t| t.recorded_grants())
        .map_err(|why| super::engine::failure(crate::failure::EngineStep::Starting, &why))?;
    let terms = parent
        .map_or(Parent::Human, Parent::of)
        .terms(&fleet.launch.policy, &fleet.registry.root);
    PreparedAgent::new(
        &fleet.launch,
        &recipe,
        name,
        id,
        parent.is_some(),
        terms,
        engine,
        provider,
        grants,
    )
}

/// Child construction runs on the actor's thread without borrowing its engine.
pub(crate) fn helper(
    fleet: &Arc<Fleet>,
    actor: &AgentAddress,
    body: &mut Body,
    Start { spec, parent }: Start,
    rows: impl FnOnce(AgentId) -> Vec<Presentation>,
) -> Result<AgentAddress, BirthError> {
    let (child, inheritance) = (|| {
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
        let inheritance = (spec.memory == Memory::Mnemon).then(|| body.log.prepare_inheritance());
        let origin = Origin::Child(parent);
        let child = prepare(fleet, Some(actor), id, name, provider, origin)?;
        Ok((child, inheritance))
    })()
    .map_err(BirthError::Refused)?;
    let (inherited, seeds) = inheritance.unzip();
    let kind = BirthKind::Helper {
        task: spec.prompt,
        inherited,
    };
    let rows = rows(child.id);
    birth(fleet, actor, body, child, kind, seeds, rows).map_err(|why| match why {
        BirthError::Refused(why) => BirthError::Refused(unavailable(&why)),
        BirthError::Committed { id, cause } => BirthError::Committed { id, cause },
    })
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
    let prepared = requested
        .map_or_else(
            || Ok(fleet.registry.unnamed()),
            |name| {
                fleet
                    .registry
                    .name(&name)
                    .map_err(|why| agent_failure(why.failure()))
            },
        )
        .and_then(|name| {
            let origin = fleet.launch.recipe().fresh(RecordedGrants::default(), true);
            prepare(fleet, None, id, name, body.client.clone(), origin)
        });
    let refused = match prepared {
        Ok(child) => {
            let (kind, seeds) = match memory {
                Memory::Amnemon => (BirthKind::New { command: post }, None),
                Memory::Mnemon => {
                    let (inherited, seeds) = body.log.prepare_inheritance();
                    let kind = BirthKind::Branch {
                        command: post,
                        inherited,
                    };
                    (kind, Some(seeds))
                }
            };
            let (verb, name) = (kind.act(), &child.started.name);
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
            match birth(fleet, &actor, body, child, kind, seeds, rows) {
                // A cut actor has nobody to tell.
                Ok(_) | Err(BirthError::Refused(Unavailable::Ended)) => return Ok(()),
                Err(BirthError::Committed { cause, .. }) => return Err(cause),
                Err(BirthError::Refused(why)) => unavailable(&why),
            }
        }
        Err(why) => why,
    };
    let failure = Forensic::Error {
        text: format!("could not open a session: {refused}"),
    };
    drop(hand.take(Then::Nothing, vec![Presentation::from(failure).into()])?);
    Ok(())
}

fn birth(
    fleet: &Arc<Fleet>,
    actor: &AgentAddress,
    body: &mut Body,
    child: PreparedAgent,
    kind: BirthKind,
    seeds: Option<InheritanceSeeds>,
    rows: Vec<Presentation>,
) -> Result<AgentAddress, BirthError<Unavailable>> {
    let id = child.id;
    let decided = Birth {
        child: id,
        actor: actor.id(),
        started: child.started.clone(),
        kind,
        system: child.system.clone(),
        rows,
    };
    let helper = decided.lineage().parent().is_some();
    child.attempt();
    let identity = child.identity(fleet, helper.then(|| actor.clone()));
    let context = decided.inherited().map(|_| body.log.context_mut());
    let (mailbox, commit) = actor
        .birth(identity, decided, context)
        .map_err(BirthError::Refused)?;
    let log = AgentLog::born(
        fleet.log.emitter(id),
        fleet.launch.run_dir(),
        &child.started,
        &commit,
        seeds,
    );
    let (owner, thread) = child.into_owner(fleet.clone(), mailbox, log, None);
    let address = owner.agent().address().clone();
    if helper {
        body.nursery.adopt(address.clone(), thread);
    } else {
        fleet.adopt(address.clone(), thread);
    }
    #[cfg(any(test, feature = "test-util"))]
    crate::crash::hit(crate::crash::Point::BirthBound);
    let activated = match fleet
        .log
        .certify(commit.number())
        .and_then(|()| owner.attach())
    {
        Ok(()) => owner.activate(),
        Err(why) => Err((owner, why)),
    };
    if let Err((owner, cause)) = activated {
        body.failures.extend(owner.abort(Cause::Ended));
        return Err(BirthError::Committed { id, cause });
    }
    Ok(address)
}

/// `true` once the helper's close is written and certified, `false` if it had
/// already ended.
pub(crate) fn dismiss(
    fleet: &Fleet,
    actor: &AgentAddress,
    body: &mut Body,
    helper: &AgentAddress,
    rows: impl FnOnce(bool) -> NonEmpty<Presentation>,
) -> Result<bool, DismissError> {
    let id = helper.id();
    let dismissed = if body.nursery.holds(id) {
        actor.dismiss(helper, rows)?
    } else {
        drop(
            body.log
                .seam()
                .commit(rows(false))
                .map_err(DismissError::NotDismissed)?,
        );
        false
    };
    if !dismissed && let Some(close) = fleet.log.closed_at(id) {
        fleet
            .log
            .certify(close)
            .map_err(DismissError::NotDismissed)?;
        helper.scope_node().cancel(CancelCause::Cancelled);
        helper.wake();
    }
    body.failures.extend(body.nursery.join(id));
    Ok(dismissed)
}

#[cfg(test)]
pub(super) fn attend_test(agent: Agent) -> io::Result<Joined<Teardown>> {
    let (sender, thread) = park(agent.id())?;
    hand_off(&sender, agent);
    Ok(thread)
}

#[cfg(test)]
pub(super) fn launch_test(agent: Agent) -> io::Result<()> {
    let fleet = agent.fleet.clone();
    let address = agent.address().clone();
    let (sender, thread) = park(agent.id())?;
    fleet.adopt(address, thread);
    hand_off(&sender, agent);
    Ok(())
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
