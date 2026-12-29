//! One owner, one mailbox, one cancellation tree.

#[cfg(test)]
mod address_tests;
mod arrival;
mod build;
mod command;
pub mod digest;
pub(crate) mod engine;
mod engine_lost;
pub(crate) mod enquiry;
mod exchange;
mod factory;
pub mod fleet;
mod folder_host;
pub(crate) mod gauge;
pub(crate) mod index;
mod listen;
mod living_grant;
mod main_loop;
pub mod nudge;
pub(crate) mod nursery;
pub mod outcome;
pub(crate) mod recover;
pub mod resources;
pub mod roster;
mod shell;
pub(crate) mod spawn;
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(crate) mod testkit;
pub(crate) mod tools;

#[cfg(feature = "vm")]
pub use crate::failure::{LocationError, ReapRefusal};
#[cfg(test)]
pub(crate) use arrival::Prompt;
pub(crate) use build::Propose;
#[cfg(test)]
pub(crate) use build::TestLaunch;
pub use build::{LaunchConfig, LaunchEngine, SavedModel};
pub(crate) use engine::Engine;
pub use engine_lost::EngineLost;
pub(crate) use factory::{Dialled, Factory, Reaper, undialled};
#[cfg(feature = "vm")]
pub use folder_host::Rebind;
pub use folder_host::{FolderHost, RebindOutcome};
pub(crate) use shell::Evaluated;

use crate::agent::fleet::Fleet;
use crate::agent::nursery::Nursery;
use crate::bus::{AgentAddress, AgentLog, AgentMailbox};
use crate::provider::Provider;
use crate::record::AgentId;
use crate::schedule::ScheduleRegistry;
use ral_core::carrier::Disconnect;
use ral_core::data::FOValue;
use ral_core::own::OwnDir;
use std::sync::Arc;

/// Engine losses replaced in a row with no run completed between; the next ends the agent.
const MAX_CONSECUTIVE_LOSSES: u8 = 3;

const ENGINE_ENDED: &str = "the ral engine has ended";

pub(crate) enum EngineState {
    Live {
        engine: Engine,
    },
    Lost(Loss),
    /// No engine: not yet one, or no longer.
    Absent,
}

/// Why an agent's engine is gone for good.
pub(crate) enum Loss {
    /// Disconnected, and not replaced.
    Disconnected(Disconnect),
    /// Something the agent ran could not be certified stopped.
    Uncertified,
}

/// Whether a fresh engine replaced the lost one.
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Successor {
    /// A fresh engine has it.
    Here,
    /// A stop came first. The agent keeps the lost engine, and its next exchange tries again.
    Due,
    /// There will be none, and the agent ends.
    None,
}

impl EngineState {
    /// The live engine, or what a caller hears of its end.
    pub(crate) fn live(&self, run_dir: &OwnDir) -> Result<&Engine, String> {
        match self {
            Self::Live { engine } => Ok(engine),
            Self::Lost(Loss::Disconnected(cause)) => {
                Err(EngineLost::running(cause, run_dir).to_string())
            }
            Self::Lost(Loss::Uncertified) | Self::Absent => Err(ENGINE_ENDED.into()),
        }
    }
}

/// An agent, owned by the one thread that attends it.
pub struct Agent {
    pub(crate) mailbox: AgentMailbox,
    pub(crate) body: Body,
    pub(crate) state: EngineState,
    /// Engine losses since the last completed run.
    losses: u8,
    pub(crate) fleet: Arc<Fleet>,
}

pub(crate) struct Body {
    pub(crate) log: AgentLog,
    pub(crate) client: Arc<Provider>,
    pub(crate) nursery: Nursery,
    pub(crate) reply: Option<FOValue>,
    pub(crate) failures: Vec<String>,
    pub(crate) schedules: ScheduleRegistry,
    pub(crate) gauges: gauge::Gauges,
    pub(crate) nudges: nudge::Nudges,
}

pub const SPAWN_FUEL: u32 = 3;

impl Agent {
    pub fn address(&self) -> &AgentAddress {
        self.mailbox.address()
    }
    pub fn id(&self) -> AgentId {
        self.address().id()
    }
    pub fn run_dir(&self) -> &OwnDir {
        self.fleet.launch.run_dir()
    }
    /// Name `engine` in the log, if it is one that could outlive this process: certified before
    /// the agent has it.
    fn note_engine(&self, engine: &Engine) -> Result<(), crate::record::Unavailable> {
        (engine.remote()).map_or(Ok(()), |engine| self.mailbox.engine_made(engine))
    }
    pub(crate) fn emitter(&self) -> &crate::bus::Emitter {
        self.body.log.emitter()
    }
    pub(crate) fn live_engine(&self) -> Option<&Engine> {
        match &self.state {
            EngineState::Live { engine } => Some(engine),
            EngineState::Lost(_) | EngineState::Absent => None,
        }
    }
    #[cfg(test)]
    pub(crate) fn disconnect_cause(&self) -> Option<Disconnect> {
        self.live_engine().and_then(Engine::disconnect_cause)
    }
    #[cfg(test)]
    pub(crate) fn engine(&self) -> &Engine {
        self.live_engine().expect("expected a live engine")
    }
    #[cfg(test)]
    #[expect(
        clippy::redundant_closure_for_method_calls,
        reason = "View::generation is not higher-ranked over the view lifetime"
    )]
    pub(crate) fn generation(&self) -> u64 {
        self.address()
            .inspect(|view| view.generation())
            .expect("expected a readable mailbox")
    }
    /// A root owns the console; a helper never does.
    fn owns_console(&self) -> bool {
        self.address().parent().is_none()
    }
    pub(crate) fn resumes_at_reset(&self) -> bool {
        self.owns_console() && self.fleet.launch.policy.resume_on_reset
    }
    #[cfg(test)]
    pub(crate) fn is_ready(&self) -> bool {
        self.address().is_live() && self.body.log.context().is_ready()
    }
    #[cfg(test)]
    pub(crate) fn rendered_messages(&self) -> Vec<genai::chat::ChatMessage> {
        self.body.log.context().rendered()
    }
}
