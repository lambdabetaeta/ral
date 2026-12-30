//! A birth prepares the engine and thread before it changes the run.

use super::build::{FIRST_ID, FIRST_NAME, PreparedAgent, unstarted};
use super::engine::{Engine, failure};
use super::fleet::{ChildThread, Fleet, PreparedFleet};
use super::listen::listen;
use super::{Agent, Body, EngineState};
use crate::bus::{
    Actor, AgentAddress, AgentLog, FollowUp, NameReservation, OfferedItems, WORKER_PANIC_PREFIX,
    panic_msg,
};
use crate::enquiry::{Selection, Start};
use crate::failure::{AgentFailure, EngineStep, ExarchFailure};
use crate::mcp::Address;
use crate::provider::Provider;
use crate::record::context::Context;
use crate::record::{
    AgentId, BirthKind, Cause, Forensic, Memory, SideRow, Transient, Unavailable, ViewEvent,
};
use ral_core::authority::grant::value::Server;
use ral_core::error::Error;
use ral_core::fact::Reason;
use ral_core::process::Scope;
use ral_core::protocol::{Origin, RecordedGrants};
use ral_core::shell::runtime::no_enquiry_handler;
use std::io;
use std::sync::{
    Arc,
    mpsc::{SyncSender, sync_channel},
};
use std::thread;

/// A thread awaiting the agent it will attend; dropping the sender ends it.
pub(super) fn park(id: AgentId) -> io::Result<(SyncSender<Agent>, ChildThread)> {
    let (sender, receipt) = sync_channel(1);
    let thread = thread::Builder::new()
        .name(format!("exarch-agent-{id}"))
        .stack_size(8 * 1024 * 1024)
        .spawn(move || receipt.recv().map_or_else(|_| Vec::new(), live))?;
    Ok((sender, ChildThread::new(thread)))
}

fn hand_off(sender: &SyncSender<Agent>, agent: Agent) {
    assert!(
        sender.send(agent).is_ok(),
        "the joined thread awaits its owner"
    );
}

/// Assembled but not started. Dropped without [`Self::abort`], as by an unwind,
/// its agent cuts the root, unless its close is already written, and is torn
/// down; then its sender ends the thread.
pub(crate) struct PendingAgent {
    agent: Agent,
    engine: Engine,
    sender: SyncSender<Agent>,
}

impl PendingAgent {
    pub(super) fn new(agent: Agent, engine: Engine, sender: SyncSender<Agent>) -> Self {
        Self {
            agent,
            engine,
            sender,
        }
    }

    #[cfg(test)]
    pub(super) fn agent(&self) -> &Agent {
        &self.agent
    }

    pub(crate) fn restore_timers(&mut self) -> io::Result<()> {
        let address = self.agent.address().clone();
        self.agent.body.schedules.restore(&address)
    }

    /// Tell of the agent's birth, and name its engine in the log, before any owner starts.
    pub(crate) fn attach(&self) -> Result<(), Unavailable> {
        self.agent.emitter().attach()?;
        self.agent.note_engine(&self.engine)
    }

    /// Whether the agent may still start: asked just before [`Self::activate`].
    pub(crate) fn admit(&self) -> Result<(), Unavailable> {
        self.agent.emitter().admit()
    }

    /// Begin what the agent was born to listen to.
    fn listen(&self) {
        let address = self.agent.address();
        let Ok(Some(on)) = address.inspect(|view| view.listening().cloned()) else {
            return;
        };
        // A resume may have narrowed its grants.
        let server = Server::Mcp(on.server.to_string());
        let allowed = self.engine.grants().reaches(server);
        let fleet = Arc::downgrade(&self.agent.fleet);
        let reached = move |server: &Address| {
            allowed && fleet.upgrade().is_some_and(|fleet| fleet.reaches(server))
        };
        let token = Arc::clone(&self.agent.fleet.launch.policy.mcp_token);
        listen(address, on, token, reached);
    }

    /// Install the engine and hand the agent to its thread.
    pub(crate) fn activate(self) {
        self.listen();
        let Self {
            mut agent,
            engine,
            sender,
        } = self;
        engine.install(agent.address(), 0, &agent.fleet);
        agent.state = EngineState::Live { engine };
        hand_off(&sender, agent);
    }

    /// For one that may not start: without its engine it finds itself ended.
    fn disown(self) {
        drop(self.engine);
        hand_off(&self.sender, self.agent);
    }

    pub(crate) fn abort(self, cause: Cause) -> Vec<String> {
        let Self {
            agent,
            engine,
            sender,
        } = self;
        drop(sender);
        drop(engine);
        finish(agent, cause)
    }

    /// The agent and its uninstalled engine, for a test that drives them itself.
    #[cfg(test)]
    pub(super) fn unlaunched(self) -> (Agent, Engine) {
        (self.agent, self.engine)
    }
}

impl PreparedFleet {
    pub(crate) fn start(
        self,
        first: Engine,
        provider: Arc<Provider>,
    ) -> io::Result<super::recover::PreparedRun> {
        let who = self.launch.root(FIRST_ID, FIRST_NAME.into(), &self.scope);
        let grants = first
            .read(&self.launch.policy.stop, |t| t.recorded_grants())
            .map_err(|why| unstarted(&why.into_disconnect(), self.launch.run_dir()))?;
        let root = PreparedAgent::new(&self.launch, who, first, provider, grants)
            .map_err(io::Error::other)?;
        Ok(super::recover::PreparedRun::start(self, root))
    }
}

fn live(mut agent: Agent) -> Vec<String> {
    let reason = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| agent.run()))
        .unwrap_or_else(|payload| {
            let failure = format!("{WORKER_PANIC_PREFIX}{}", panic_msg(&payload));
            let reason = Cause::Panicked(failure.clone());
            agent
                .emitter()
                .emit_or_end(Forensic::Error { text: failure });
            agent.end_after_work(reason.clone());
            reason
        });
    finish(agent, reason)
}

fn finish(mut agent: Agent, mut reason: Cause) -> Vec<String> {
    let address = agent.address().clone();
    let writer = agent.emitter().clone();
    let run = Arc::clone(address.run());
    let mut failures = agent.end(reason.clone());
    let mut fault = None;
    if let Some(failure) = writer.fault() {
        reason = failure.cause().clone();
        if !matches!(reason, Cause::Ended | Cause::Cancelled) {
            let text = failure.to_string();
            if !failures.contains(&text) {
                failures.push(text.clone());
            }
            fault = Some(text);
        }
    }
    drop(agent);
    run.live().hear(
        address.id(),
        Transient::Died {
            reason,
            fault,
            failures: failures.clone(),
        },
    );
    if let Some(parent) = address.parent() {
        AgentAddress::new(Arc::clone(parent), Arc::clone(address.run())).queue_join(address.id());
    }
    failures
}

pub(crate) enum BirthError {
    /// Nothing was written.
    Refused(Error),
    Committed {
        id: AgentId,
        cause: Unavailable,
    },
}

impl From<Error> for BirthError {
    fn from(why: Error) -> Self {
        Self::Refused(why)
    }
}

fn agent_failure(cause: AgentFailure) -> Error {
    Error::new(Reason::host(&ExarchFailure::Agent(cause)))
}

fn unavailable(why: &Unavailable) -> Error {
    Error::new(Reason::host(&ExarchFailure::Recording(why.failure())))
}

/// Boot a child of `parent`, or of the human, unless `within` stops a wait for its engine.
fn prepare(
    fleet: &Fleet,
    parent: Option<&AgentAddress>,
    name: &NameReservation,
    provider: Arc<Provider>,
    origin: Origin,
    within: &Scope,
) -> Result<PreparedAgent, Error> {
    let attaching = match origin {
        Origin::Child(_) => EngineStep::Attach,
        Origin::Fresh(_) => EngineStep::Starting,
    };
    // Any other helper is a child of its parent's shell.
    let listens = matches!(origin, Origin::Fresh(_));
    let engine =
        (fleet.launch.factory.make(origin, within)).map_err(|why| failure(attaching, why))?;
    let grants = (engine.read(within, |t| t.recorded_grants()))
        .map_err(|why| failure(EngineStep::Starting, why.into_disconnect()))?;
    let (id, called) = (name.id(), Arc::clone(name.as_arc()));
    let who = match parent {
        None => fleet.launch.root(id, called, fleet.log.scope()),
        Some(parent) => fleet.launch.helper(parent.who(), id, called, listens),
    };
    PreparedAgent::new(&fleet.launch, who, engine, provider, grants)
}

/// Who asks for agents, and until when.
#[derive(Clone, Copy)]
pub(crate) struct Asker<'a> {
    pub(crate) fleet: &'a Arc<Fleet>,
    pub(crate) actor: &'a Actor,
    /// The agent's own, which a worker has not.
    pub(crate) turn: Option<&'a Body>,
    pub(crate) within: &'a Scope,
}

/// The model chosen for another agent.
fn chosen(by: Asker<'_>, model: &Selection) -> Result<Arc<Provider>, Error> {
    let policy = &by.fleet.launch.policy;
    match (model, by.turn) {
        (Selection::Inherit, Some(body)) => Ok(body.client.clone()),
        (Selection::Inherit, None) => {
            let own = by.actor.inspect(|view| view.selected().clone());
            let own = own.map_err(|why| unavailable(&why))?;
            let opened = policy.provider_source.reopen(&own);
            opened.map_err(|why| agent_failure(AgentFailure::NoModel(why)))
        }
        (Selection::Role(role), _) => policy.roles.get(role).map_err(agent_failure),
    }
}

/// What a birth can be refused for before anything is made: its fuel, model and name.
pub(crate) fn admitted(
    by: Asker<'_>,
    name: &str,
    model: &Selection,
) -> Result<(NameReservation, Arc<Provider>), Error> {
    if by.actor.who().fuel == 0 {
        return Err(agent_failure(AgentFailure::NoFuel));
    }
    let provider = chosen(by, model)?;
    let name = (by.fleet.log.reserve(Some(name)))
        .map_err(|why| unavailable(&why))?
        .map_err(agent_failure)?;
    Ok((name, provider))
}

/// The conversation that an agent of this `kind` starts with.
fn remembered<'a>(by: Asker<'a>, kind: &BirthKind) -> Result<Option<&'a Context>, Error> {
    match (kind.memory(), by.turn) {
        (Memory::Amnemon, _) => Ok(None),
        (Memory::Mnemon, Some(body)) => Ok(Some(body.log.context())),
        (Memory::Mnemon, None) => Err(no_enquiry_handler()),
    }
}

/// Child construction runs on the asker's thread, without borrowing its engine.
pub(crate) fn helper(
    by: Asker<'_>,
    Start { spec, parent }: Start,
    row: SideRow,
) -> Result<AgentId, BirthError> {
    let (name, provider) = admitted(by, &spec.name.0, &spec.model)?;
    let kind = BirthKind::Helper {
        task: spec.prompt,
        memory: spec.memory,
    };
    child(by, (name, provider, Origin::Child(parent)), kind, row)
}

/// Start the admitted agent below the asker, on this shell.
pub(crate) fn child(
    by: Asker<'_>,
    (name, provider, origin): (NameReservation, Arc<Provider>, Origin),
    kind: BirthKind,
    row: SideRow,
) -> Result<AgentId, BirthError> {
    let context = remembered(by, &kind)?;
    let child = prepare(by.fleet, Some(by.actor), &name, provider, origin, by.within)?;
    birth(by, (name, child), context, kind, vec![row])
}

pub(super) fn human_child(
    fleet: &Arc<Fleet>,
    offered: &mut OfferedItems<'_>,
    body: &Body,
    kind: BirthKind,
    requested: Option<&str>,
    within: &Scope,
) -> Result<(), Unavailable> {
    let prepared = fleet
        .log
        .reserve(requested)?
        .map_err(agent_failure)
        .and_then(|name| {
            let origin = fleet.launch.recipe().fresh(RecordedGrants::default(), true);
            let child = prepare(fleet, None, &name, body.client.clone(), origin, within)?;
            Ok((name, child))
        });
    let refused = match prepared {
        Ok((name, child)) => {
            let born = offered.take_by(|actor, _| {
                let (verb, called) = (kind.act(), &child.started.name);
                let rows = vec![
                    ViewEvent::HarnessCall {
                        verb,
                        subject: Some(called.clone()),
                        outcome: Ok(String::new()),
                    }
                    .into(),
                ];
                let by = Asker {
                    fleet,
                    actor,
                    turn: Some(body),
                    within,
                };
                birth(by, (name, child), remembered(by, &kind)?, kind, rows)
            });
            match born {
                Ok(_) => return Ok(()),
                Err(BirthError::Committed { cause, .. }) => return Err(cause),
                Err(BirthError::Refused(why)) => why,
            }
        }
        Err(why) => why,
    };
    let failure = Forensic::Error {
        text: format!("could not open a session: {refused}"),
    };
    drop(offered.take(FollowUp::Nothing, vec![SideRow::from(failure).into()], None)?);
    Ok(())
}

fn birth(
    by: Asker<'_>,
    (name, child): (NameReservation, PreparedAgent),
    context: Option<&Context>,
    kind: BirthKind,
    rows: Vec<SideRow>,
) -> Result<AgentId, BirthError> {
    let (id, fleet) = (child.who.id, by.fleet);
    let born = (by.actor)
        .birth(
            (name, Arc::clone(&child.who)),
            child.started.clone(),
            kind,
            child.system.clone(),
            rows,
            by.within,
        )
        .map_err(|why| unavailable(&why))
        .and_then(|born| born.map_err(|over| agent_failure(AgentFailure::NotStarted(over.cause))));
    let (mailbox, commit) = match born {
        Ok(born) => born,
        Err(why) => {
            // And with it the sender, which ends the thread.
            drop(child);
            drop(fleet.join(|who| who.id == id));
            return Err(why.into());
        }
    };
    let log = AgentLog::born(
        mailbox.emitter(),
        fleet.launch.run_dir(),
        &child.started,
        &commit,
        context,
    );
    let owner = child.into_owner(fleet.clone(), mailbox, log);
    crate::crash::hit(crate::crash::Point::BirthBound);
    let ready = fleet
        .log
        .certify(commit.number())
        .and_then(|()| owner.attach())
        .and_then(|()| owner.admit());
    if let Err(cause) = ready {
        owner.disown();
        return Err(BirthError::Committed { id, cause });
    }
    owner.activate();
    Ok(id)
}

#[cfg(test)]
pub(super) fn attend_test(agent: Agent) -> io::Result<ChildThread> {
    let (sender, thread) = park(agent.id())?;
    hand_off(&sender, agent);
    Ok(thread)
}

#[cfg(test)]
pub(super) fn launch_test(agent: Agent) -> io::Result<()> {
    let fleet = agent.fleet.clone();
    let address = agent.address().clone();
    let (sender, thread) = park(agent.id())?;
    fleet.launch.adopt(Arc::clone(address.who()), thread);
    hand_off(&sender, agent);
    Ok(())
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
