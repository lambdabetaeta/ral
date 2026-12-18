//! Construction, founding, resumption, and owner teardown.

mod lifecycle;

use crate::agent::EngineLost;
#[cfg(test)]
use crate::agent::SPAWN_FUEL;
use crate::agent::engine::{Engine, UninstalledEngine, uncertified_unused};
use crate::agent::factory::{Dialled, Factory};
#[cfg(test)]
use crate::agent::fleet::HELPER_IDLE;
use crate::agent::fleet::{Fleet, Launch, Name, Recipe};
use crate::agent::handle::Shared;
use crate::agent::index::BuiltinIndex;
use crate::agent::loan::Loanable;
use crate::agent::location::{self, BootFailure, Location};
use crate::agent::nursery::Nursery;
use crate::agent::{Admission, Agent, AgentHandle, Body, EngineState, Readings};
use crate::app::{SCRATCH_VAR, Scratch, guest_scratch_env};
use crate::bus::AgentMailbox;
use crate::failure::EngineStep;
use crate::provider::{Provider, Toolset};
use crate::record::Opening;
use crate::record::{AgentId, AgentLog, Inherited, Mail, Model, Resumed, Schedules, Selected};
use crate::shell_eval::builtins;
use ral_core::authority::policy::GrantStack;
use ral_core::carrier::Severed;
use ral_core::engine::EngineInstaller;
use ral_core::error::Error;
use ral_core::own::OwnDir;
use ral_core::path::{CwdPath, EnginePath, GuestPath};
use ral_core::process::ScopeNode;
use ral_core::protocol::{Attach, EngineSpec, Origin, SealedGrants};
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
fn unstarted(BootFailure { cause, uncertified }: BootFailure, run_dir: &OwnDir) -> io::Error {
    with_teardown_failures(
        io::Error::other(EngineLost::starting(&cause.severance(), run_dir)),
        uncertified.map(|why| uncertified_unused(&why)),
    )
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
    /// The parent and the home the child's is cut from.
    Agent(&'a AgentHandle, ScopeNode),
}

/// What a parent lends its child.
pub(crate) struct Terms {
    pub(crate) parent: Option<AgentHandle>,
    home: ScopeNode,
    pub(crate) fuel: u32,
    search: bool,
    admission: Admission,
    pub(crate) returns: bool,
}
impl Parent<'_> {
    fn terms(self, fleet: &Fleet) -> Terms {
        let launch = &fleet.launch;
        match self {
            Self::Human => Terms {
                parent: None,
                home: fleet.registry.root.child(),
                fuel: launch.fuel,
                search: launch.search,
                admission: launch.admission,
                returns: launch.returns,
            },
            Self::Agent(parent, home) => Terms {
                parent: Some(parent.clone()),
                home,
                fuel: parent.0.fuel.saturating_sub(1),
                search: parent.0.search,
                admission: Admission::Parent { idle: launch.idle },
                returns: true,
            },
        }
    }
}

#[allow(clippy::struct_excessive_bools, reason = "independent launch policies")]
pub struct LaunchConfig {
    pub system: String,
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
            system: "system".into(),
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
    Wire(WireLaunch),
}

/// A wire fleet's pre-dialled first engine, factory for subsequent engines,
/// spec, and launch recipe.
pub struct WireLaunch {
    pub first: Dialled,
    pub factory: Arc<dyn Factory>,
    pub spec: EngineSpec,
    pub recipe: ral_core::protocol::Recipe,
}

impl LaunchEngine {
    /// Reap a wire launch's pre-dialled engine, unused: the line for an end
    /// that could not be certified.
    fn discard(self) -> Option<String> {
        match self {
            Self::Identity { .. } => None,
            Self::Wire(wire) => wire
                .first
                .reaper
                .reap()
                .err()
                .map(|why| uncertified_unused(&why)),
        }
    }

    /// A guest machine's first dialled engine and factory, its scratch named by
    /// `SCRATCH_VAR`, and `ceiling`, the grant value its recipe resolves where it runs.
    #[must_use]
    pub fn guest(
        first: Dialled,
        factory: Arc<dyn Factory>,
        cwd: GuestPath,
        scratch: &GuestPath,
        ceiling: impl Into<ral_core::data::FOValue>,
    ) -> Self {
        let spec = EngineSpec::new(
            builtins::INSTALLER_TAG,
            EnginePath::Guest(GuestPath::from_static(guest_abi::layout::HOME)),
        );
        let recipe = ral_core::protocol::Recipe::new(EnginePath::Guest(cwd))
            .with_env(guest_scratch_env(scratch))
            .with_config(ceiling.into());
        Self::Wire(WireLaunch {
            first,
            factory,
            spec,
            recipe,
        })
    }
}

impl Fleet {
    pub(crate) fn found(
        cfg: LaunchConfig,
        launch_engine: LaunchEngine,
        installers: &'static [EngineInstaller],
    ) -> io::Result<(Arc<Self>, UninstalledEngine)> {
        Self::found_under(cfg, launch_engine, installers, SealedGrants::default())
    }

    pub(crate) fn found_under(
        cfg: LaunchConfig,
        launch_engine: LaunchEngine,
        installers: &'static [EngineInstaller],
        first_under: SealedGrants,
    ) -> io::Result<(Arc<Self>, UninstalledEngine)> {
        let LaunchConfig {
            system,
            run_dir,
            returns,
            admission,
            helper_idle,
            tools,
            max_tokens,
            allow_schedule,
            resume_on_reset,
            disk_warn_bytes,
            fuel,
            search,
            bureau,
            roles,
        } = cfg;
        let sessions_root = match run_dir.make_dir("sessions").and_then(|dir| {
            run_dir.sync()?;
            Ok(dir)
        }) {
            Ok(dir) => dir,
            Err(err) => return Err(with_teardown_failures(err.into(), launch_engine.discard())),
        };
        let lost = |s: Severed| io::Error::other(EngineLost::starting(&s, &run_dir));
        let founding = |recipe: &ral_core::protocol::Recipe| {
            recipe.clone().with_under(first_under).with_console(true)
        };
        let (location, engine_recipe, booted) = match launch_engine {
            LaunchEngine::Identity {
                scratch,
                cwd,
                grants,
                terminal,
            } => {
                let location = Location::identity(installers, terminal, Arc::clone(&scratch))
                    .map_err(|cause| unstarted(cause.into(), &run_dir))?;
                let recipe = ral_core::protocol::Recipe::new(EnginePath::Host(cwd.into_inner()))
                    .with_env(scratch.env().clone())
                    .with_grants(grants);
                let booted = location.make(Origin::Recipe(founding(&recipe)));
                (location, recipe, booted)
            }
            LaunchEngine::Wire(WireLaunch {
                first,
                factory,
                spec,
                recipe,
            }) => {
                let booted =
                    location::attach(first, Attach::recipe(spec.clone(), founding(&recipe)));
                (Location::Wire { spec, factory }, recipe, booted)
            }
        };
        let engine = booted.map_err(|failure| unstarted(failure, &run_dir))?;
        let names = match engine.read(|t| t.builtin_names()) {
            Ok(names) => names,
            Err(s) => return Err(with_teardown_failures(lost(s), engine.discard())),
        };
        let index = BuiltinIndex::resolve(names);
        let scratch: Arc<str> = match engine.read(|t| t.env_var(SCRATCH_VAR)) {
            Ok(Some(value)) => value.into(),
            Ok(None) => {
                return Err(with_teardown_failures(
                    io::Error::other(format!(
                        "the engine has no {SCRATCH_VAR} environment variable"
                    )),
                    engine.discard(),
                ));
            }
            Err(s) => return Err(with_teardown_failures(lost(s), engine.discard())),
        };
        let fleet = Self::new(Launch {
            returns,
            admission,
            idle: helper_idle,
            allow_schedule,
            resume_on_reset,
            tools,
            max_tokens,
            disk_warn_bytes,
            location,
            bureau,
            roles,
            scratch,
            recipe: Mutex::new(Recipe {
                template: system.into(),
                engine: engine_recipe,
            }),
            index,
            fuel,
            search,
            run_dir,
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
        reason = "construction takes the owner resources and reconciled folds separately"
    )]
    pub(crate) fn assemble(
        name: Name,
        engine: Engine,
        log: AgentLog,
        folds: (Mail, Schedules, Model),
        terms: Terms,
        provider: Arc<Provider>,
        fleet: Arc<Fleet>,
    ) -> Self {
        let Terms {
            parent,
            home,
            fuel,
            search,
            admission,
            ..
        } = terms;
        log.record_emitter().bind(home.clone());
        let mailbox = AgentMailbox::new(
            log.id(),
            home,
            log.record_emitter(),
            Arc::clone(&fleet.barrier),
            admission,
            parent.as_ref().map(|parent| parent.0.address.clone()),
            folds,
        );
        engine.install(&mailbox.address(), 0);
        let handle = AgentHandle(Arc::new(Shared {
            id: log.id(),
            name: name.name().to_string(),
            log_dir: log.dir().clone(),
            run_dir: fleet.launch.run_dir().clone(),
            started: Instant::now(),
            parent,
            fuel,
            search,
            address: mailbox.address(),
        }));
        fleet.registry.bind(&name, &handle);
        let readings = Readings::new(!fleet.launch.tools.is_empty());
        Self {
            handle,
            mailbox,
            body: Loanable::new(Body {
                log,
                client: provider,
                nursery: Nursery::default(),
                reply: None,
                failures: Vec::new(),
                pins: BTreeMap::default(),
                schedules: crate::schedule::ScheduleRegistry::new(),
                readings,
            }),
            state: EngineState::Live {
                engine,
                generation: 0,
            },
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
        engine: UninstalledEngine,
        template: &str,
        provider: Arc<Provider>,
        inherited: Option<Inherited>,
    ) -> Result<Self, Error> {
        let id = fresh_id();
        let terms = parent.terms(fleet);
        let parent = terms.parent.as_ref().map(AgentHandle::id);
        let returns = terms.returns;
        let log_name = name.name().to_string();
        let grants = match engine.read(|t| t.grant_stack()) {
            Ok(grants) => grants,
            Err(lost) => {
                return Err(crate::agent::engine::failure(EngineStep::Starting, &lost)
                    .with_hints(engine.discard()));
            }
        };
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
            return Err(with_teardown_failures(
                io::Error::other(refusal),
                engine.discard(),
            ));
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
        let (fleet, first_engine) =
            Fleet::found_under(cfg, engine, &crate::INSTALLERS, first_grants.clone())?;
        let recipe = fleet.launch.recipe();
        let mut founding = Some(first_engine);
        let mut roots: Vec<(Self, Resumed)> = Vec::new();
        for (id, name, grants) in std::iter::once((first_id, first_name, first_grants)).chain(live)
        {
            let reopened = (|| {
                let name = fleet
                    .registry
                    .name(&name)
                    .map_err(|why| io::Error::other(why.to_string()))?;
                let engine = match founding.take() {
                    Some(engine) => engine,
                    None => fleet
                        .launch
                        .location
                        .make(Origin::Recipe(
                            recipe.engine.clone().with_under(grants).with_console(true),
                        ))
                        .map_err(|failure| unstarted(failure, fleet.launch.run_dir()))?,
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
        engine: UninstalledEngine,
        template: &str,
        id: AgentId,
        provider: Arc<Provider>,
    ) -> io::Result<(Self, Resumed)> {
        let launch = &fleet.launch;
        let terms = Parent::Human.terms(fleet);
        let returns = terms.returns;
        let system = match launch.prompt_for(
            template,
            &engine,
            name.name(),
            terms.parent.as_ref(),
            returns,
            terms.fuel,
        ) {
            Ok(system) => system,
            Err(lost) => {
                return Err(with_teardown_failures(
                    io::Error::other(EngineLost::starting(&lost, launch.run_dir())),
                    engine.discard(),
                ));
            }
        };
        let (log, mail, schedules, model) = match AgentLog::reopen(
            &launch.sessions_root,
            id,
            provider.selected(),
            returns,
            &system,
            crate::app::now_unix_ms(),
        ) {
            Ok(opened) => opened,
            Err(err) => return Err(with_teardown_failures(err, engine.discard())),
        };
        let resumed = log.resumed_summary();
        let mut agent = Self::assemble(
            name,
            engine.into_installed(),
            log,
            (mail, schedules, model),
            terms,
            provider,
            fleet.clone(),
        );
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
        engine: UninstalledEngine,
        template: &str,
        provider: Arc<Provider>,
        open: impl FnOnce(&OwnDir, &Selected, &str) -> Result<(AgentLog, Mail, Schedules, Model), Error>,
    ) -> Result<Self, Error> {
        let launch = &fleet.launch;
        let system = match launch.prompt_for(
            template,
            &engine,
            name.name(),
            terms.parent.as_ref(),
            terms.returns,
            terms.fuel,
        ) {
            Ok(system) => system,
            Err(lost) => {
                return Err(crate::agent::engine::failure(EngineStep::Starting, &lost)
                    .with_hints(engine.discard()));
            }
        };
        let (log, mail, schedules, model) =
            match open(&launch.sessions_root, provider.selected(), &system) {
                Ok(opened) => opened,
                Err(err) => return Err(err.with_hints(engine.discard())),
            };
        Ok(Self::assemble(
            name,
            engine.into_installed(),
            log,
            (mail, schedules, model),
            terms,
            provider,
            fleet.clone(),
        ))
    }

    #[cfg(test)]
    pub(crate) fn seed(&self, prompt: String) {
        let _ = self.handle.steer(prompt, None);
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
            .make(Origin::Recipe(recipe.engine.with_console(false)))
            .map_err(|failure| Error::from(failure.cause).to_string())?;
        Self::born(
            &self.fleet,
            Parent::Agent(&self.handle, self.mailbox.home().child()),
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
        engine: LaunchEngine,
        provider: Arc<Provider>,
    ) -> io::Result<Self> {
        let (fleet, engine) = Fleet::found(cfg, engine, &crate::INSTALLERS)?;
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
        engine: LaunchEngine,
        provider: &Arc<Provider>,
    ) -> io::Result<Vec<(Self, Resumed)>> {
        Self::resume(cfg, engine, provider)
    }

    /// # Errors
    /// Refuses a scratch directory or session log that cannot be created.
    #[cfg(test)]
    pub fn for_test(system: &str) -> io::Result<Self> {
        Self::for_test_with(TestLaunch::new(system))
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
            system,
            allow_schedule,
            resume_on_reset,
            search,
            disk_warn_bytes,
            helper_idle,
            returns,
            admission,
            tools,
            fuel,
            installers,
            grants,
        } = cfg;
        let scratch = Arc::new(Scratch::for_test(crate::app::EXARCH, "agent")?);
        let run_dir = scratch.test_sibling("run")?;
        let config = LaunchConfig {
            system,
            run_dir,
            returns,
            admission,
            helper_idle,
            tools,
            max_tokens: None,
            allow_schedule,
            resume_on_reset,
            disk_warn_bytes,
            fuel,
            search,
            bureau: Arc::new(crate::provider::Bureau::scripted([])),
            roles: crate::provider::roles::Roles::default(),
        };
        let cwd = ral_core::host::cwd().expect("test process has a cwd");
        let engine = match wire {
            None => LaunchEngine::Identity {
                scratch: Arc::clone(&scratch),
                cwd,
                grants,
                terminal: ral_core::io::terminal::TerminalState::default(),
            },
            Some((first, factory)) => LaunchEngine::Wire(WireLaunch {
                first,
                factory,
                spec: EngineSpec::new(installers[0].tag, EnginePath::Host(cwd.as_path().into())),
                recipe: ral_core::protocol::Recipe::new(EnginePath::Host(cwd.into_inner()))
                    .with_env(scratch.env().clone())
                    .with_grants(grants),
            }),
        };
        let provider = Arc::new(Provider::scripted(
            "test-model",
            crate::provider::scripted::Script::new(),
        ));
        let (fleet, engine) = Fleet::found(config, engine, installers)?;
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
#[allow(clippy::struct_excessive_bools, reason = "independent launch policies")]
pub(crate) struct TestLaunch {
    pub(crate) system: String,
    pub(crate) grants: GrantStack,
    pub(crate) allow_schedule: bool,
    pub(crate) resume_on_reset: bool,
    pub(crate) search: bool,
    pub(crate) disk_warn_bytes: Option<u64>,
    pub(crate) helper_idle: Duration,
    pub(crate) returns: bool,
    pub(crate) admission: Admission,
    pub(crate) tools: Toolset,
    pub(crate) fuel: u32,
    pub(crate) installers: &'static [EngineInstaller],
}
#[cfg(test)]
impl TestLaunch {
    pub(crate) fn new(system: &str) -> Self {
        Self {
            system: system.to_string(),
            grants: GrantStack::default(),
            allow_schedule: false,
            resume_on_reset: false,
            search: true,
            disk_warn_bytes: None,
            helper_idle: HELPER_IDLE,
            returns: true,
            admission: Admission::Free,
            tools: Toolset::offered(false),
            fuel: SPAWN_FUEL,
            installers: &crate::INSTALLERS,
        }
    }
}
impl Drop for Agent {
    fn drop(&mut self) {
        self.body.schedules.clear();
        // An unwind leaves the fields to end the home and join helpers.
        if !std::thread::panicking() {
            let _unclaimed = self.teardown();
            self.recorder()
                .emit_or_end(crate::record::Forensic::SessionEnded);
        }
    }
}
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
