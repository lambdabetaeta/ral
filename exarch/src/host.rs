//! The fleet's owner: launch the human's children, carry their signals, and join them.

use crate::agent::fleet::Fleet;
pub use crate::agent::fleet::HELPER_IDLE;
use crate::agent::recover::{self as owners, AssembledRun};
pub use crate::agent::{
    Admission, Dialled, EngineLost, Factory, LaunchConfig, LaunchEngine, LocationError,
    ReapRefusal, Reaper, RebindMode, RebindOutcome, SPAWN_FUEL, WireLaunch,
};
use crate::bus::{AgentAddress, BusReceiver, Ended, FleetBus};
pub use crate::bus::{Gate, Hold};
use crate::port::Port;
use crate::provider::Provider;
use crate::record::{AgentId, AgentLog, PostId, RunLog, SeedKind, recover};
use ral_core::own::OwnDir;
use ral_core::process::{AmbientForward, RootCause};
use ral_core::protocol::RecordedGrants;
use ral_core::sync::LockExt;
use std::{io, sync::Arc};

/// Input to stage durably before any owner attends.
#[derive(Debug)]
pub enum Stage {
    Continue,
    Prompt(String),
}

impl Stage {
    pub(crate) fn seed(&self) -> (SeedKind, &str) {
        match self {
            Self::Continue => (SeedKind::Continue, "Carry on where you left off."),
            Self::Prompt(text) => (SeedKind::Prompt, text),
        }
    }
}

/// Owns a fleet and joins the human's children.
pub struct Host {
    bus: FleetBus,
    signals: Option<AmbientForward>,
    fleet: Arc<Fleet>,
}

impl Host {
    /// Start a fleet and launch the human's first child under `recorded`.
    ///
    /// # Errors
    /// The agent's engine, log, or thread could not be started.
    ///
    /// # Panics
    /// If the founding assembly asks for more than one root's state.
    pub fn start(
        cfg: LaunchConfig,
        system: String,
        engine: LaunchEngine,
        provider: Arc<Provider>,
        recorded: RecordedGrants,
        stage: Option<Stage>,
    ) -> io::Result<(Self, Vec<(AgentId, PostId)>)> {
        let founder = AgentId::new(0);
        let seeds = match stage {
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
            Some(Stage::Prompt(text)) => vec![(founder, SeedKind::Prompt, text)],
            None => Vec::new(),
        };
        let dir = cfg.run_dir.clone();
        let assemble = || {
            let (fleet, engine) =
                Fleet::prepare(cfg, system, engine, &crate::ENGINE_DEFINITIONS, recorded)?;
            let prepared = fleet.found(engine, provider)?;
            check_startup_stop()?;
            let (started, system) = prepared.founding();
            let (log, state, commit) = RunLog::found(
                &dir,
                prepared.root_scope(),
                prepared.publisher().sink(),
                started.clone(),
                system.to_owned(),
            )
            .map_err(io::Error::from)?;
            let context = AgentLog::born(log.emitter(founder), &dir, started, &commit, None)
                .context()
                .clone();
            let mut folded = Some((state, Some(context)));
            Ok(prepared.assemble(log, |_| folded.take().expect("founding assembles one root")))
        };
        let assembled = assemble().map_err(|error| {
            launch_error(
                error,
                (!seeds.is_empty()).then_some(Fate::NotStaged),
                Vec::new(),
            )
        })?;
        Self::activate(assembled, seeds, Vec::new())
    }

    /// Reopen and launch the human's open children in a recorded run.
    ///
    /// # Errors
    /// An agent could not be reopened or its thread could not be started.
    pub(crate) fn resume(
        cfg: LaunchConfig,
        system: String,
        engine: LaunchEngine,
        provider: &Arc<Provider>,
        mut tree: recover::ValidatedTree,
        plan: recover::ResumePlan,
    ) -> io::Result<(Self, Vec<(AgentId, PostId)>)> {
        let dir = cfg.run_dir.clone();
        let mut fate = if plan.reserved.is_empty() {
            (!plan.stage.is_empty()).then_some(Fate::NotStaged)
        } else {
            Some(Fate::Uncertain)
        };
        let prepare = || {
            let prepared = owners::preflight(cfg, system, engine, provider, &tree)?;
            check_startup_stop()?;
            tree.quarantine(&dir)?;
            prepared.publisher().meter().add(tree.usage);
            let log = RunLog::reopen(
                &dir,
                tree.file,
                tree.written,
                tree.forest,
                prepared.root_scope(),
                prepared.publisher().sink(),
            )?;
            log.sync_through(tree.written.commit)?;
            if !plan.reserved.is_empty() {
                fate = Some(Fate::NotActivated);
            }
            recover::reconcile(&log, &mut tree.agents, &plan, &prepared.configure(), || {
                prepared.root_scope().is_cancelled() || ral_core::process::escalation_pending()
            })?;
            log.sync_through(log.written()?.commit)?;
            Ok(prepared.assemble(log, |id| {
                let agent = tree
                    .agents
                    .remove(&id)
                    .expect("every assembled life was validated");
                (agent.control, agent.context)
            }))
        };
        let assembled = prepare().map_err(|error| launch_error(error, fate, Vec::new()))?;
        Self::activate(assembled, plan.stage, plan.reserved.into_iter().collect())
    }

    fn activate(
        mut assembled: AssembledRun,
        seeds: Vec<(AgentId, SeedKind, String)>,
        mut staged: Vec<(AgentId, PostId)>,
    ) -> io::Result<(Self, Vec<(AgentId, PostId)>)> {
        let fleet = Arc::clone(assembled.fleet());
        let before = if staged.is_empty() {
            (!seeds.is_empty()).then_some(Fate::NotStaged)
        } else {
            Some(Fate::NotActivated)
        };
        check_startup_stop().map_err(|error| launch_error(error, before, assembled.abort()))?;
        #[cfg(any(test, feature = "test-util"))]
        let resume_stage = assembled.was_resumed() && !seeds.is_empty();
        let submissions = seeds
            .into_iter()
            .map(|(id, kind, text)| {
                (
                    fleet
                        .registry
                        .get(id)
                        .expect("a staging target is assembled"),
                    kind,
                    text,
                )
            })
            .collect();
        match crate::bus::stage(submissions) {
            Ok(posts) => staged.extend(posts),
            Err(error) => {
                let fate = match &error {
                    crate::bus::Refused::Unsynced(_) => Some(Fate::Uncertain),
                    crate::bus::Refused::Failed(fault)
                        if matches!(
                            fault.failure(),
                            crate::failure::RecordingFailure::Recording {
                                stage: crate::failure::RecordingStage::Append,
                                ..
                            }
                        ) =>
                    {
                        Some(Fate::Uncertain)
                    }
                    _ => before,
                };
                return Err(launch_error(
                    io::Error::other(error),
                    fate,
                    assembled.abort(),
                ));
            }
        }
        #[cfg(any(test, feature = "test-util"))]
        if resume_stage {
            crate::crash::hit(crate::crash::Point::ResumeStaged);
        }
        let fate = (!staged.is_empty()).then_some(Fate::NotActivated);
        assembled
            .restore_timers()
            .map_err(|error| launch_error(error, fate, assembled.abort()))?;
        check_startup_stop().map_err(|error| launch_error(error, fate, assembled.abort()))?;
        let (bus, signals) =
            claim_feed(&fleet).map_err(|error| launch_error(error, fate, assembled.abort()))?;
        // Born carries the watermark covering startup, before any owner can write.
        drop(bus.rx().drain_pending());
        if let Err(error) = assembled.activate() {
            let failures = assembled.abort();
            return Err(launch_error(error.into(), fate, failures));
        }
        staged.sort_unstable();
        Ok((
            Self {
                bus,
                signals: Some(signals),
                fleet,
            },
            staged,
        ))
    }

    #[cfg(test)]
    pub(crate) fn claim(fleet: Arc<Fleet>) -> io::Result<Self> {
        let (bus, signals) = claim_feed(&fleet)?;
        Ok(Self {
            bus,
            signals: Some(signals),
            fleet,
        })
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

    pub fn feed(&self) -> &BusReceiver {
        self.bus.rx()
    }

    pub fn port(&self) -> Port {
        Port::new(self.fleet.registry.clone(), self.fleet.bus.meter())
    }

    /// Admit one job on a gated child of the human; `false` once it has ended.
    pub fn release(&self, root: AgentId) -> bool {
        self.fleet
            .registry
            .get(root)
            .is_some_and(|handle| handle.release())
    }

    /// Withdraw a gated root's unused release, unless an input that may open a
    /// job is in hand or a job is open: then `Busy`, and nothing changes.
    ///
    /// # Errors
    /// Returns `Ended` once the root has ended.
    pub fn revoke(&self, root: AgentId) -> Result<Gate, Ended> {
        self.fleet
            .registry
            .get(root)
            .and_then(|handle| handle.revoke())
            .ok_or(Ended(root))
    }

    /// Reboot a root's in-process engine under `grants`, at `cwd` if given, its
    /// prompt rendered from the `system` template if given. A helper or a
    /// multi-root fleet is refused.
    ///
    /// # Panics
    /// If `hold` was not acquired from this `Host`'s fleet barrier.
    ///
    /// # Errors
    /// Returns `Ended` once the agent has ended.
    pub fn rebind_engine(
        &self,
        root: AgentId,
        hold: &mut Hold,
        grants: ral_core::authority::policy::GrantStack,
        cwd: Option<ral_core::path::CwdPath>,
        system: Option<String>,
        mode: RebindMode,
    ) -> Result<RebindOutcome, Ended> {
        assert!(
            hold.belongs_to(&self.fleet.barrier),
            "rebind_engine requires a Hold taken from this Host's fleet barrier"
        );
        let address = self
            .fleet
            .registry
            .get(root)
            .filter(AgentAddress::is_live)
            .ok_or(Ended(root))?;
        if address.parent().is_some() {
            return Ok(RebindOutcome::Failed(format!(
                "agent '{}' is a helper, not a root: only a root's engine can be rebound",
                address.name()
            )));
        }
        let roots = self.fleet.registry.human_children();
        if roots.len() > 1 {
            return Ok(RebindOutcome::Failed(format!(
                "cannot rebind agent '{}': {} roots share this fleet, and launch grants belong to the whole fleet",
                address.name(),
                roots.len()
            )));
        }
        address.rebind(grants, cwd, system, mode)
    }

    /// Hold every agent of the fleet between items, unless one has an item in hand.
    /// While held no agent takes up an item, so no exchange or command runs and no
    /// engine is dialled; an open job may still settle. Dropping the hold ends it.
    pub fn try_hold(&self) -> Option<Hold> {
        self.fleet.barrier.try_hold()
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

    fn finish(&mut self) -> Vec<String> {
        self.fleet.registry.exit_run(RootCause::Cancelled);
        drop(self.signals.take());
        self.fleet.join_children()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

fn claim_feed(fleet: &Fleet) -> io::Result<(FleetBus, AmbientForward)> {
    let bus = fleet
        .take_feed()
        .ok_or_else(|| io::Error::other("this fleet's feed has already been claimed"))?;
    Ok((bus, crate::signals::face(&fleet.registry)))
}

fn check_startup_stop() -> io::Result<()> {
    if ral_core::process::escalation_pending() {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "a shutdown signal stopped the launch",
        ))
    } else {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Fate {
    NotStaged,
    Uncertain,
    NotActivated,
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
                Fate::NotStaged => "submission not staged",
                Fate::Uncertain => "submission written but uncertain; do not resend",
                Fate::NotActivated => {
                    "submission certified but not activated; accepted, do not resend"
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
