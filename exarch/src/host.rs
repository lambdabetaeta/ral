//! The fleet's owner: launch the human's children, carry their signals, and join them.

use crate::agent::fleet::Fleet;
pub use crate::agent::fleet::HELPER_IDLE;
use crate::agent::recover::{self as owners, Assembled, PreparedRun};
pub use crate::agent::{
    Admission, EngineLost, LaunchConfig, LaunchEngine, LocationError, ReapRefusal, RebindMode,
    RebindOutcome, SPAWN_FUEL,
};
#[cfg(feature = "vm")]
pub(crate) use crate::agent::{Dialled, Engine, Factory, Files, Reaper, undialled};
use crate::bus::{AgentAddress, BusReceiver, FleetBus, Run};
pub use crate::bus::{Ended, Gate, Hold};
use crate::port::Port;
use crate::provider::{Bureau, Provider};
use crate::record::{
    AgentId, Decision, Draft, Line, NonEmpty, PostId, Resumed, SeedKind,
    recover::{self, Recovered, Unwritten},
};
pub use crate::record::{Brief, SharedFolder, Stage};
use ral_core::own::OwnDir;
use ral_core::process::{AmbientForward, RootCause, Scope};
use ral_core::protocol::RecordedGrants;
use ral_core::sync::LockExt;
use std::{collections::BTreeMap, io, sync::Arc};

/// Owns a fleet and joins the human's children.
pub struct Host {
    bus: FleetBus,
    signals: Option<AmbientForward>,
    fleet: Arc<Fleet>,
    resumed: BTreeMap<AgentId, Resumed>,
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
        Launch::founding(cfg, system, engine, provider, recorded, stage)?.activate()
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
        admitted: recover::Admitted,
        options: &recover::ResumeOptions,
    ) -> io::Result<(Self, Vec<(AgentId, PostId)>)> {
        Launch::resumption(cfg, system, engine, provider, tree, admitted, options)?.activate()
    }

    #[cfg(test)]
    pub(crate) fn claim(fleet: Arc<Fleet>) -> Self {
        let bus = fleet.take_feed().expect("an unclaimed feed");
        let signals = crate::signals::face(&fleet.log);
        Self {
            bus,
            signals: Some(signals),
            fleet,
            resumed: BTreeMap::new(),
        }
    }

    /// What each agent that a resume reopened picked up; empty for a new run.
    pub(crate) fn resumed(&self) -> &BTreeMap<AgentId, Resumed> {
        &self.resumed
    }

    /// Every child the human adopted, in birth order, joined or not.
    pub fn children(&self) -> Vec<AgentId> {
        self.fleet
            .human
            .lock_ignore_poison()
            .children()
            .map(AgentAddress::id)
            .collect()
    }

    pub(crate) fn bureau(&self) -> &Arc<Bureau> {
        &self.fleet.launch.policy.bureau
    }

    pub(crate) fn feed(&self) -> &BusReceiver {
        self.bus.rx()
    }

    pub(crate) fn port(&self) -> Port {
        Port::new(Arc::clone(&self.fleet.log))
    }

    /// Admit one job on a gated child of the human; `false` once it has ended.
    pub fn release(&self, root: AgentId) -> bool {
        self.fleet
            .log
            .address(root)
            .is_ok_and(|handle| handle.release())
    }

    /// Have `agent` read `brief` before its next request to the provider, and again whenever
    /// its context no longer shows it; it replaces any brief before it.
    ///
    /// # Errors
    /// The agent has ended, or the run could not record it.
    pub fn brief(&self, agent: AgentId, brief: Brief) -> Result<(), crate::record::Unavailable> {
        self.fleet.log.address(agent)?.brief(brief)
    }

    /// Withdraw a gated root's unused release, unless an input that may open a
    /// job is in hand or a job is open: then `Busy`, and nothing changes.
    ///
    /// # Errors
    /// Returns `Ended` once the root has ended.
    pub fn revoke(&self, root: AgentId) -> Result<Gate, Ended> {
        self.fleet
            .log
            .address(root)
            .ok()
            .and_then(|handle| handle.revoke())
            .ok_or(Ended(root))
    }

    /// Hold every agent of the fleet between items, unless one has an item in hand.
    /// While held no agent takes up an item, so no exchange or command runs and no
    /// engine is dialled; an open job may still settle. Dropping the hold ends it.
    pub fn try_hold(&self) -> Option<Hold> {
        self.fleet.log.try_hold()
    }

    pub fn run_dir(&self) -> &OwnDir {
        self.fleet.launch.run_dir()
    }

    /// End the fleet and join the human's children, returning their teardown failures.
    pub fn end(mut self) -> Vec<String> {
        self.finish()
    }

    #[cfg(test)]
    pub(crate) fn fleet(&self) -> &Arc<Fleet> {
        &self.fleet
    }

    /// What makes the next sync of the run's log fail.
    #[cfg(any(test, feature = "test-util"))]
    pub fn sync_breaker(&self) -> impl Fn() + Send + 'static {
        let run = Arc::clone(&self.fleet.log);
        move || run.before_sync(|| Err(io::Error::other("the disk is full")))
    }

    /// The feed itself, for a test whose hub follows it on a thread of its own.
    #[cfg(test)]
    pub(crate) fn take_feed(&mut self) -> FleetBus {
        std::mem::replace(&mut self.bus, FleetBus::session().1)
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
    bus: FleetBus,
    resumed: BTreeMap<AgentId, Resumed>,
    /// The submissions the run records.
    staged: Vec<(AgentId, PostId)>,
}

impl Launch {
    fn founding(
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
        let prepare = || {
            let (fleet, engine) = Fleet::prepare(cfg, system, engine, recorded)?;
            let prepared = fleet.found(engine, provider)?;
            let founder = AgentId::new(0);
            let mut draft = Draft::founding(&dir, crate::app::now_unix_ms());
            let _ = draft
                .push(Line::Decision(prepared.founding()))
                .map_err(io::Error::other)?;
            let mut seeds = Vec::new();
            if let Some(text) = prompt {
                let commits = draft
                    .push(Line::Decision(Decision::Stage(NonEmpty::one((
                        founder,
                        SeedKind::Prompt,
                        text,
                    )))))
                    .map_err(io::Error::other)?;
                seeds.push((founder, PostId::of(&commits[0])));
            }
            check_stop(stop.as_ref())?;
            Ok((prepared, draft, seeds))
        };
        let (prepared, draft, seeds) =
            prepare().map_err(|error| launch_error(error, before, Vec::new()))?;
        let recovered = draft.publish().map_err(|error| unwritten(error, before))?;
        Ok(Self::assemble(prepared, recovered, seeds))
    }

    fn resumption(
        cfg: LaunchConfig,
        system: String,
        engine: LaunchEngine,
        provider: Option<&Arc<Provider>>,
        tree: recover::ValidatedTree,
        admitted: recover::Admitted,
        options: &recover::ResumeOptions,
    ) -> io::Result<Self> {
        let before = before_commit(options.seed.is_some(), admitted.reserved());
        let stop = cfg.stop.clone();
        let prepare = || {
            let (prepared, outcomes) =
                owners::preflight(cfg, system, engine, provider, &tree, options)?;
            prepared.publisher().meter().add(tree.usage);
            let recovery = recover::plan(tree, admitted, options, &outcomes)?;
            check_stop(stop.as_ref())?;
            Ok((prepared, recovery))
        };
        let (prepared, recovery) =
            prepare().map_err(|error| launch_error(error, before, Vec::new()))?;
        let seeds = recovery.seeds().to_vec();
        let recovered = recovery
            .commit()
            .map_err(|error| unwritten(error, before))?;
        crate::crash::hit(crate::crash::Point::ResumeSynced);
        Ok(Self::assemble(prepared, recovered, seeds))
    }

    /// Start a run over the written log, and assemble its owners.
    fn assemble(
        prepared: PreparedRun,
        Recovered { log, contexts }: Recovered,
        staged: Vec<(AgentId, PostId)>,
    ) -> Self {
        let run = Run::new(log, prepared.root_scope(), prepared.publisher().clone());
        // Faced before any owner exists. A shutdown already raised is replayed.
        let signals = crate::signals::face(&run);
        let resumed = prepared.resumed();
        let (assembled, bus) = prepared.assemble(run, contexts);
        Self {
            assembled,
            signals,
            bus,
            resumed,
            staged,
        }
    }

    #[cfg(all(test, unix))]
    fn try_hold(&self) -> Option<Hold> {
        self.assembled.fleet().log.try_hold()
    }

    /// Start the owners.
    fn activate(self) -> io::Result<(Host, Vec<(AgentId, PostId)>)> {
        let Self {
            mut assembled,
            signals,
            bus,
            resumed,
            mut staged,
        } = self;
        let fleet = Arc::clone(assembled.fleet());
        let fate = (!staged.is_empty()).then_some(Fate::NotActivated);
        let failed =
            |assembled: &mut Assembled, error| launch_error(error, fate, assembled.abort());
        assembled
            .restore_timers()
            .map_err(|error| failed(&mut assembled, error))?;
        check_stop(Some(fleet.log.scope())).map_err(|error| failed(&mut assembled, error))?;
        // A frontend reads the log from its file, so nothing before the births need stay queued.
        drop(bus.rx().drain_pending());
        assembled
            .activate()
            .map_err(|error| failed(&mut assembled, error.into()))?;
        staged.sort_unstable();
        Ok((
            Host {
                bus,
                signals: Some(signals),
                fleet,
                resumed,
            },
            staged,
        ))
    }
}

/// Refuse to carry a launch past a stop; its forwarded cause may not have landed yet.
fn check_stop(stop: Option<&Scope>) -> io::Result<()> {
    if stop.is_some_and(Scope::is_cancelled) || ral_core::process::escalation_pending() {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "a signal stopped the launch",
        ))
    } else {
        Ok(())
    }
}

/// What a failed launch leaves of its submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    NotStaged,
    Uncertain,
    NotActivated,
}

/// The fate of a launch that fails before writing: a submission an earlier launch
/// `reserved` in the file is never safe to send again.
fn before_commit(submitted: bool, reserved: bool) -> Option<Fate> {
    submitted.then_some(if reserved {
        Fate::Uncertain
    } else {
        Fate::NotStaged
    })
}

/// The launch's failure to write, given the fate it would have had before trying.
fn unwritten(error: Unwritten, before: Option<Fate>) -> io::Error {
    let (error, fate) = match error {
        Unwritten::Untouched(error) => (error, before),
        Unwritten::Uncertain(error) => (error, before.map(|_| Fate::Uncertain)),
    };
    launch_error(error, fate, Vec::new())
}

#[derive(Debug)]
struct LaunchFailure {
    error: io::Error,
    fate: Option<Fate>,
    teardown: Vec<String>,
}

impl std::fmt::Display for LaunchFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)?;
        if let Some(fate) = self.fate {
            let message = match fate {
                Fate::NotStaged => "submission not staged: send it again once the failure is fixed",
                Fate::Uncertain => {
                    "submission may already be in the run's record: check there before \
                     sending it again (a resume with the same text reuses a recorded one)"
                }
                Fate::NotActivated => {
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

fn launch_error(error: io::Error, fate: Option<Fate>, teardown: Vec<String>) -> io::Error {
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
