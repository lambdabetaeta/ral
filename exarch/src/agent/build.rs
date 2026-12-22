//! Read-only engine preflight and assembly of owner resources.

mod lifecycle;

use crate::agent::engine::Engine;
use crate::agent::factory::{Dialled, Factory};
use crate::agent::fleet::{Fleet, Launch, Name, PreparedFleet, Recipe};
use crate::agent::index::BuiltinIndex;
use crate::agent::location::{self, Location, Unbooted};
use crate::agent::nursery::{Joined, Nursery, Teardown};
use crate::agent::spawn::{PendingOwner, park};
use crate::agent::{Admission, Agent, Body, EngineState, gauge, nudge};
use crate::app::{SCRATCH_VAR, Scratch, guest_scratch_env};
use crate::bus::{AgentAddress, AgentIdentity, AgentLog, AgentMailbox};
use crate::failure::EngineStep;
use crate::provider::{Provider, Toolset};
use crate::record::{AgentId, Lineage, Resumed, Started};
use crate::shell_eval::builtins;
use ral_core::authority::grant::value::Grant;
use ral_core::authority::policy::GrantStack;
use ral_core::data::datum::Datum;
use ral_core::engine::EngineDefinition;
use ral_core::error::Error;
use ral_core::own::OwnDir;
use ral_core::path::{CwdPath, EnginePath, GuestPath};
use ral_core::process::{Scope, ScopeNode, SessionScope};
use ral_core::protocol::{Attach, EngineSpec, FreshSession, RecordedGrants};
use std::{
    collections::BTreeMap,
    io,
    sync::{Arc, Mutex, mpsc::SyncSender},
    time::{Duration, Instant},
};

pub(crate) const FIRST_NAME: &str = "main";
pub(super) const FIRST_ID: AgentId = AgentId::new(0);

pub(super) fn unstarted(unbooted: Unbooted, run_dir: &OwnDir) -> io::Error {
    io::Error::other(crate::agent::EngineLost::starting(
        &unbooted.disconnect_cause(),
        run_dir,
    ))
}

/// Whom the agent answers, independently of whether the parent's address exists yet.
pub(super) enum Parent<'a> {
    Human,
    Helper { home: &'a Scope, fuel: u32 },
}

pub(super) struct Terms {
    pub(super) home: ScopeNode,
    pub(super) fuel: u32,
    pub(super) admission: Admission,
    pub(super) returns: bool,
}

impl Parent<'_> {
    pub(super) fn of(parent: &AgentAddress) -> Parent<'_> {
        Parent::Helper {
            home: parent.home(),
            fuel: parent.fuel(),
        }
    }

    pub(super) fn terms(self, policy: &LaunchConfig, root: &SessionScope) -> Terms {
        match self {
            Self::Human => Terms {
                home: root.child(),
                fuel: policy.fuel,
                admission: policy.admission,
                returns: policy.returns,
            },
            Self::Helper { home, fuel } => Terms {
                home: home.child(),
                fuel: fuel.saturating_sub(1),
                admission: Admission::Parent {
                    idle: policy.helper_idle,
                },
                returns: true,
            },
        }
    }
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
}

impl LaunchEngine {
    pub(crate) fn guest_session(
        cwd: GuestPath,
        scratch: &GuestPath,
        ceiling: Grant,
    ) -> (EngineSpec, FreshSession) {
        let spec = EngineSpec::new(
            builtins::ENGINE_TAG,
            EnginePath::Guest(GuestPath::from_static(guest_abi::layout::HOME)),
        );
        let session = FreshSession {
            env: guest_scratch_env(scratch),
            host_config: ceiling.encode(),
            ..FreshSession::new(EnginePath::Guest(cwd))
        };
        (spec, session)
    }

    /// A guest machine's first engine, factory, scratch and ceiling.
    #[must_use]
    pub fn guest(
        first: Dialled,
        factory: Arc<dyn Factory>,
        cwd: GuestPath,
        scratch: &GuestPath,
        ceiling: Grant,
    ) -> Self {
        let (spec, session) = Self::guest_session(cwd, scratch, ceiling);
        Self::Wire(Box::new(WireLaunch {
            first,
            factory,
            spec,
            session,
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
        let lost = |s| io::Error::other(crate::agent::EngineLost::starting(&s, run_dir));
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
                let booted = location.make(recipe.fresh(recorded, true));
                (location, recipe, booted)
            }
            LaunchEngine::Wire(wire) => {
                let WireLaunch {
                    first,
                    factory,
                    spec,
                    session,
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
                );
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
        let index = BuiltinIndex::resolve(engine.read(|t| t.builtin_names()).map_err(lost)?);
        let scratch = engine
            .read(|t| t.env_var(SCRATCH_VAR))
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
    pub(super) id: AgentId,
    pub(super) started: Started,
    pub(super) system: String,
    pub(super) terms: Terms,
    name: Name,
    pub(super) engine: Engine,
    pub(super) provider: Arc<Provider>,
    // Declared before `thread`: dropping the sender is what lets the join return.
    sender: SyncSender<Agent>,
    thread: Joined<Teardown>,
}

impl PreparedAgent {
    #[allow(
        clippy::too_many_arguments,
        reason = "preflight takes the acquired resources separately"
    )]
    pub(super) fn new(
        launch: &Launch,
        recipe: &Recipe,
        name: Name,
        id: AgentId,
        lineage: Lineage,
        terms: Terms,
        engine: Engine,
        provider: Arc<Provider>,
        grants: RecordedGrants,
    ) -> Result<Self, Error> {
        let acquired = launch
            .prompt_for(
                &recipe.template,
                &engine,
                name.name(),
                lineage.parent().is_some(),
                terms.returns,
                terms.fuel,
            )
            .map_err(|why| super::engine::failure(EngineStep::Starting, &why))
            .and_then(|system| {
                let parked = park(id).map_err(|why| {
                    Error::io(
                        ral_core::fact::IoOperation::StartThread,
                        ral_core::fact::IoSubject::Thread(id.to_string()),
                        &why,
                    )
                })?;
                Ok((system, parked))
            });
        let (system, (sender, thread)) = match acquired {
            Ok(acquired) => acquired,
            Err(why) => {
                return Err(match engine.end() {
                    Ok(()) => why,
                    Err(left) => {
                        why.with_hint(format!("its engine could not be ended either: {left}"))
                    }
                });
            }
        };
        Ok(Self {
            id,
            started: Started {
                lineage,
                name: name.name().to_owned(),
                selected: provider.selected().clone(),
                grants,
            },
            system,
            terms,
            name,
            engine,
            provider,
            sender,
            thread,
        })
    }

    pub(super) fn attempt(&self) {
        self.name.attempt(self.id);
    }

    /// What the bus knows of this owner, born now.
    pub(super) fn identity(&self, fleet: &Fleet, parent: Option<AgentAddress>) -> AgentIdentity {
        AgentIdentity {
            id: self.id,
            name: Arc::clone(self.name.as_arc()),
            started: Instant::now(),
            parent,
            fuel: self.terms.fuel,
            home: self.terms.home.clone(),
            admission: self.terms.admission,
            returns: self.terms.returns,
            journal: fleet.log.emitter(self.id),
        }
    }

    /// Infallible: everything fallible was acquired before the head was written.
    pub(super) fn into_owner(
        self,
        fleet: Arc<Fleet>,
        mailbox: AgentMailbox,
        log: AgentLog,
        resumed: Option<Resumed>,
    ) -> (PendingOwner, Joined<Teardown>) {
        fleet.registry.bind(&self.name, mailbox.address());
        let agent = Agent {
            mailbox,
            body: Body {
                log,
                client: self.provider,
                nursery: Nursery::default(),
                reply: None,
                failures: Vec::new(),
                pins: BTreeMap::default(),
                schedules: crate::schedule::ScheduleRegistry::new(),
                gauges: gauge::Gauges::default(),
                nudges: nudge::Nudges::new(!fleet.launch.policy.tools.is_empty()),
            },
            state: EngineState::Replacing,
            losses: 0,
            fleet,
            _name: self.name,
        };
        (
            PendingOwner::new(agent, self.engine, self.sender, resumed),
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
