//! Read-only engine preflight and assembly of owner resources.

mod lifecycle;

use crate::agent::engine::Engine;
use crate::agent::factory::{Factory, LocalFactory};
use crate::agent::fleet::{Fleet, Launch, PreparedFleet, Recipe};
use crate::agent::index::BuiltinIndex;
use crate::agent::spawn::{PendingAgent, park};
use crate::agent::{Agent, Body, EngineLost, EngineState, FolderHost, gauge, nudge};
use crate::app::{SCRATCH_VAR, Scratch};
use crate::bus::IdleLimit;
use crate::bus::{AgentIdentity, AgentLog, AgentMailbox};
use crate::mcp::{McpServers, McpToken};
use crate::policy::Ceiling;
use crate::provider::{ModelSelection, Provider, Toolset};
use crate::record::{AgentId, ConfigFile, Proposal, Resumed, Sandbox, Started};
use ral_core::authority::policy::GrantStack;
use ral_core::carrier::{Disconnect, WaitError};
use ral_core::data::datum::Datum;
#[cfg(test)]
use ral_core::engine::EngineDefinition;
use ral_core::environ::EnvVars;
use ral_core::error::Error;
use ral_core::io::terminal::TerminalState;
use ral_core::own::OwnDir;
use ral_core::path::{CwdPath, EnginePath, RemotePath};
use ral_core::process::Scope;
use ral_core::protocol::{FreshSession, RecordedGrants};
use std::{
    io,
    sync::{Arc, Mutex, mpsc::SyncSender},
};

pub(crate) const FIRST_NAME: &str = "exarch";
pub(super) const FIRST_ID: AgentId = AgentId::new(0);

/// The error of an engine that did not start, which `factory` hears of first.
pub(super) fn unstarted(factory: &dyn Factory, why: &Disconnect, run_dir: &OwnDir) -> io::Error {
    let lost = EngineLost::starting(why, run_dir);
    factory.lost(&lost);
    io::Error::other(lost.to_string())
}

/// The project's folder, or why no model can be saved in it, and the number of the last line
/// whose switch was saved there.
pub struct SavedModel {
    pub project: Result<OwnDir, String>,
    pub line: u64,
}

/// What a yes to a text for a config file would do, for the reason that the model named gives; or
/// why nobody is asked.
pub(crate) type Propose =
    Arc<dyn Fn(ConfigFile, String, String, String) -> Result<Proposal, String> + Send + Sync>;

pub struct LaunchConfig {
    /// Stops the launch until there is a log.
    pub stop: Scope,
    pub run_dir: OwnDir,
    pub returns: bool,
    /// `None` where the folders cannot be changed.
    pub folder_host: Option<Mutex<Box<dyn FolderHost>>>,
    /// `None` where no agent may ask for a change of the config.
    pub(crate) propose: Option<Propose>,
    /// The sandbox description to record, if any.
    pub sandbox: Option<Sandbox>,
    pub agent_idle: IdleLimit,
    pub tools: Toolset,
    pub max_tokens: Option<u32>,
    pub resume_on_reset: bool,
    pub disk_warn_bytes: Option<u64>,
    pub fuel: u32,
    pub search: bool,
    pub(crate) mcp_token: McpToken,
    /// The MCP servers that the prompt names.
    pub(crate) mcp_servers: McpServers,
    pub provider_source: Arc<crate::provider::ProviderSource>,
    pub roles: crate::provider::roles::Roles,
    pub saved_model: Mutex<SavedModel>,
}

#[cfg(any(test, feature = "test-util"))]
impl LaunchConfig {
    /// A root without tools or spawn fuel, logging under `run_dir`.
    #[must_use]
    pub fn for_test(run_dir: &OwnDir) -> Self {
        Self {
            stop: Scope::clone(&ral_core::process::SessionScope::default()),
            run_dir: run_dir.clone(),
            returns: false,
            folder_host: None,
            propose: None,
            sandbox: None,
            agent_idle: IdleLimit::After(crate::agent::fleet::AGENT_IDLE),
            tools: Toolset::default(),
            max_tokens: None,
            resume_on_reset: false,
            disk_warn_bytes: None,
            fuel: 0,
            search: false,
            mcp_token: Arc::new(|_| {
                Err(crate::failure::McpFailure::Unrun(
                    "a test run calls no MCP server".into(),
                ))
            }),
            mcp_servers: Arc::new(std::collections::BTreeSet::new),
            provider_source: Arc::new(crate::provider::ProviderSource::scripted([])),
            roles: crate::provider::roles::Roles::default(),
            saved_model: Mutex::new(SavedModel {
                project: Err("a test run has no project".into()),
                line: 0,
            }),
        }
    }
}

/// The engine factory and initial session for a fleet.
#[derive(Clone)]
pub struct LaunchEngine {
    pub(crate) factory: Arc<dyn Factory>,
    pub(crate) session: FreshSession,
}

#[cfg(any(test, feature = "test-util"))]
impl LaunchEngine {
    /// Engines in this process, where the test is, without grants to bind them.
    ///
    /// # Panics
    /// As [`Self::home`] errs, or if the process has no cwd.
    #[must_use]
    pub fn for_test(scratch: Arc<Scratch>) -> Self {
        let cwd = ral_core::host::cwd().expect("a test cwd");
        Self::home(
            scratch,
            cwd,
            GrantStack::default(),
            TerminalState::default(),
        )
        .expect("a test host resolves its baseline")
    }
}

impl LaunchEngine {
    /// Engines in this process, under `grants`.
    ///
    /// # Errors
    /// A host whose system reads cannot be resolved, which can run nothing.
    pub fn home(
        scratch: Arc<Scratch>,
        cwd: CwdPath,
        grants: GrantStack,
        terminal: TerminalState,
    ) -> Result<Self, Error> {
        Ok(Self {
            session: FreshSession {
                env: scratch.env().clone(),
                ceiling: grants,
                ..FreshSession::new(EnginePath::Host(cwd.into_inner()))
            },
            factory: Arc::new(LocalFactory::new(
                &crate::ENGINE_DEFINITIONS[0],
                terminal,
                scratch,
            )?),
        })
    }

    /// Engines on another machine, which resolves `ceiling` under `env`.
    #[cfg(unix)]
    #[must_use]
    pub(crate) fn remote(
        factory: Arc<dyn Factory>,
        cwd: RemotePath,
        env: EnvVars,
        ceiling: Ceiling,
    ) -> Self {
        Self {
            factory,
            session: Self::remote_session(cwd, env, ceiling),
        }
    }

    pub(crate) fn remote_session(cwd: RemotePath, env: EnvVars, ceiling: Ceiling) -> FreshSession {
        FreshSession {
            env,
            host_config: ceiling.encode(),
            ..FreshSession::new(EnginePath::Remote(cwd))
        }
    }
}

impl Fleet {
    pub(crate) fn prepare(
        cfg: LaunchConfig,
        system: String,
        launch_engine: LaunchEngine,
        recorded: RecordedGrants,
    ) -> io::Result<(PreparedFleet, Engine)> {
        let run_dir = &cfg.run_dir;
        let LaunchEngine { factory, session } = launch_engine;
        let lost = |why: WaitError| unstarted(&*factory, &why.into_disconnect(), run_dir);
        let mut recipe = Recipe {
            template: Arc::from(system),
            engine: session,
        };
        let engine = (factory.make(recipe.fresh(recorded, true), &cfg.stop))
            .map_err(|why| unstarted(&*factory, &why, run_dir))?;
        recipe.template = crate::prompt::furnish(&recipe.template, engine.transport(), &cfg.stop)
            .map_err(|why| {
            let _ = engine.end(&cfg.stop);
            io::Error::other(why)
        })?;
        let builtins = engine.read(&cfg.stop, |t| t.builtin_names());
        let index = BuiltinIndex::resolve(builtins.map_err(lost)?);
        let scratch = engine
            .read(&cfg.stop, |t| t.env_var(SCRATCH_VAR))
            .map_err(lost)?
            .ok_or_else(|| {
                io::Error::other(format!(
                    "the engine has no {SCRATCH_VAR} environment variable"
                ))
            })?;
        let not_given = engine.grants().not_given.clone();
        Ok((
            PreparedFleet::new(Launch {
                policy: cfg,
                factory,
                scratch: scratch.into(),
                not_given,
                recipe: Mutex::new(recipe),
                index,
                threads: Mutex::default(),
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
    /// The selection in force before a resume.
    pub(super) before: Option<ModelSelection>,
    pub(super) engine: Engine,
    pub(super) provider: Arc<Provider>,
    /// Dropping it is what lets the join of its thread return.
    sender: SyncSender<Agent>,
}

impl PreparedAgent {
    pub(super) fn new(
        launch: &Launch,
        who: Arc<AgentIdentity>,
        engine: Engine,
        provider: Arc<Provider>,
        grants: RecordedGrants,
    ) -> Result<Self, Error> {
        let system = launch.prompt_for(&launch.recipe().template, &engine, &who);
        let (sender, thread) = park(who.id).map_err(|why| {
            Error::io(
                ral_core::fact::IoOperation::StartThread,
                ral_core::fact::IoSubject::Thread(who.id.to_string()),
                &why,
            )
        })?;
        launch.adopt(Arc::clone(&who), thread);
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
            before: None,
            engine,
            provider,
            sender,
        })
    }

    /// Infallible: everything fallible was acquired before the head was written.
    pub(super) fn into_owner(
        self,
        fleet: Arc<Fleet>,
        mailbox: AgentMailbox,
        log: AgentLog,
    ) -> PendingAgent {
        let agent = Agent {
            mailbox,
            body: Body {
                log,
                client: self.provider,
                failures: Vec::new(),
                schedules: crate::schedule::ScheduleRegistry::new(),
                gauges: gauge::Gauges::after(self.before),
                nudges: nudge::Nudges::new(!fleet.launch.policy.tools.is_empty()),
            },
            state: EngineState::Absent,
            losses: 0,
            fleet,
        };
        PendingAgent::new(agent, self.engine, self.sender)
    }
}

#[cfg(test)]
pub(crate) struct TestLaunch {
    pub(crate) policy: LaunchConfig,
    pub(crate) system: String,
    pub(crate) grants: GrantStack,
    pub(crate) definition: &'static EngineDefinition,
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
                tools: Toolset::offered(false),
                fuel: crate::agent::SPAWN_FUEL,
                ..LaunchConfig::for_test(&run_dir)
            },
            system: system.into(),
            grants: GrantStack::default(),
            definition: &crate::ENGINE_DEFINITIONS[0],
            scratch,
        })
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
