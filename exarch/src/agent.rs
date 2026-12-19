//! One owner, one mailbox, one cancellation tree.

mod arrival;
mod attend;
mod build;
mod command;
mod deliberate;
pub mod digest;
pub(crate) mod engine;
mod engine_lost;
pub(crate) mod enquiry;
mod factory;
pub mod fleet;
pub(crate) mod gauge;
mod handle;
pub(crate) mod index;
pub(crate) mod loan;
pub(crate) mod location;
pub mod nudge;
pub(crate) mod nursery;
pub mod outcome;
pub mod resources;
pub mod roster;
mod shell;
pub(crate) mod spawn;
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(crate) mod testkit;
pub(crate) mod tools;

pub use crate::bus::{Admission, RebindMode, RebindOutcome};
pub use crate::failure::{LocationError, ReapRefusal};
pub(crate) use arrival::Prompt;
#[cfg(test)]
pub(crate) use build::TestLaunch;
#[cfg(test)]
pub(crate) use build::fresh_id;
pub(crate) use build::{FIRST_NAME, Parent};
pub use build::{LaunchConfig, LaunchEngine, WireLaunch};
pub use engine_lost::EngineLost;
pub use factory::{Dialled, Factory, Reaper};
pub use handle::{AgentHandle, Ended};
pub(crate) use shell::Evaluated;

use crate::agent::engine::Engine;
use crate::agent::fleet::{Fleet, Name};
use crate::agent::loan::Loanable;
use crate::agent::nursery::Nursery;
use crate::bus::AgentMailbox;
use crate::card::Card;
use crate::provider::Provider;
#[cfg(test)]
use crate::record::Unavailable;
use crate::record::{AgentId, AgentLog};
use crate::schedule::ScheduleRegistry;
use ral_core::carrier::Disconnect;
use ral_core::data::FOValue;
use ral_core::own::OwnDir;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Engine losses replaced in a row with no run completed between; the next ends the agent.
const MAX_CONSECUTIVE_LOSSES: u8 = 3;

const ENGINE_ENDED: &str = "the ral engine has ended";

pub(crate) enum EngineState {
    Live {
        engine: Engine,
        generation: u64,
    },
    /// Between engines: the outgoing one ended, its successor not yet installed.
    Replacing,
    Lost(Loss),
    Retired,
}

/// Why an agent's engine is gone for good.
pub(crate) enum Loss {
    /// Disconnected, and not replaced.
    Disconnected(Disconnect),
    /// Something the agent ran could not be certified stopped.
    Uncertified,
}

impl EngineState {
    /// The live engine, or what a caller hears of its end.
    pub(crate) fn live(&self, run_dir: &OwnDir) -> Result<&Engine, String> {
        match self {
            Self::Live { engine, .. } => Ok(engine),
            Self::Lost(Loss::Disconnected(cause)) => {
                Err(EngineLost::running(cause, run_dir).to_string())
            }
            Self::Lost(Loss::Uncertified) | Self::Replacing | Self::Retired => {
                Err(ENGINE_ENDED.into())
            }
        }
    }
}

/// An agent, owned by the one thread that attends it.
pub struct Agent {
    handle: AgentHandle,
    // Drop order: end home, join helpers, drop engine, release name.
    pub(crate) mailbox: AgentMailbox,
    pub(crate) body: Loanable<Body>,
    pub(crate) state: EngineState,
    /// Engine losses since the last completed run.
    losses: u8,
    pub(crate) fleet: Arc<Fleet>,
    _name: Name,
}

pub(crate) struct Body {
    pub(crate) log: AgentLog,
    pub(crate) client: Arc<Provider>,
    pub(crate) nursery: Nursery,
    pub(crate) reply: Option<FOValue>,
    pub(crate) failures: Vec<String>,
    pub(crate) pins: Pins,
    pub(crate) schedules: ScheduleRegistry,
    pub(crate) readings: Readings,
}

pub(crate) type Pins = BTreeMap<String, Card>;

pub(crate) struct Readings {
    measure: Option<gauge::Measure>,
    gauges: gauge::Gauges,
    nudges: nudge::Nudges,
}
impl Readings {
    fn new(steers: bool) -> Self {
        Self {
            measure: None,
            gauges: gauge::Gauges::default(),
            nudges: nudge::Nudges::new(steers),
        }
    }
    fn reborn(&self) -> Self {
        Self::new(self.nudges.steers())
    }
}
pub const SPAWN_FUEL: u32 = 3;

impl Agent {
    pub fn handle(&self) -> AgentHandle {
        self.handle.clone()
    }
    pub fn id(&self) -> AgentId {
        self.handle.id()
    }
    pub fn log_dir(&self) -> &OwnDir {
        &self.handle.0.log_dir
    }
    pub fn run_dir(&self) -> &OwnDir {
        self.handle.run_dir()
    }
    pub(crate) fn live_engine(&self) -> Option<&Engine> {
        match &self.state {
            EngineState::Live { engine, .. } => Some(engine),
            EngineState::Replacing | EngineState::Lost(_) | EngineState::Retired => None,
        }
    }
    pub(crate) fn live_generation(&self) -> Option<u64> {
        match &self.state {
            EngineState::Live { generation, .. } => Some(*generation),
            EngineState::Replacing | EngineState::Lost(_) | EngineState::Retired => None,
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
    pub(crate) fn generation(&self) -> u64 {
        self.live_generation().expect("expected a live engine")
    }
    /// A root owns the console; a helper never does.
    fn owns_console(&self) -> bool {
        self.handle.parent().is_none()
    }
    pub(crate) fn resumes_at_reset(&self) -> bool {
        self.handle.parent().is_none() && self.fleet.launch.resume_on_reset
    }
    #[cfg(test)]
    pub(crate) fn is_ready(&self) -> bool {
        self.check_available().is_ok() && self.body.log.context().is_ready()
    }
    /// # Errors
    /// Recording failed: this session has ended; resuming the run reconstructs what was recorded.
    #[cfg(test)]
    pub(crate) fn check_available(&self) -> Result<(), Unavailable> {
        self.body.log.record_emitter().check_available()
    }
    #[cfg(test)]
    pub(crate) fn rendered_messages(&self) -> Vec<genai::chat::ChatMessage> {
        self.body.log.context().rendered()
    }
}
