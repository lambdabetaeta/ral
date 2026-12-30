//! The fleet's owner: launch the human's children, carry the process's signals, and join them.

use crate::agent::fleet::Fleet;
use crate::agent::recover::{self as owners, Assembled, PreparedRun};
#[cfg(feature = "vm")]
pub(crate) use crate::agent::{Dialled, Engine, Factory, Reaper, undialled};
#[cfg(feature = "vm")]
pub use crate::agent::{EngineLost, FolderHost, LocationError, Rebind, RebindOutcome};
pub use crate::agent::{LaunchConfig, LaunchEngine};
use crate::agent_directory::AgentDirectory;
use crate::app::BOARD;
use crate::board::Board;
use crate::bus::Run;
use crate::provider::Provider;
#[cfg(any(test, feature = "test-util"))]
use crate::provider::ProviderSource;
pub use crate::record::Stage;
use crate::record::{
    AgentId, Brief, Decision, Draft, Line, LocalControl, NonEmpty, PostId, Resumed, SeedKind,
    recover::{self, Recovered, Unwritten},
};
#[cfg(any(test, feature = "test-util"))]
use ral_core::own::OwnDir;
use ral_core::path::shown;
use ral_core::process::{AmbientForward, RootCause, Scope};
use ral_core::protocol::RecordedGrants;
use ral_core::sync::LockExt;
use std::{collections::BTreeMap, io, sync::Arc};

/// Owns a fleet and joins the human's children.
pub struct Host {
    signals: Option<AmbientForward>,
    fleet: Arc<Fleet>,
    resumed: BTreeMap<AgentId, Resumed>,
    /// The length of the first open agent's system prompt.
    pub(crate) system_size: usize,
}

impl Host {
    /// Start a fleet and launch the human's first child under `recorded`.
    ///
    /// # Errors
    /// The agent's engine, log, or thread could not be started.
    pub fn start(
        cfg: LaunchConfig,
        system: String,
        engine: LaunchEngine,
        provider: Arc<Provider>,
        recorded: RecordedGrants,
        stage: Option<Stage>,
    ) -> io::Result<(Self, Vec<(AgentId, PostId)>)> {
        Launch::starting(cfg, system, engine, provider, recorded, stage)?.activate()
    }

    /// Reopen and launch the human's open children in a recorded run. `provider`
    /// is the model that the launch names for them; without it each keeps its own.
    ///
    /// # Errors
    /// An agent could not be reopened or its thread could not be started.
    pub(crate) fn resume(
        cfg: LaunchConfig,
        system: String,
        engine: LaunchEngine,
        provider: Option<&Arc<Provider>>,
        tree: recover::ValidatedTree,
        admitted: recover::ResumeEvidence,
        options: &recover::ResumeOptions,
    ) -> io::Result<(Self, Vec<(AgentId, PostId)>)> {
        Launch::resumption(cfg, system, engine, provider, tree, admitted, options)?.activate()
    }

    #[cfg(test)]
    pub(crate) fn claim(fleet: Arc<Fleet>) -> Self {
        let signals = crate::signals::face(&fleet.log).expect("face");
        Self {
            signals: Some(signals),
            fleet,
            resumed: BTreeMap::new(),
            system_size: 0,
        }
    }

    /// Recovery state for each reopened agent; empty for a new run.
    pub(crate) fn resumed(&self) -> &BTreeMap<AgentId, Resumed> {
        &self.resumed
    }

    /// The variables set outside that the run's grants hold back.
    pub(crate) fn not_given(&self) -> &[String] {
        &self.fleet.launch.not_given
    }

    /// The human's children, in birth order, until they are joined.
    #[cfg(any(test, feature = "test-util"))]
    pub fn children(&self) -> Vec<AgentId> {
        self.fleet.unjoined(None).iter().map(|who| who.id).collect()
    }

    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn provider_source(&self) -> &Arc<ProviderSource> {
        &self.fleet.launch.policy.provider_source
    }

    pub(crate) fn directory(&self) -> AgentDirectory {
        AgentDirectory::new(Arc::clone(&self.fleet.log))
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn run_dir(&self) -> &OwnDir {
        self.fleet.launch.run_dir()
    }

    /// Act on the first session as another window does.
    ///
    /// # Panics
    /// The action given takes no line.
    #[cfg(any(test, feature = "test-util"))]
    pub fn another_window(&self) -> impl FnMut(crate::record::AgentCommand) + Send + 'static {
        use crate::agent_directory::{ActionId, UserAction};
        use crate::record::{AgentId, Token};
        let (directory, window) = (self.directory(), Token::mint().unwrap());
        let mut action = 0;
        move |command| {
            action += 1;
            let id = ActionId {
                window: window.clone(),
                action,
            };
            let line = directory.act(id, AgentId::new(0), UserAction::Command(command));
            assert!(line.is_ok_and(|line| line.is_some()));
        }
    }

    /// End the fleet and join the human's children, returning their teardown failures.
    pub fn end(mut self) -> Vec<String> {
        self.finish()
    }

    /// Save switched models in `project`.
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn save_models_in(&self, project: OwnDir) {
        self.fleet
            .launch
            .policy
            .saved_model
            .lock_ignore_poison()
            .project = Ok(project);
    }

    pub(crate) fn fleet(&self) -> &Arc<Fleet> {
        &self.fleet
    }

    /// Inject a failure at the next log sync.
    #[cfg(any(test, feature = "test-util"))]
    pub fn sync_breaker(&self) -> impl Fn() + Send + 'static {
        let run = Arc::clone(&self.fleet.log);
        move || run.before_sync(|| Err(io::Error::other("the disk is full")))
    }

    /// Hold the next log sync, once it has begun, until the function given returns.
    #[cfg(any(test, feature = "test-util"))]
    pub fn sync_holder(&self) -> impl Fn(Box<dyn FnOnce() + Send>) + Send + 'static {
        let run = Arc::clone(&self.fleet.log);
        move |hold| {
            run.before_sync(move || {
                hold();
                Ok(())
            });
        }
    }

    fn finish(&mut self) -> Vec<String> {
        self.fleet.log.exit_run(RootCause::Cancelled);
        drop(self.signals.take());
        self.fleet.join_children()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

/// A run written and assembled, none of whose owners has started.
struct Launch {
    assembled: Assembled,
    signals: AmbientForward,
    resumed: BTreeMap<AgentId, Resumed>,
    system_size: usize,
    /// The submissions the run records.
    staged: Vec<(AgentId, PostId)>,
}

impl Launch {
    fn starting(
        cfg: LaunchConfig,
        system: String,
        engine: LaunchEngine,
        provider: Arc<Provider>,
        recorded: RecordedGrants,
        stage: Option<Stage>,
    ) -> io::Result<Self> {
        let prompt = match stage {
            Some(Stage::Continue) => {
                return Err(io::Error::other(
                    "submission not staged: --continue requires a recorded run",
                ));
            }
            Some(Stage::Prompt(text)) if text.trim().is_empty() => {
                return Err(io::Error::other(
                    "submission not staged: the opening prompt is blank",
                ));
            }
            Some(Stage::Prompt(text)) => Some(text),
            None => None,
        };
        let before = before_commit(prompt.is_some(), false);
        let (dir, stop) = (cfg.run_dir.clone(), cfg.stop.clone());
        let briefed = brief(&cfg).map(LocalControl::Briefed);
        let sandboxed = cfg.sandbox.clone().map(LocalControl::Sandboxed);
        let prepare = || {
            let (fleet, engine) = Fleet::prepare(cfg, system, engine, recorded)?;
            let prepared = fleet.start(engine, provider)?;
            let root = AgentId::new(0);
            let mut draft = Draft::starting(&dir, crate::app::now_unix_ms());
            let _ = draft
                .push(Line::Decision(prepared.start_decision()))
                .map_err(io::Error::other)?;
            for told in briefed.into_iter().chain(sandboxed) {
                let rows = NonEmpty::one(told.into());
                let _ = draft
                    .push(Line::Local { agent: root, rows })
                    .map_err(io::Error::other)?;
            }
            let mut seeds = Vec::new();
            if let Some(text) = prompt {
                let commits = draft
                    .push(Line::Decision(Decision::Stage(NonEmpty::one((
                        root,
                        SeedKind::Prompt,
                        text,
                    )))))
                    .map_err(io::Error::other)?;
                seeds.push((root, PostId::of(&commits[0])));
            }
            check_stop(&stop)?;
            Ok((prepared, draft, seeds))
        };
        let (prepared, draft, seeds) =
            prepare().map_err(|error| launch_error(error, before, Vec::new()))?;
        let recovered = draft.publish().map_err(|error| unwritten(error, before))?;
        Self::assemble(prepared, recovered, seeds)
    }

    fn resumption(
        cfg: LaunchConfig,
        system: String,
        engine: LaunchEngine,
        provider: Option<&Arc<Provider>>,
        tree: recover::ValidatedTree,
        mut admitted: recover::ResumeEvidence,
        options: &recover::ResumeOptions,
    ) -> io::Result<Self> {
        let before = before_commit(options.seed.is_some(), admitted.reserved());
        let (stop, sandbox, brief) = (cfg.stop.clone(), cfg.sandbox.clone(), brief(&cfg));
        let prepare = || {
            let board = Board::new(tree.replay.run_dir().clone());
            admitted.posts = board.since(tree.replay.postings()).map_err(|why| {
                let board = shown(tree.replay.run_dir().path().join(BOARD));
                io::Error::other(format!(
                    "{why}; to go on without the board, move {board} away, and its -journal if \
                     there is one"
                ))
            })?;
            let (prepared, outcomes) =
                owners::preflight(cfg, system, engine, provider, &tree, options)?;
            let (sandbox, brief) = (sandbox.as_ref(), brief.as_ref());
            let recovery = recover::plan(tree, admitted, options, &outcomes, sandbox, brief)?;
            check_stop(&stop)?;
            Ok((prepared, recovery))
        };
        let (prepared, recovery) =
            prepare().map_err(|error| launch_error(error, before, Vec::new()))?;
        let seeds = recovery.seeds().to_vec();
        let recovered = recovery
            .commit()
            .map_err(|error| unwritten(error, before))?;
        crate::crash::hit(crate::crash::Point::ResumeSynced);
        Self::assemble(prepared, recovered, seeds)
    }

    /// Start a run over the written log, and assemble its owners.
    fn assemble(
        prepared: PreparedRun,
        Recovered { log, contexts }: Recovered,
        staged: Vec<(AgentId, PostId)>,
    ) -> io::Result<Self> {
        let fate = (!staged.is_empty()).then_some(SubmissionState::NotActivated);
        let failed = |error| launch_error(error, fate, Vec::new());
        let run = Run::new(log, prepared.root_scope()).map_err(failed)?;
        // Faced before any owner exists. A shutdown already raised is replayed.
        let signals = crate::signals::face(&run).map_err(failed)?;
        let resumed = prepared.resumed();
        // The lowest open id is a root's.
        let system_size = contexts.values().next().map_or(0, |c| c.system().len());
        let assembled = prepared.assemble(run, contexts);
        Ok(Self {
            assembled,
            signals,
            resumed,
            system_size,
            staged,
        })
    }

    /// Start the owners.
    fn activate(self) -> io::Result<(Host, Vec<(AgentId, PostId)>)> {
        let Self {
            mut assembled,
            signals,
            resumed,
            system_size,
            mut staged,
        } = self;
        let fleet = Arc::clone(assembled.fleet());
        let fate = (!staged.is_empty()).then_some(SubmissionState::NotActivated);
        let failed =
            |assembled: &mut Assembled, error| launch_error(error, fate, assembled.abort());
        assembled
            .restore_timers()
            .map_err(|error| failed(&mut assembled, error))?;
        // The faced run hears no interrupt that came before it did: the launch's scope does.
        check_stop(fleet.log.scope())
            .and_then(|()| check_stop(&fleet.launch.policy.stop))
            .map_err(|error| failed(&mut assembled, error))?;
        assembled
            .activate()
            .map_err(|error| failed(&mut assembled, error.into()))?;
        staged.sort_unstable();
        Ok((
            Host {
                signals: Some(signals),
                fleet,
                resumed,
                system_size,
            },
            staged,
        ))
    }
}

/// The initial report of shared folders.
fn brief(cfg: &LaunchConfig) -> Option<Brief> {
    Some(cfg.folder_host.as_ref()?.lock_ignore_poison().brief(None))
}

/// Refuse to carry a launch past a stop.
fn check_stop(stop: &Scope) -> io::Result<()> {
    if stop.is_cancelled() {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "the launch was stopped",
        ))
    } else {
        Ok(())
    }
}

/// The state of the submission after a failed launch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SubmissionState {
    NotStaged,
    Uncertain,
    NotActivated,
}

/// The fate of a launch that fails before writing: a submission an earlier launch
/// `reserved` in the file is never safe to send again.
fn before_commit(submitted: bool, reserved: bool) -> Option<SubmissionState> {
    submitted.then_some(if reserved {
        SubmissionState::Uncertain
    } else {
        SubmissionState::NotStaged
    })
}

/// The launch's failure to write, given the fate it would have had before trying.
fn unwritten(error: Unwritten, before: Option<SubmissionState>) -> io::Error {
    let (error, fate) = match error {
        Unwritten::Untouched(error) => (error, before),
        Unwritten::Uncertain(error) => (error, before.map(|_| SubmissionState::Uncertain)),
    };
    launch_error(error, fate, Vec::new())
}

#[derive(Debug)]
struct LaunchFailure {
    error: io::Error,
    fate: Option<SubmissionState>,
    teardown: Vec<String>,
}

impl std::fmt::Display for LaunchFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)?;
        if let Some(fate) = self.fate {
            let message = match fate {
                SubmissionState::NotStaged => {
                    "submission not staged: send it again once the failure is fixed"
                }
                SubmissionState::Uncertain => {
                    "submission may already be in the run's record: check there before \
                     sending it again (a resume with the same text reuses a recorded one)"
                }
                SubmissionState::NotActivated => {
                    "submission recorded but not run: do not send it as new (a resume with \
                     the same text runs it)"
                }
            };
            write!(f, "; {message}")?;
        }
        for failure in &self.teardown {
            write!(f, "\n{failure}")?;
        }
        Ok(())
    }
}

impl std::error::Error for LaunchFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

fn launch_error(
    error: io::Error,
    fate: Option<SubmissionState>,
    teardown: Vec<String>,
) -> io::Error {
    if fate.is_none() && teardown.is_empty() {
        return error;
    }
    io::Error::new(
        error.kind(),
        LaunchFailure {
            error,
            fate,
            teardown,
        },
    )
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
