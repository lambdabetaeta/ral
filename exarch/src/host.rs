//! The fleet's owner: launch the human's children, carry their signals, and join them.

pub use crate::agent::fleet::HELPER_IDLE;
use crate::agent::fleet::{Fleet, Registry};
use crate::agent::recover::{self as owners, Assembled};
pub use crate::agent::{
    Admission, Dialled, EngineLost, Factory, LaunchConfig, LaunchEngine, LocationError,
    ReapRefusal, Reaper, RebindMode, RebindOutcome, SPAWN_FUEL, WireLaunch,
};
use crate::bus::{AgentAddress, BusReceiver, Ended, FleetBus, Run};
pub use crate::bus::{Gate, Hold};
use crate::port::Port;
use crate::provider::Provider;
pub use crate::record::Stage;
use crate::record::{
    AgentId, Decision, Draft, Line, NonEmpty, PostId, SeedKind,
    recover::{self, Recovered, Unwritten},
};
use ral_core::own::OwnDir;
use ral_core::process::{AmbientForward, RootCause};
use ral_core::protocol::RecordedGrants;
use ral_core::sync::LockExt;
use std::{io, sync::Arc};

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

    /// Reopen and launch the human's open children in a recorded run.
    ///
    /// # Errors
    /// An agent could not be reopened or its thread could not be started.
    pub(crate) fn resume(
        cfg: LaunchConfig,
        system: String,
        engine: LaunchEngine,
        provider: &Arc<Provider>,
        tree: recover::ValidatedTree,
        admitted: recover::Admitted,
        options: &recover::ResumeOptions,
    ) -> io::Result<(Self, Vec<(AgentId, PostId)>)> {
        Launch::resumption(cfg, system, engine, provider, tree, admitted, options)?.activate()
    }

    #[cfg(test)]
    pub(crate) fn claim(fleet: Arc<Fleet>) -> io::Result<Self> {
        let bus = claim_feed(&fleet)?;
        let signals = crate::signals::face(&fleet.registry);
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
    /// If `hold` was not acquired from this `Host`.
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
            hold.belongs_to(&self.fleet.log),
            "rebind_engine requires a Hold taken from this Host"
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

/// A run written and assembled, none of whose owners has started.
struct Launch {
    assembled: Assembled,
    signals: AmbientForward,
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
        let dir = cfg.run_dir.clone();
        let prepare = || {
            let (fleet, engine) =
                Fleet::prepare(cfg, system, engine, &crate::ENGINE_DEFINITIONS, recorded)?;
            let prepared = fleet.found(engine, provider)?;
            let signals = crate::signals::face(prepared.registry());
            let founder = AgentId::new(0);
            let (started, system) = prepared.founding();
            let mut draft = Draft::founding(&dir, crate::app::now_unix_ms());
            let _ = draft
                .push(Line::Decision(Decision::Found {
                    started: started.clone(),
                    system: system.to_owned(),
                }))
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
            check_stop(prepared.registry())?;
            Ok((prepared, signals, draft, seeds))
        };
        let (prepared, signals, draft, seeds) =
            prepare().map_err(|error| launch_error(error, before, Vec::new()))?;
        let Recovered { log, contexts } = draft
            .publish(&dir)
            .map_err(|error| unwritten(error, before))?;
        let run = Run::new(log, prepared.root_scope(), prepared.publisher().clone());
        let assembled = prepared.assemble(run, contexts, &seeds);
        Ok(Self {
            assembled,
            signals,
            staged: seeds,
        })
    }

    fn resumption(
        cfg: LaunchConfig,
        system: String,
        engine: LaunchEngine,
        provider: &Arc<Provider>,
        tree: recover::ValidatedTree,
        admitted: recover::Admitted,
        options: &recover::ResumeOptions,
    ) -> io::Result<Self> {
        let before = before_commit(options.seed.is_some(), admitted.reserved());
        let dir = cfg.run_dir.clone();
        let prepare = || {
            let (prepared, outcomes) =
                owners::preflight(cfg, system, engine, provider, &tree, options)?;
            let signals = crate::signals::face(prepared.registry());
            prepared.publisher().meter().add(tree.usage);
            let recovery = recover::plan(tree, admitted, options, &outcomes)?;
            check_stop(prepared.registry())?;
            Ok((prepared, signals, recovery))
        };
        let (prepared, signals, recovery) =
            prepare().map_err(|error| launch_error(error, before, Vec::new()))?;
        let seeds = recovery.seeds().to_vec();
        let Recovered { log, contexts } = recovery
            .commit(&dir)
            .map_err(|error| unwritten(error, before))?;
        #[cfg(any(test, feature = "test-util"))]
        crate::crash::hit(crate::crash::Point::ResumeSynced);
        let run = Run::new(log, prepared.root_scope(), prepared.publisher().clone());
        let assembled = prepared.assemble(run, contexts, &seeds);
        Ok(Self {
            assembled,
            signals,
            staged: seeds,
        })
    }

    #[cfg(test)]
    fn try_hold(&self) -> Option<Hold> {
        self.assembled.fleet().log.try_hold()
    }

    /// Start the owners.
    fn activate(self) -> io::Result<(Host, Vec<(AgentId, PostId)>)> {
        let Self {
            mut assembled,
            signals,
            mut staged,
        } = self;
        let fleet = Arc::clone(assembled.fleet());
        let fate = (!staged.is_empty()).then_some(Fate::NotActivated);
        let failed =
            |assembled: &mut Assembled, error| launch_error(error, fate, assembled.abort());
        assembled
            .restore_timers()
            .map_err(|error| failed(&mut assembled, error))?;
        check_stop(&fleet.registry).map_err(|error| failed(&mut assembled, error))?;
        let bus = claim_feed(&fleet).map_err(|error| failed(&mut assembled, error))?;
        // Born carries the cursor covering startup, so nothing before it need stay queued.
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
            },
            staged,
        ))
    }
}

fn claim_feed(fleet: &Fleet) -> io::Result<FleetBus> {
    fleet
        .take_feed()
        .ok_or_else(|| io::Error::other("this fleet's feed has already been claimed"))
}

/// Refuse to carry a launch past a stop; its forwarded cause may not have landed yet.
fn check_stop(registry: &Registry) -> io::Result<()> {
    if registry.root.is_cancelled() || ral_core::process::escalation_pending() {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "a shutdown signal stopped the launch",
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
