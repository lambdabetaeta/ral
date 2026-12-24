//! Read-only engine preflight and assembly of owner resources.

mod lifecycle;

use crate::agent::engine::Engine;
use crate::agent::factory::{Dialled, Factory};
use crate::agent::fleet::{Fleet, Launch, PreparedFleet, Recipe};
use crate::agent::index::BuiltinIndex;
use crate::agent::location::{self, Location, Unbooted};
use crate::agent::nursery::{Joined, Nursery};
use crate::agent::spawn::{PendingOwner, park};
use crate::agent::{Admission, Agent, Body, EngineState, gauge, nudge};
use crate::app::{SCRATCH_VAR, Scratch, far_scratch_env};
use crate::bus::{AgentIdentity, AgentLog, AgentMailbox};
use crate::failure::EngineStep;
use crate::provider::{Provider, Toolset};
use crate::record::{AgentId, Resumed, Started};
use crate::shell_eval::builtins;
use ral_core::authority::grant::value::Grant;
use ral_core::authority::policy::GrantStack;
use ral_core::carrier::Unanswered;
use ral_core::data::datum::Datum;
use ral_core::engine::EngineDefinition;
use ral_core::error::Error;
use ral_core::own::OwnDir;
use ral_core::path::{CwdPath, EnginePath, FarPath};
use ral_core::process::{Scope, SessionScope};
use ral_core::protocol::{Attach, EngineSpec, FreshSession, RecordedGrants};
use std::{
    io,
    sync::{Arc, Mutex, mpsc::SyncSender},
    time::Duration,
};

pub(crate) const FIRST_NAME: &str = "main";
pub(super) const FIRST_ID: AgentId = AgentId::new(0);

pub(super) fn unstarted(unbooted: Unbooted, run_dir: &OwnDir) -> io::Error {
    io::Error::other(crate::agent::EngineLost::starting(
        &unbooted.disconnect_cause(),
        run_dir,
    ))
}

pub struct LaunchConfig {
    pub run_dir: OwnDir,
    pub returns: bool,
    pub admission: Admission,
    pub helper_idle: Duration,
    pub tools: Toolset,
    pub max_tokens: Option<u32>,
    pub resume_on_reset: bool,
    pub disk_warn_bytes: Option<u64>,
    pub fuel: u32,
    pub search: bool,
    pub bureau: Arc<crate::provider::Bureau>,
    pub roles: crate::provider::roles::Roles,
}

#[cfg(any(test, feature = "test-util"))]
impl LaunchConfig {
    /// A gated root without tools or spawn fuel, logging under `run_dir`.
    #[must_use]
    pub fn for_test(run_dir: &OwnDir) -> Self {
        Self {
            run_dir: run_dir.clone(),
            returns: false,
            admission: Admission::Gated,
            helper_idle: crate::agent::fleet::HELPER_IDLE,
            tools: Toolset::default(),
            max_tokens: None,
            resume_on_reset: false,
            disk_warn_bytes: None,
            fuel: 0,
            search: false,
            bureau: Arc::new(crate::provider::Bureau::scripted([])),
            roles: crate::provider::roles::Roles::default(),
        }
    }
}

/// Where a fleet's engines run and how they are made.
pub enum LaunchEngine {
    Identity {
        scratch: Arc<Scratch>,
        cwd: CwdPath,
        grants: GrantStack,
        terminal: ral_core::io::terminal::TerminalState,
    },
    Wire(Box<WireLaunch>),
}

/// A wire fleet's first connection and the factory and recipe for its successors.
pub struct WireLaunch {
    pub first: Dialled,
    pub factory: Arc<dyn Factory>,
    pub spec: EngineSpec,
    pub session: FreshSession,
    /// Whether the first engine reads what the prompt says of its machine.
    pub furnish: bool,
}

impl LaunchEngine {
    pub(crate) fn far_session(
        cwd: FarPath,
        scratch: &FarPath,
        ceiling: Grant,
    ) -> (EngineSpec, FreshSession) {
        let spec = EngineSpec::new(builtins::ENGINE_TAG);
        let session = FreshSession {
            env: far_scratch_env(scratch),
            host_config: ceiling.encode(),
            ..FreshSession::new(EnginePath::Far(cwd))
        };
        (spec, session)
    }

    /// The first engine on another machine, with its factory, scratch and ceiling.
    #[must_use]
    pub fn far(
        first: Dialled,
        factory: Arc<dyn Factory>,
        cwd: FarPath,
        scratch: &FarPath,
        ceiling: Grant,
    ) -> Self {
        let (spec, session) = Self::far_session(cwd, scratch, ceiling);
        Self::Wire(Box::new(WireLaunch {
            first,
            factory,
            spec,
            session,
            furnish: false,
        }))
    }
}

impl Fleet {
    pub(crate) fn prepare(
        cfg: LaunchConfig,
        system: String,
        launch_engine: LaunchEngine,
        definitions: &'static [EngineDefinition],
        recorded: RecordedGrants,
    ) -> io::Result<(PreparedFleet, Engine)> {
        let run_dir = &cfg.run_dir;
        let lost = |why: Unanswered| {
            let why = why.into_disconnect();
            io::Error::other(crate::agent::EngineLost::starting(&why, run_dir))
        };
        let template = Arc::from(system);
        let (location, recipe, booted) = match launch_engine {
            LaunchEngine::Identity {
                scratch,
                cwd,
                grants,
                terminal,
            } => {
                let location = Location::identity(definitions, terminal, Arc::clone(&scratch))
                    .map_err(|cause| unstarted(Unbooted::Unmade(cause), run_dir))?;
                let recipe = Recipe {
                    template,
                    engine: FreshSession {
                        env: scratch.env().clone(),
                        ceiling: grants,
                        ..FreshSession::new(EnginePath::Host(cwd.into_inner()))
                    },
                };
                let booted = location.make(recipe.fresh(recorded, true), None);
                (location, recipe, booted)
            }
            LaunchEngine::Wire(wire) => {
                let WireLaunch {
                    first,
                    factory,
                    spec,
                    session,
                    furnish,
                } = *wire;
                let booted = location::attach(
                    first,
                    Attach::fresh(
                        spec.clone(),
                        FreshSession {
                            recorded,
                            console: true,
                            ..session.clone()
                        },
                    ),
                    None,
                );
                let template = match &booted {
                    Ok(engine) if furnish => crate::prompt::furnish(&template, engine.transport())
                        .map_err(|why| {
                            let _ = engine.end(&SessionScope::default());
                            io::Error::other(why)
                        })?,
                    _ => template,
                };
                (
                    Location::Wire { spec, factory },
                    Recipe {
                        template,
                        engine: session,
                    },
                    booted,
                )
            }
        };
        let engine = booted.map_err(|why| unstarted(why, run_dir))?;
        let index = BuiltinIndex::resolve(engine.read(None, |t| t.builtin_names()).map_err(lost)?);
        let scratch = engine
            .read(None, |t| t.env_var(SCRATCH_VAR))
            .map_err(lost)?
            .ok_or_else(|| {
                io::Error::other(format!(
                    "the engine has no {SCRATCH_VAR} environment variable"
                ))
            })?;
        Ok((
            PreparedFleet::new(Launch {
                policy: cfg,
                location,
                scratch: scratch.into(),
                recipe: Mutex::new(recipe),
                index,
                #[cfg(test)]
                _scratch: None,
            }),
            engine,
        ))
    }
}

/// Everything fallibly acquired before a head is attempted. The engine is uninstalled.
pub(super) struct PreparedAgent {
    pub(super) who: Arc<AgentIdentity>,
    pub(super) started: Started,
    pub(super) system: String,
    pub(super) resumed: Option<Resumed>,
    pub(super) engine: Engine,
    pub(super) provider: Arc<Provider>,
    // Declared before `thread`: dropping the sender is what lets the join return.
    sender: SyncSender<Agent>,
    thread: Joined,
}

impl PreparedAgent {
    pub(super) fn new(
        launch: &Launch,
        who: Arc<AgentIdentity>,
        engine: Engine,
        provider: Arc<Provider>,
        grants: RecordedGrants,
        within: Option<&Scope>,
    ) -> Result<Self, Error> {
        let system = launch
            .prompt_for(&launch.recipe().template, &engine, &who, within)
            .map_err(|why| super::engine::failure(EngineStep::Starting, why))?;
        let (sender, thread) = park(who.id).map_err(|why| {
            Error::io(
                ral_core::fact::IoOperation::StartThread,
                ral_core::fact::IoSubject::Thread(who.id.to_string()),
                &why,
            )
        })?;
        Ok(Self {
            started: Started {
                name: who.name.to_string(),
                selected: provider.selected().clone(),
                grants,
                began: (!launch.policy.tools.is_empty())
                    .then(crate::prompt::host::now)
                    .flatten(),
            },
            who,
            system,
            resumed: None,
            engine,
            provider,
            sender,
            thread,
        })
    }

    /// Infallible: everything fallible was acquired before the head was written.
    pub(super) fn into_owner(
        self,
        fleet: Arc<Fleet>,
        mailbox: AgentMailbox,
        log: AgentLog,
    ) -> (PendingOwner, Joined) {
        let agent = Agent {
            mailbox,
            body: Body {
                log,
                client: self.provider,
                nursery: Nursery::default(),
                reply: None,
                failures: Vec::new(),
                schedules: crate::schedule::ScheduleRegistry::new(),
                gauges: gauge::Gauges::default(),
                nudges: nudge::Nudges::new(!fleet.launch.policy.tools.is_empty()),
            },
            state: EngineState::Absent,
            losses: 0,
            fleet,
        };
        (
            PendingOwner::new(agent, self.engine, self.sender, self.resumed),
            self.thread,
        )
    }
}

#[cfg(test)]
pub(crate) struct TestLaunch {
    pub(crate) policy: LaunchConfig,
    pub(crate) system: String,
    pub(crate) grants: GrantStack,
    pub(crate) definitions: &'static [EngineDefinition],
    pub(crate) scratch: Arc<Scratch>,
}

#[cfg(test)]
impl TestLaunch {
    pub(crate) fn new(system: &str) -> Self {
        Self::try_new(system).expect("test launch directories")
    }

    pub(super) fn try_new(system: &str) -> io::Result<Self> {
        let scratch = Arc::new(Scratch::for_test(crate::app::EXARCH, "agent")?);
        let run_dir = scratch.test_sibling("run")?;
        Ok(Self {
            policy: LaunchConfig {
                search: true,
                returns: true,
                admission: Admission::Free,
                tools: Toolset::offered(false),
                fuel: crate::agent::SPAWN_FUEL,
                ..LaunchConfig::for_test(&run_dir)
            },
            system: system.into(),
            grants: GrantStack::default(),
            definitions: &crate::ENGINE_DEFINITIONS,
            scratch,
        })
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
