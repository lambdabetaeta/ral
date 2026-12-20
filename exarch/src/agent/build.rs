//! Construction, startup, resumption, and teardown.

mod lifecycle;

use crate::agent::EngineLost;
#[cfg(test)]
use crate::agent::SPAWN_FUEL;
use crate::agent::engine::Engine;
use crate::agent::factory::{Dialled, Factory};
use crate::agent::fleet::{Fleet, Launch, Name, Recipe};
use crate::agent::index::BuiltinIndex;
use crate::agent::location::{self, Location, Unbooted};
use crate::agent::nursery::Nursery;
use crate::agent::{Admission, Agent, Body, EngineState, gauge, nudge};
use crate::app::{SCRATCH_VAR, Scratch, guest_scratch_env};
use crate::bus::{AgentAddress, AgentIdentity, AgentMailbox};
use crate::failure::EngineStep;
use crate::provider::{Provider, Toolset};
use crate::record::Opening;
use crate::record::{AgentId, AgentLog, ControlState, Inherited, Resumed, Selected};
use crate::shell_eval::builtins;
use ral_core::authority::grant::value::Grant;
use ral_core::authority::policy::GrantStack;
use ral_core::carrier::Disconnect;
use ral_core::data::datum::Datum;
use ral_core::engine::EngineDefinition;
use ral_core::error::Error;
use ral_core::own::OwnDir;
use ral_core::path::{CwdPath, EnginePath, GuestPath};
use ral_core::process::ScopeNode;
use ral_core::protocol::{Attach, EngineSpec, FreshSession, Origin, RecordedGrants};
use std::{
    collections::BTreeMap,
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

pub(crate) fn fresh_id() -> AgentId {
    AgentId::new(NEXT_ID.fetch_add(1, Ordering::Relaxed))
}
static NEXT_ID: AtomicU64 = AtomicU64::new(0);
fn seed_id_counter(sessions_root: &OwnDir) -> io::Result<()> {
    if let Some(last) = AgentLog::session_ids(sessions_root)?.last() {
        NEXT_ID.fetch_max(last.get().saturating_add(1), Ordering::Relaxed);
    }
    Ok(())
}
fn with_teardown_failures(
    error: io::Error,
    failures: impl IntoIterator<Item = String>,
) -> io::Error {
    let failures: Vec<_> = failures.into_iter().collect();
    if failures.is_empty() {
        error
    } else {
        io::Error::other(format!("{error}\n{}", failures.join("\n")))
    }
}
/// A boot refused before any session could start, as a front-end hears it.
fn unstarted(unbooted: Unbooted, run_dir: &OwnDir) -> io::Error {
    io::Error::other(EngineLost::starting(&unbooted.disconnect_cause(), run_dir))
}
pub(crate) const FIRST_NAME: &str = "main";
const RESUME_NOTE: &str = "session resumed from disk; the shell is fresh: bindings, workers, and \
    cwd from before are gone, the scratch dir is new (read the environment variable EXARCH_SCRATCH \
    with env; scratch paths in the old context are dead), pinned state and scheduled events are \
    gone (exarch-pins `list \
    and exarch-schedules `list to confirm), and any sub-agents from before have ended.";

/// Whom a new agent answers. Every other difference is in [`Parent::terms`].
pub(crate) enum Parent<'a> {
    Human,
    Agent(&'a AgentAddress),
}

/// What a parent lends its child.
pub(crate) struct Terms {
    pub(crate) parent: Option<AgentAddress>,
    home: ScopeNode,
    pub(crate) fuel: u32,
    admission: Admission,
    pub(crate) returns: bool,
}
impl Parent<'_> {
    fn terms(self, fleet: &Fleet) -> Terms {
        let policy = &fleet.launch.policy;
        match self {
            Self::Human => Terms {
                parent: None,
                home: fleet.registry.root.child(),
                fuel: policy.fuel,
                admission: policy.admission,
                returns: policy.returns,
            },
            Self::Agent(parent) => Terms {
                parent: Some(parent.clone()),
                home: parent.home().child(),
                fuel: parent.fuel().saturating_sub(1),
                admission: Admission::Parent {
                    idle: policy.helper_idle,
                },
                returns: true,
            },
        }
    }
}

#[allow(clippy::struct_excessive_bools, reason = "independent launch policies")]
pub struct LaunchConfig {
    pub run_dir: OwnDir,
    pub returns: bool,
    pub admission: Admission,
    pub helper_idle: Duration,
    pub tools: Toolset,
    pub max_tokens: Option<u32>,
    pub allow_schedule: bool,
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
            run_dir: OwnDir::clone(run_dir),
            returns: false,
            admission: Admission::Gated,
            helper_idle: crate::agent::fleet::HELPER_IDLE,
            tools: Toolset::default(),
            max_tokens: None,
            allow_schedule: false,
            resume_on_reset: false,
            disk_warn_bytes: None,
            fuel: 0,
            search: false,
            bureau: Arc::new(crate::provider::Bureau::scripted([])),
            roles: crate::provider::roles::Roles::default(),
        }
    }
}

/// Where a fleet's ral engines run and how they are made.
pub enum LaunchEngine {
    Identity {
        scratch: Arc<Scratch>,
        cwd: CwdPath,
        grants: GrantStack,
        terminal: ral_core::io::terminal::TerminalState,
    },
    Wire(Box<WireLaunch>),
}

/// A wire fleet's first connection, its factory for later engines, and its startup parameters.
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

    /// A guest machine's first dialled engine and factory, its scratch named by
    /// `SCRATCH_VAR`, and `ceiling`, the grant value the guest resolves at startup.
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
    pub(crate) fn start(
        cfg: LaunchConfig,
        system: String,
        launch_engine: LaunchEngine,
        definitions: &'static [EngineDefinition],
        recorded: RecordedGrants,
    ) -> io::Result<(Arc<Self>, Engine)> {
        let run_dir = &cfg.run_dir;
        let sessions_root = run_dir.make_dir("sessions").and_then(|dir| {
            run_dir.sync()?;
            Ok(dir)
        })?;
        let lost = |s: Disconnect| io::Error::other(EngineLost::starting(&s, run_dir));
        let first_session = |session: &FreshSession| FreshSession {
            recorded,
            console: true,
            ..session.clone()
        };
        let (location, session, booted) = match launch_engine {
            LaunchEngine::Identity {
                scratch,
                cwd,
                grants,
                terminal,
            } => {
                let location = Location::identity(definitions, terminal, Arc::clone(&scratch))
                    .map_err(|cause| unstarted(Unbooted::Unmade(cause), run_dir))?;
                let session = FreshSession {
                    env: scratch.env().clone(),
                    ceiling: grants,
                    ..FreshSession::new(EnginePath::Host(cwd.into_inner()))
                };
                let booted = location.make(Origin::Fresh(first_session(&session)));
                (location, session, booted)
            }
            LaunchEngine::Wire(wire) => {
                let WireLaunch {
                    first,
                    factory,
                    spec,
                    session,
                } = *wire;
                let booted =
                    location::attach(first, Attach::fresh(spec.clone(), first_session(&session)));
                (Location::Wire { spec, factory }, session, booted)
            }
        };
        let engine = booted.map_err(|unbooted| unstarted(unbooted, run_dir))?;
        let index = BuiltinIndex::resolve(engine.read(|t| t.builtin_names()).map_err(lost)?);
        let scratch: Arc<str> = engine
            .read(|t| t.env_var(SCRATCH_VAR))
            .map_err(lost)?
            .ok_or_else(|| {
                io::Error::other(format!(
                    "the engine has no {SCRATCH_VAR} environment variable"
                ))
            })?
            .into();
        let fleet = Self::new(Launch {
            policy: cfg,
            location,
            scratch,
            recipe: Mutex::new(Recipe {
                template: system.into(),
                engine: session,
            }),
            index,
            sessions_root,
            #[cfg(test)]
            _scratch: None,
        });
        Ok((fleet, engine))
    }
}

impl Agent {
    #[allow(
        clippy::too_many_arguments,
        reason = "construction takes the owner resources and control state separately"
    )]
    pub(crate) fn assemble(
        name: Name,
        engine: Engine,
        log: AgentLog,
        control: ControlState,
        terms: Terms,
        provider: Arc<Provider>,
        fleet: Arc<Fleet>,
    ) -> Self {
        let Terms {
            parent,
            home,
            fuel,
            admission,
            ..
        } = terms;
        let journal = log.seam().clone();
        journal.bind(home.clone());
        let mailbox = AgentMailbox::new(
            AgentIdentity {
                id: log.id(),
                name: Arc::clone(name.as_arc()),
                log_dir: log.dir().clone(),
                started: Instant::now(),
                parent,
                fuel,
                home,
                admission,
                journal,
                barrier: Arc::clone(&fleet.barrier),
            },
            control,
        );
        engine.install(mailbox.address(), 0);
        fleet.registry.bind(&name, mailbox.address());
        Self {
            mailbox,
            body: Body {
                log,
                client: provider,
                nursery: Nursery::default(),
                reply: None,
                failures: Vec::new(),
                pins: BTreeMap::default(),
                schedules: crate::schedule::ScheduleRegistry::new(),
                gauges: gauge::Gauges::default(),
                nudges: nudge::Nudges::new(!fleet.launch.policy.tools.is_empty()),
            },
            state: EngineState::Live { engine },
            losses: 0,
            fleet,
            _name: name,
        }
    }

    /// A new agent under `parent`, in a fresh log, its prompt rendered from `template`.
    pub(crate) fn born(
        fleet: &Arc<Fleet>,
        parent: Parent<'_>,
        name: Name,
        engine: Engine,
        template: &str,
        provider: Arc<Provider>,
        inherited: Option<Inherited>,
    ) -> Result<Self, Error> {
        let id = fresh_id();
        let terms = parent.terms(fleet);
        let parent = terms.parent.as_ref().map(AgentAddress::id);
        let returns = terms.returns;
        let log_name = Arc::clone(name.as_arc());
        let grants = engine
            .read(|t| t.recorded_grants())
            .map_err(|lost| crate::agent::engine::failure(EngineStep::Starting, &lost))?;
        Self::hatch(
            fleet,
            terms,
            name,
            engine,
            template,
            provider,
            |sessions, selected, system| {
                AgentLog::create(
                    sessions,
                    id,
                    Opening {
                        parent,
                        name: &log_name,
                        returns,
                        selected,
                        system,
                        inherited,
                        grants,
                    },
                )
                .map_err(|error| {
                    error.with_context(format!(
                        "could not open the session log of agent '{log_name}'"
                    ))
                })
            },
        )
    }

    /// Reopen the human's children not closed with `/close`, with fresh engines.
    ///
    /// # Errors
    /// Refuses chat, wire engines, missing sessions, or failed construction.
    pub(crate) fn resume(
        cfg: LaunchConfig,
        system: String,
        engine: LaunchEngine,
        provider: &Arc<Provider>,
    ) -> io::Result<Vec<(Self, Resumed)>> {
        let refusal = if cfg.tools.is_empty() {
            Some("cannot resume a chat session: chat keeps no resumable harness history")
        } else if matches!(engine, LaunchEngine::Wire(_)) {
            Some(
                "--resume is unavailable for a wire engine: the engine process is gone; resume an identity session instead",
            )
        } else {
            None
        };
        if let Some(refusal) = refusal {
            return Err(io::Error::other(refusal));
        }
        let sessions_root = cfg.run_dir.dir("sessions")?;
        seed_id_counter(&sessions_root)?;
        let mut live = AgentLog::human_children(&sessions_root)?.into_iter();
        let Some((first_id, first_name, first_grants)) = live.next() else {
            return Err(io::Error::other(format!(
                "cannot resume {}: no session is open there; were they all closed with /close?",
                cfg.run_dir
            )));
        };
        let (fleet, first_engine) = Fleet::start(
            cfg,
            system,
            engine,
            &crate::ENGINE_DEFINITIONS,
            first_grants.clone(),
        )?;
        let recipe = fleet.launch.recipe();
        let mut first_engine = Some(first_engine);
        let mut roots: Vec<(Self, Resumed)> = Vec::new();
        for (id, name, grants) in std::iter::once((first_id, first_name, first_grants)).chain(live)
        {
            let reopened = (|| {
                let name = fleet
                    .registry
                    .name(&name)
                    .map_err(|why| io::Error::other(why.to_string()))?;
                let engine = match first_engine.take() {
                    Some(engine) => engine,
                    None => fleet
                        .launch
                        .location
                        .make(Origin::Fresh(FreshSession {
                            recorded: grants,
                            console: true,
                            ..recipe.engine.clone()
                        }))
                        .map_err(|unbooted| unstarted(unbooted, fleet.launch.run_dir()))?,
                };
                Self::reopen(&fleet, name, engine, &recipe.template, id, provider.clone())
            })();
            match reopened {
                Ok(root) => roots.push(root),
                Err(error) => {
                    let failures: Vec<_> = roots
                        .into_iter()
                        .flat_map(|(agent, _)| agent.discard())
                        .collect();
                    return Err(with_teardown_failures(error, failures));
                }
            }
        }
        Ok(roots)
    }

    fn reopen(
        fleet: &Arc<Fleet>,
        name: Name,
        engine: Engine,
        template: &str,
        id: AgentId,
        provider: Arc<Provider>,
    ) -> io::Result<(Self, Resumed)> {
        let launch = &fleet.launch;
        let terms = Parent::Human.terms(fleet);
        let returns = terms.returns;
        let system = launch
            .prompt_for(
                template,
                &engine,
                name.name(),
                terms.parent.as_ref(),
                returns,
                terms.fuel,
            )
            .map_err(|lost| io::Error::other(EngineLost::starting(&lost, launch.run_dir())))?;
        let (log, control) = AgentLog::reopen(
            &launch.sessions_root,
            id,
            provider.selected(),
            returns,
            &system,
            crate::app::now_unix_ms(),
        )?;
        let resumed = log.resumed_summary();
        let mut agent = Self::assemble(name, engine, log, control, terms, provider, fleet.clone());
        if let Err(error) = agent
            .body
            .log
            .import_note(genai::chat::ChatMessage::user(RESUME_NOTE))
        {
            return Err(with_teardown_failures(
                io::Error::other(error),
                agent.discard(),
            ));
        }
        Ok((agent, resumed))
    }

    fn hatch(
        fleet: &Arc<Fleet>,
        terms: Terms,
        name: Name,
        engine: Engine,
        template: &str,
        provider: Arc<Provider>,
        open: impl FnOnce(&OwnDir, &Selected, &str) -> Result<(AgentLog, ControlState), Error>,
    ) -> Result<Self, Error> {
        let launch = &fleet.launch;
        let system = launch
            .prompt_for(
                template,
                &engine,
                name.name(),
                terms.parent.as_ref(),
                terms.returns,
                terms.fuel,
            )
            .map_err(|lost| crate::agent::engine::failure(EngineStep::Starting, &lost))?;
        let (log, control) = open(&launch.sessions_root, provider.selected(), &system)?;
        Ok(Self::assemble(
            name,
            engine,
            log,
            control,
            terms,
            provider,
            fleet.clone(),
        ))
    }

    #[cfg(test)]
    pub(crate) fn seed(&self, prompt: String) {
        let _ = self.address().steer(prompt, None);
    }

    #[cfg(test)]
    pub(crate) fn fresh_child(&self) -> Result<Self, String> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        self.fresh_child_named(&format!("fresh-{}", SEQ.fetch_add(1, Ordering::Relaxed)))
    }

    #[cfg(test)]
    pub(crate) fn fresh_child_named(&self, name: &str) -> Result<Self, String> {
        let name = self
            .fleet
            .registry
            .name(name)
            .map_err(|error| error.to_string())?;
        let recipe = self.fleet.launch.recipe();
        let engine = self
            .fleet
            .launch
            .location
            .make(Origin::Fresh(FreshSession {
                console: false,
                ..recipe.engine
            }))
            .map_err(|unbooted| Error::from(unbooted).to_string())?;
        Self::born(
            &self.fleet,
            Parent::Agent(self.address()),
            name,
            engine,
            &recipe.template,
            self.body.client.clone(),
            None,
        )
        .map_err(|error| error.to_string())
    }

    /// # Errors
    /// Refuses an engine or session log that cannot be opened.
    #[cfg(test)]
    pub fn born_for_test(
        cfg: LaunchConfig,
        system: String,
        engine: LaunchEngine,
        provider: Arc<Provider>,
    ) -> io::Result<Self> {
        let (fleet, engine) = Fleet::start(
            cfg,
            system,
            engine,
            &crate::ENGINE_DEFINITIONS,
            RecordedGrants::default(),
        )?;
        let name = fleet
            .registry
            .name(FIRST_NAME)
            .map_err(|why| io::Error::other(why.to_string()))?;
        let template = fleet.launch.recipe().template;
        Self::born(
            &fleet,
            Parent::Human,
            name,
            engine,
            &template,
            provider,
            None,
        )
        .map_err(io::Error::other)
    }

    /// # Errors
    /// Refuses chat, wire engines, missing sessions, or failed construction.
    #[cfg(test)]
    pub fn resume_for_test(
        cfg: LaunchConfig,
        system: String,
        engine: LaunchEngine,
        provider: &Arc<Provider>,
    ) -> io::Result<Vec<(Self, Resumed)>> {
        Self::resume(cfg, system, engine, provider)
    }

    /// # Errors
    /// Refuses a scratch directory or session log that cannot be created.
    #[cfg(test)]
    pub fn for_test(system: &str) -> io::Result<Self> {
        Self::for_test_with(TestLaunch::try_new(system)?)
    }

    /// # Errors
    /// Refuses a scratch directory or session log that cannot be created.
    /// # Panics
    /// If the test process has no cwd.
    #[cfg(test)]
    pub(crate) fn for_test_with(cfg: TestLaunch) -> io::Result<Self> {
        Self::launched_for_test(cfg, None).map(|(agent, _scratch)| agent)
    }

    /// A trunk under `cfg` over `first`, replaced through `factory`; the
    /// caller keeps the scratch while the trunk runs.
    #[cfg(all(test, unix))]
    pub(crate) fn wire_for_test(
        cfg: TestLaunch,
        first: Dialled,
        factory: Arc<dyn Factory>,
    ) -> (Self, Arc<Scratch>) {
        Self::launched_for_test(cfg, Some((first, factory))).expect("a wire test trunk")
    }

    #[cfg(test)]
    fn launched_for_test(
        cfg: TestLaunch,
        wire: Option<(Dialled, Arc<dyn Factory>)>,
    ) -> io::Result<(Self, Arc<Scratch>)> {
        let TestLaunch {
            policy,
            system,
            definitions,
            grants,
            scratch,
        } = cfg;
        let cwd = ral_core::host::cwd().expect("test process has a cwd");
        let engine = match wire {
            None => LaunchEngine::Identity {
                scratch: Arc::clone(&scratch),
                cwd,
                grants,
                terminal: ral_core::io::terminal::TerminalState::default(),
            },
            Some((first, factory)) => LaunchEngine::Wire(Box::new(WireLaunch {
                first,
                factory,
                spec: EngineSpec::new(definitions[0].tag, EnginePath::Host(cwd.as_path().into())),
                session: FreshSession {
                    env: scratch.env().clone(),
                    ceiling: grants,
                    ..FreshSession::new(EnginePath::Host(cwd.into_inner()))
                },
            })),
        };
        let provider = Arc::new(Provider::scripted(
            "test-model",
            crate::provider::scripted::Script::new(),
        ));
        let (fleet, engine) = Fleet::start(
            policy,
            system,
            engine,
            definitions,
            RecordedGrants::default(),
        )?;
        let name = fleet
            .registry
            .name(FIRST_NAME)
            .map_err(|why| io::Error::other(why.to_string()))?;
        let template = fleet.launch.recipe().template;
        Self::born(
            &fleet,
            Parent::Human,
            name,
            engine,
            &template,
            provider,
            None,
        )
        .map(|agent| (agent, scratch))
        .map_err(io::Error::other)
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

    fn try_new(system: &str) -> io::Result<Self> {
        let scratch = Arc::new(Scratch::for_test(crate::app::EXARCH, "agent")?);
        let run_dir = scratch.test_sibling("run")?;
        Ok(Self {
            policy: LaunchConfig {
                search: true,
                returns: true,
                admission: Admission::Free,
                tools: Toolset::offered(false),
                fuel: SPAWN_FUEL,
                ..LaunchConfig::for_test(&run_dir)
            },
            system: system.to_string(),
            grants: GrantStack::default(),
            definitions: &crate::ENGINE_DEFINITIONS,
            scratch,
        })
    }
}
impl Drop for Agent {
    fn drop(&mut self) {
        self.body.schedules.clear();
        // An unwind leaves the fields to end the home and join helpers.
        if !std::thread::panicking() {
            let _unclaimed = self.teardown();
            self.seam()
                .emit_or_end(crate::record::Forensic::SessionEnded);
        }
    }
}
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
