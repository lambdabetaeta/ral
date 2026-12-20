//! The fleet's owner: launch the human's children, carry their signals, and join them.

use crate::agent::fleet::Fleet;
pub use crate::agent::fleet::HELPER_IDLE;
use crate::agent::spawn::LaunchError;
pub use crate::agent::{
    Admission, Dialled, EngineLost, Factory, LaunchConfig, LaunchEngine, LocationError,
    ReapRefusal, Reaper, RebindMode, RebindOutcome, SPAWN_FUEL, WireLaunch,
};
use crate::agent::{FIRST_NAME, Parent};
use ral_core::sync::LockExt;

use crate::agent::Agent;
use crate::bus::{AgentAddress, BusReceiver, Ended, FleetBus};
pub use crate::bus::{Gate, Hold};
use crate::port::Port;
use crate::provider::Provider;
use crate::record::{AgentId, Born, Resumed};
use ral_core::own::OwnDir;
use ral_core::process::{AmbientForward, RootCause};
use ral_core::protocol::RecordedGrants;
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
    ) -> io::Result<Self> {
        let (fleet, engine) =
            Fleet::start(cfg, system, engine, &crate::ENGINE_DEFINITIONS, recorded)?;
        let name = fleet
            .registry
            .name(FIRST_NAME)
            .map_err(|why| io::Error::other(why.to_string()))?;
        let template = fleet.launch.recipe().template;
        Self::adopt(vec![(
            Agent::born(
                &fleet,
                Parent::Human,
                name,
                engine,
                &template,
                provider,
                None,
            )
            .map_err(io::Error::other)?,
            None,
        )])
    }

    /// Reopen and launch the human's open children in a recorded run.
    ///
    /// # Errors
    /// An agent could not be reopened or its thread could not be started.
    pub fn resume(
        cfg: LaunchConfig,
        system: String,
        engine: LaunchEngine,
        provider: &Arc<Provider>,
    ) -> io::Result<Self> {
        Self::adopt(
            Agent::resume(cfg, system, engine, provider)?
                .into_iter()
                .map(|(root, resumed)| (root, Some(resumed)))
                .collect(),
        )
    }

    pub(crate) fn adopt(roots: Vec<(Agent, Option<Resumed>)>) -> io::Result<Self> {
        Self::adopt_with(roots, |_| {})
    }

    #[cfg(test)]
    pub(crate) fn adopt_staged(
        roots: Vec<(Agent, Option<Resumed>)>,
        stage: impl FnMut(&mut Agent),
    ) -> io::Result<Self> {
        Self::adopt_with(roots, stage)
    }

    fn adopt_with(
        roots: Vec<(Agent, Option<Resumed>)>,
        mut stage: impl FnMut(&mut Agent),
    ) -> io::Result<Self> {
        let fleet = Arc::clone(
            &roots
                .first()
                .ok_or_else(|| io::Error::other("there is no session to open"))?
                .0
                .fleet,
        );
        if roots
            .iter()
            .any(|(root, _)| !Arc::ptr_eq(&root.fleet, &fleet))
        {
            return Err(io::Error::other("all roots must belong to the same fleet"));
        }
        let bus = fleet
            .take_feed()
            .ok_or_else(|| io::Error::other("this fleet's feed has already been claimed"))?;
        let mut host = Self {
            bus,
            signals: Some(crate::signals::face(&fleet.registry)),
            fleet,
        };
        let mut roots = roots.into_iter();
        while let Some((root, resumed)) = roots.next() {
            let id = root.id();
            let born = Born {
                log_dir: root.log_dir().clone(),
                name: root.address().name().to_owned(),
                parent: None,
                resumed,
                reader: root.seam().reader(),
            };
            let address = root.address().clone();
            match root.launch_with(born, None, &mut stage) {
                Ok(thread) => host.fleet.adopt(address, thread),
                Err(LaunchError { cause, failures }) => {
                    let failures: Vec<_> =
                        std::iter::once(format!("could not start root agent {id}: {cause}"))
                            .chain(failures)
                            .chain(host.finish())
                            .chain(roots.flat_map(|(root, _)| root.discard()))
                            .collect();
                    return Err(io::Error::new(cause.kind(), failures.join("\n")));
                }
            }
        }
        Ok(host)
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
        let address = self.fleet.registry.get(root).ok_or(Ended(root))?;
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
        self.fleet.registry.end(RootCause::Cancelled);
        drop(self.signals.take());
        self.fleet.join_children()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
