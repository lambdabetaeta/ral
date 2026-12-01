//! Construction, in-place rebuilding, and owner teardown.

use crate::agent::EngineLost;
#[cfg(test)]
use crate::agent::SPAWN_FUEL;
use crate::agent::engine::Engine;
use crate::agent::factory::Factory;
#[cfg(test)]
use crate::agent::fleet::HELPER_IDLE;
use crate::agent::fleet::{Fleet, Launch, Name, Registry};
use crate::agent::handle::Shared;
use crate::agent::index::BuiltinIndex;
use crate::agent::loan::Loanable;
use crate::agent::nursery::Nursery;
use crate::agent::{Admission, Agent, AgentHandle, Body, Readings};
use crate::app::{SCRATCH_VAR, Scratch, guest_scratch_env};
use crate::bus::{AgentMailbox, Emitter};
use crate::provider::{Provider, Toolset};
use crate::record::Opening;
use crate::record::{AgentId, AgentLog, Inherited, Mail, Model, Resumed, Schedules, Selected};
use crate::shell_eval::builtins;
use ral_core::authority::policy::GrantStack;
use ral_core::carrier::{Severed, WireTransport};
use ral_core::engine::EngineInstaller;
use ral_core::error::Error;
use ral_core::fact::EngineStep;
use ral_core::own::OwnDir;
use ral_core::path::{CwdPath, EnginePath, GuestPath};
use ral_core::process::ScopeNode;
use ral_core::protocol::channel::{Liveness, WireStream};
use ral_core::protocol::{Attach, EngineSpec, Root};
use ral_core::sync::LockExt;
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
fn with_teardown_failures(error: io::Error, failures: &[String]) -> io::Error {
    if failures.is_empty() {
        error
    } else {
        io::Error::other(format!("{error}\n{}", failures.join("\n")))
    }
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
    fn terms(self, launch: &Launch, registry: &Registry) -> Terms {
        match self {
            Self::Human => Terms {
                parent: None,
                home: registry.root.child(),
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
    pub factory: Option<Arc<dyn Factory>>,
    pub bureau: Arc<crate::provider::Bureau>,
    pub roles: crate::provider::roles::Roles,
}
/// Where a root's ral engine runs.
pub enum RootEngine {
    Identity {
        scratch: Arc<Scratch>,
        cwd: CwdPath,
        grants: GrantStack,
        terminal: ral_core::io::terminal::TerminalState,
    },
    Wire(WireRoot),
}

/// A wire engine's control stream and attach, made by [`RootEngine::guest`]:
/// its ceiling crosses unresolved in `Root::config`, never as grants resolved
/// on this host, whose objects the engine's host may not have.
pub struct WireRoot {
    transport: Box<WireTransport>,
    attach: Attach,
}

impl RootEngine {
    /// A guest engine's control stream, its scratch named by `SCRATCH_VAR`,
    /// and `ceiling`, the grant value its recipe resolves where it runs.
    ///
    /// # Errors
    /// Refuses a control stream that cannot be adopted.
    pub fn guest(
        stream: WireStream,
        cwd: GuestPath,
        scratch: &GuestPath,
        ceiling: impl Into<ral_core::data::FOValue>,
    ) -> Result<Self, String> {
        let transport = WireTransport::adopt(stream, Liveness::default())
            .map_err(|e| format!("could not take control of the machine: {e}"))?;
        let root = Root::new(EnginePath::Guest(cwd))
            .with_env(guest_scratch_env(scratch))
            .with_config(ceiling.into());
        let attach = Attach::root(
            EngineSpec::new(
                builtins::INSTALLER_TAG,
                EnginePath::Guest(scratch.join("home")),
            ),
            root,
        );
        Ok(Self::Wire(WireRoot {
            transport: Box::new(transport),
            attach,
        }))
    }
}
impl Fleet {
    pub(crate) fn found(
        cfg: LaunchConfig,
        root_engine: RootEngine,
        installers: &'static [EngineInstaller],
    ) -> io::Result<(Arc<Self>, Engine)> {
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
            factory,
            bureau,
            roles,
        } = cfg;
        if matches!(&root_engine, RootEngine::Wire(_)) && fuel > 0 && factory.is_none() {
            return Err(io::Error::other(
                "a wire root with spawn fuel needs an engine factory to make helper engines with: pass one via LaunchConfig::factory, or build this root with fuel: 0",
            ));
        }
        let sessions_root = run_dir.make_dir("sessions")?;
        run_dir.sync()?;
        let lost = |s: Severed| io::Error::other(EngineLost::starting(&s, &run_dir));
        let engine = match root_engine {
            RootEngine::Identity {
                scratch,
                cwd,
                grants,
                terminal,
            } => Engine::root(installers, cwd, grants, terminal, scratch).map_err(lost)?,
            RootEngine::Wire(WireRoot { transport, attach }) => {
                Engine::wire(*transport, attach).map_err(lost)?
            }
        };
        let index = BuiltinIndex::resolve(
            engine
                .read(ral_core::fact::ProbeSubject::BuiltinNames, |t| {
                    t.builtin_names()
                })
                .map_err(lost)?,
        );
        let scratch: Arc<str> = engine
            .read(
                ral_core::fact::ProbeSubject::EnvVar(SCRATCH_VAR.into()),
                |t| t.env_var(SCRATCH_VAR),
            )
            .map_err(lost)?
            .ok_or_else(|| {
                io::Error::other(format!(
                    "the engine has no {SCRATCH_VAR} environment variable"
                ))
            })?
            .into();
        let system: Arc<str> = system
            .replace(crate::prompt::SCRATCH_PLACEHOLDER, &scratch)
            .into();
        let fleet = Self::new(Launch {
            returns,
            admission,
            idle: helper_idle,
            allow_schedule,
            resume_on_reset,
            tools,
            max_tokens,
            disk_warn_bytes,
            factory,
            bureau,
            roles,
            scratch,
            system: Mutex::new(system),
            index,
            fuel,
            search,
            run_dir,
            sessions_root,
            engine: Mutex::new(engine.rebirth()),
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
        engine.transport().bind(home.clone());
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
            engine: Some(engine),
            generation: 0,
            fleet,
            _name: name,
        }
    }
    /// A new agent under `parent`, in a fresh log.
    pub(crate) fn born(
        fleet: &Arc<Fleet>,
        parent: Parent<'_>,
        name: Name,
        engine: Engine,
        provider: Arc<Provider>,
        inherited: Option<Inherited>,
    ) -> Result<Self, Error> {
        let id = fresh_id();
        let terms = parent.terms(&fleet.launch, &fleet.registry);
        let parent = terms.parent.as_ref().map(AgentHandle::id);
        let returns = terms.returns;
        let log_name = name.name().to_string();
        Self::hatch(
            fleet,
            terms,
            name,
            engine,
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
        engine: RootEngine,
        provider: &Arc<Provider>,
    ) -> io::Result<Vec<(Self, Resumed)>> {
        if cfg.tools.is_empty() {
            return Err(io::Error::other(
                "cannot resume a chat session: chat keeps no resumable harness history",
            ));
        }
        if matches!(engine, RootEngine::Wire(_)) {
            return Err(io::Error::other(
                "--resume is unavailable for a wire engine: the engine process is gone; resume an identity session instead",
            ));
        }
        let sessions_root = cfg.run_dir.dir("sessions")?;
        seed_id_counter(&sessions_root)?;
        let mut live = AgentLog::human_children(&sessions_root)?.into_iter();
        let Some(first) = live.next() else {
            return Err(io::Error::other(format!(
                "cannot resume {}: no session is open there; were they all closed with /close?",
                cfg.run_dir
            )));
        };
        let (fleet, first_engine) = Fleet::found(cfg, engine, &crate::INSTALLERS)?;
        let mut founding = Some(first_engine);
        let mut roots: Vec<(Self, Resumed)> = Vec::new();
        for (id, name) in std::iter::once(first).chain(live) {
            let reopened = (|| {
                let name = fleet
                    .registry
                    .name(&name)
                    .map_err(|why| io::Error::other(why.to_string()))?;
                let engine = founding.take().map_or_else(|| fleet.launch.engine(), Ok)?;
                Self::reopen(&fleet, name, engine, id, provider.clone())
            })();
            match reopened {
                Ok(root) => roots.push(root),
                Err(error) => {
                    let failures: Vec<_> = roots
                        .into_iter()
                        .flat_map(|(agent, _)| agent.discard())
                        .collect();
                    return Err(with_teardown_failures(error, &failures));
                }
            }
        }
        Ok(roots)
    }

    fn reopen(
        fleet: &Arc<Fleet>,
        name: Name,
        engine: Engine,
        id: AgentId,
        provider: Arc<Provider>,
    ) -> io::Result<(Self, Resumed)> {
        let terms = Parent::Human.terms(&fleet.launch, &fleet.registry);
        let returns = terms.returns;
        let launch = &fleet.launch;
        let system = launch
            .prompt_for(&engine, &terms, name.name())
            .map_err(|lost| io::Error::other(EngineLost::starting(&lost, launch.run_dir())))?;
        let (log, mail, schedules, model) = AgentLog::reopen(
            &launch.sessions_root,
            id,
            provider.selected(),
            returns,
            &system,
            crate::app::now_unix_ms(),
        )?;
        let resumed = log.resumed_summary();
        let mut agent = Self::assemble(
            name,
            engine,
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
                &agent.discard(),
            ));
        }
        Ok((agent, resumed))
    }
    fn hatch(
        fleet: &Arc<Fleet>,
        terms: Terms,
        name: Name,
        engine: Engine,
        provider: Arc<Provider>,
        open: impl FnOnce(&OwnDir, &Selected, &str) -> Result<(AgentLog, Mail, Schedules, Model), Error>,
    ) -> Result<Self, Error> {
        let launch = &fleet.launch;
        let system = launch
            .prompt_for(&engine, &terms, name.name())
            .map_err(|lost| crate::agent::engine::failure(EngineStep::Starting, &lost))?;
        let (log, mail, schedules, model) =
            open(&launch.sessions_root, provider.selected(), &system)?;
        Ok(Self::assemble(
            name,
            engine,
            log,
            (mail, schedules, model),
            terms,
            provider,
            fleet.clone(),
        ))
    }
    fn swap_engine(&mut self, fresh: Engine) -> Engine {
        fresh.inherit(self.engine());
        let outgoing = self
            .engine
            .replace(fresh)
            .expect("swap replaces a live engine");
        self.generation += 1;
        self.engine()
            .install(&self.mailbox.address(), self.generation);
        outgoing
    }

    pub(crate) fn rebind(&mut self, req: crate::bus::RebindRequest) {
        let crate::bus::RebindRequest {
            grants,
            cwd,
            system,
            mode,
            reply,
        } = req;
        if mode == crate::agent::RebindMode::SpareBusy {
            let workers = self
                .engine()
                .read(ral_core::fact::ProbeSubject::Workers, |t| t.workers());
            let mut all_busy = match workers {
                Ok(w) => w
                    .into_iter()
                    .map(|w| format!("worker {} ({})", w.id, w.title))
                    .collect::<Vec<_>>(),
                Err(cause) => {
                    let _ = reply.send(crate::agent::RebindOutcome::Failed(cause.to_string()));
                    return;
                }
            };
            all_busy.extend(self.body.nursery.unjoined_names());
            if !all_busy.is_empty() {
                let _ = reply.send(crate::agent::RebindOutcome::Busy { workers: all_busy });
                return;
            }
        }
        if let Err(why) = self.recorder().check_available() {
            let _ = reply.send(crate::agent::RebindOutcome::Failed(why.to_string()));
            return;
        }
        let Some(current) = self.engine().rebirth() else {
            let _ = reply.send(crate::agent::RebindOutcome::Failed(
                "no engine rebirth available".to_string(),
            ));
            return;
        };
        let next_rebirth = current.with_grants_and_cwd(grants, cwd);
        let fresh = match next_rebirth.boot() {
            Ok(f) => f,
            Err(cause) => {
                let _ = reply.send(crate::agent::RebindOutcome::Failed(cause.to_string()));
                return;
            }
        };
        let next_template: Option<Arc<str>> = system.map(|s| {
            Arc::from(s.replace(
                crate::prompt::SCRATCH_PLACEHOLDER,
                &self.fleet.launch.scratch,
            ))
        });
        let spawned = self.handle.0.parent.is_some();
        let returns = self.fleet.launch.returns;
        let spawns = self.handle.0.fuel > 0;
        let rendered = match next_template.as_deref() {
            Some(tmpl) => self.fleet.launch.prompt_for_template(
                tmpl,
                &fresh,
                spawned,
                returns,
                spawns,
                &self.handle.0.name,
            ),
            None => self.fleet.launch.prompt_for_flags(
                &fresh,
                spawned,
                returns,
                spawns,
                &self.handle.0.name,
            ),
        };
        let system = match rendered {
            Ok(s) => s,
            Err(lost) => {
                let _ = fresh.end();
                let _ = reply.send(crate::agent::RebindOutcome::Failed(lost.to_string()));
                return;
            }
        };

        let mut teardown_failures = self.body.nursery.dismiss_all();
        self.body.nursery = Nursery::default();
        self.mailbox.clear_gone();

        let outgoing = self.swap_engine(fresh);
        if let Err(cause) = outgoing.end() {
            teardown_failures.push(cause.to_string());
        }
        if let Some(tmpl) = next_template {
            *self.fleet.launch.system.lock_ignore_poison() = tmpl;
        }
        *self.fleet.launch.engine.lock_ignore_poison() = Some(next_rebirth);
        if let Err(why) = self.body.log.set_system(system) {
            teardown_failures.push(why.to_string());
        }
        let _ = reply.send(crate::agent::RebindOutcome::Rebound { teardown_failures });
    }

    pub(crate) fn clear(&mut self) -> Result<(), String> {
        self.body
            .log
            .prepare_clear()
            .map_err(|why| why.to_string())?;
        let fresh = self.engine().prepare_rebirth()?;
        let failures = self.body.nursery.dismiss_all();
        self.body.failures.extend(failures);
        self.body.nursery = Nursery::default();
        if let Err(failure) = self.body.log.clear() {
            self.body.retire_engine(&self.handle.0.name, &fresh);
            return Err(failure.to_string());
        }
        let outgoing = self.swap_engine(fresh);
        self.body.retire_engine(&self.handle.0.name, &outgoing);
        self.body.pins.clear();
        #[allow(
            clippy::redundant_closure_for_method_calls,
            reason = "the method item is not general enough for try_transact's higher-ranked lifetime"
        )]
        let cleared = self.mailbox.try_transact(|txn| txn.clear());
        self.body.schedules.clear();
        self.body.readings = self.body.readings.reborn();
        cleared.map_err(|why| why.to_string())
    }
    pub(crate) fn rewind(&mut self, anchor: u64, emit: &Emitter) -> Result<(), String> {
        self.couple(emit);
        self.body
            .log
            .rewind(anchor)
            .map_err(|error| error.to_string())?;
        self.body.readings.nudges = self.body.readings.nudges.reborn();
        Ok(())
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
        let engine = self
            .fleet
            .launch
            .engine()
            .map_err(|error| error.to_string())?;
        Self::born(
            &self.fleet,
            Parent::Agent(&self.handle, self.mailbox.home().child()),
            name,
            engine,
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
        engine: RootEngine,
        provider: Arc<Provider>,
    ) -> io::Result<Self> {
        let (fleet, engine) = Fleet::found(cfg, engine, &crate::INSTALLERS)?;
        let name = fleet
            .registry
            .name(FIRST_NAME)
            .map_err(|why| io::Error::other(why.to_string()))?;
        Self::born(&fleet, Parent::Human, name, engine, provider, None).map_err(io::Error::other)
    }
    /// # Errors
    /// Refuses chat, wire engines, missing sessions, or failed construction.
    #[cfg(test)]
    pub fn resume_for_test(
        cfg: LaunchConfig,
        engine: RootEngine,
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
            factory: None,
            bureau: Arc::new(crate::provider::Bureau::scripted([])),
            roles: crate::provider::roles::Roles::default(),
        };
        let engine = RootEngine::Identity {
            scratch,
            cwd: ral_core::host::cwd().expect("test process has a cwd"),
            grants,
            terminal: ral_core::io::terminal::TerminalState::default(),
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
        Self::born(&fleet, Parent::Human, name, engine, provider, None).map_err(io::Error::other)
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
        // An unwind leaves the fields to end the home and join helpers (A3).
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
