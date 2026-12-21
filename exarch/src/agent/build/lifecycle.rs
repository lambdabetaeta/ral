//! In-place engine replacement, grant rebind, `/clear`, and terminal loss.

use crate::agent::engine::Engine;
use crate::agent::fleet::Recipe;
use crate::agent::location::Location;
use crate::agent::{
    Agent, EngineLost, EngineState, Loss, MAX_CONSECUTIVE_LOSSES, RebindMode, RebindOutcome, gauge,
};
use crate::record::{Cause, Forensic, NonEmpty, Record, Unavailable};
use ral_core::authority::policy::GrantStack;
use ral_core::carrier::Disconnect;
use ral_core::error::Error;
use ral_core::path::{CwdPath, EnginePath};
use ral_core::protocol::Origin;
use ral_core::sync::LockExt;
use std::mem;
use std::sync::Arc;

impl Agent {
    /// Lose the engine without foreclosing repair of an in-flight batch.
    pub(in crate::agent) fn lose(&mut self, loss: Loss) {
        let displaced = mem::replace(&mut self.state, EngineState::Replacing);
        self.retire(displaced);
        if let Loss::Disconnected(cause) = &loss {
            self.record_disconnect(cause);
        }
        self.state = EngineState::Lost(loss);
    }

    /// Record the engine's death, and tell its location.
    pub(in crate::agent) fn record_disconnect(&self, cause: &Disconnect) {
        self.fleet
            .launch
            .location
            .lost(&EngineLost::running(cause, self.run_dir()));
        self.seam().emit_or_end(Forensic::EngineDisconnected {
            cause: cause.clone(),
        });
    }

    /// End the engine `displaced` holds, if any: its end's line, recorded, if
    /// that could not be certified.
    pub(in crate::agent) fn retire(&mut self, displaced: EngineState) -> Option<String> {
        let EngineState::Live { engine } = displaced else {
            return None;
        };
        let why = engine.end().err()?;
        let failure = format!(
            "agent '{}' ended without certified engine teardown: {why}",
            self.address().name()
        );
        if self.address().is_live() {
            self.seam().emit_or_end(Forensic::TeardownFailed {
                failure: failure.clone(),
            });
        }
        self.body.failures.push(failure.clone());
        Some(failure)
    }

    /// Fence and sync (S7) before dismissing helpers or retiring the engine.
    fn fence_engine(&mut self, record: Record) -> Result<Option<u64>, Unavailable> {
        let Some((commit, generation)) = self.mailbox.fence(NonEmpty::one(record))? else {
            return Ok(None);
        };
        self.body.log.advance(&commit);
        self.fleet.log.sync_through(commit.number())?;
        Ok(Some(generation))
    }

    /// Install `fresh` at the fenced generation once the live engine's end is
    /// certified; else end the agent with `loss`, `fresh` dropped unused.
    fn swap_engine(&mut self, fresh: Engine, generation: u64, loss: Loss) -> Result<(), String> {
        assert!(matches!(self.state, EngineState::Live { .. }));
        let outgoing = mem::replace(&mut self.state, EngineState::Replacing);
        if let Some(failure) = self.retire(outgoing) {
            self.lose(loss);
            return Err(failure);
        }
        if let Err(why) = self.seam().admit(self.address().scope_node()) {
            self.state = EngineState::Lost(loss);
            return Err(why.to_string());
        }
        fresh.install(self.address(), generation);
        self.body.gauges.reset_engine_local();
        self.state = EngineState::Live { engine: fresh };
        Ok(())
    }

    pub(in crate::agent) fn join_helpers(&mut self) {
        let failures = mem::take(&mut self.body.nursery).join_all();
        self.body.failures.extend(failures);
    }

    /// Replace a disconnected engine in place; transcript, helpers, pins and
    /// schedules stand.
    ///
    /// # Errors
    /// The disconnect cause, where the agent has ended instead.
    pub(crate) fn replace_engine(&mut self, cause: Disconnect) -> Result<(), Disconnect> {
        let EngineState::Live { .. } = self.state else {
            return Err(cause);
        };
        let Some((fresh, generation)) = self.successor(&cause) else {
            self.lose(Loss::Disconnected(cause.clone()));
            return Err(cause);
        };
        if self
            .swap_engine(fresh, generation, Loss::Disconnected(cause.clone()))
            .is_err()
        {
            return Err(cause);
        }
        self.losses += 1;
        Ok(())
    }

    /// A booted successor to an engine disconnected by `cause`, its replacement
    /// recorded first; `None` where the agent must end instead.
    fn successor(&mut self, cause: &Disconnect) -> Option<(Engine, u64)> {
        if self.losses >= MAX_CONSECUTIVE_LOSSES {
            return None;
        }
        self.fleet
            .launch
            .location
            .lost(&EngineLost::replacing(cause, self.run_dir()));
        let origin = self.replacement();
        let generation = self
            .fence_engine(
                Forensic::EngineReplacing {
                    cause: cause.clone(),
                }
                .into(),
            )
            .ok()??;
        match self.fleet.launch.location.make(origin) {
            Ok(fresh) => Some((fresh, generation)),
            Err(unbooted) => {
                self.note_error(&format!(
                    "could not replace the lost ral engine: {}",
                    Error::from(unbooted).plain()
                ));
                None
            }
        }
    }

    /// The launch session under this agent's recorded grants: what replaces
    /// its engine.
    fn replacement(&self) -> Origin {
        self.fleet
            .launch
            .recipe()
            .fresh(self.body.log.grants().clone(), self.owns_console())
    }

    fn ended(&self) -> RebindOutcome {
        RebindOutcome::Ended {
            teardown_failures: self.body.failures.clone(),
        }
    }

    /// Reboot this root's engine under `grants` and `cwd`, its prompt rendered
    /// from `template` (else the launch's), and swap it in only once every
    /// helper and the outgoing engine are certified stopped.
    pub(crate) fn rebind(
        &mut self,
        grants: GrantStack,
        cwd: Option<CwdPath>,
        template: Option<String>,
        mode: RebindMode,
    ) -> RebindOutcome {
        let EngineState::Live { engine } = &self.state else {
            return self.ended();
        };
        if mode == RebindMode::SpareBusy {
            let workers = match engine.read(|t| t.workers()) {
                Ok(workers) => workers,
                Err(lost) => {
                    return RebindOutcome::Failed(format!(
                        "could not ask the shell which commands are still running: {lost}"
                    ));
                }
            };
            let busy: Vec<_> = workers
                .into_iter()
                .map(|w| format!("worker {} ({})", w.id, w.title))
                .chain(self.body.nursery.unjoined_names())
                .collect();
            if !busy.is_empty() {
                return RebindOutcome::Busy { workers: busy };
            }
        }
        let fleet = Arc::clone(&self.fleet);
        let launch = &fleet.launch;
        let Location::Identity { .. } = launch.location else {
            return RebindOutcome::Failed(
                "this root's engine runs over a wire, not in this process, so it cannot be rebooted under new grants: Host-mode rebind needs an in-process engine"
                    .into(),
            );
        };
        // No withdrawal can certify that nothing survives an earlier uncertified teardown.
        if !self.body.failures.is_empty() {
            self.lose(Loss::Uncertified);
            self.end_after_work(Cause::Ended);
            return self.ended();
        }
        let Recipe {
            template: launched,
            engine: mut session,
        } = launch.recipe();
        session.ceiling = grants;
        if let Some(cwd) = cwd {
            session.cwd = EnginePath::Host(cwd.into_inner());
        }
        let recipe = Recipe {
            template: template.map_or(launched, Arc::from),
            engine: session,
        };
        let fresh = match launch
            .location
            .make(recipe.fresh(self.body.log.grants().clone(), self.owns_console()))
        {
            Ok(fresh) => fresh,
            Err(unbooted) => {
                return RebindOutcome::Failed(format!(
                    "could not start the shell under its new grants: {}",
                    Error::from(unbooted).plain()
                ));
            }
        };
        // Only a root is rebound (`Host::rebind_engine`), and a root returns as its launch says.
        let system = match launch.prompt_for(
            &recipe.template,
            &fresh,
            self.address().name(),
            false,
            launch.policy.returns,
            self.address().fuel(),
        ) {
            Ok(system) => system,
            Err(lost) => {
                return RebindOutcome::Failed(format!(
                    "the restarted shell could not report its grants: {lost}"
                ));
            }
        };
        let address = self.address().clone();
        let generation =
            match address.rebound(system, |id| fleet.registry.get(id), &mut self.body.log) {
                Ok(generation) => generation,
                Err(Unavailable::Ended) => return self.ended(),
                Err(why @ Unavailable::Failed(_)) => {
                    return RebindOutcome::LogRefused(why.to_string());
                }
            };
        self.join_helpers();
        if !self.body.failures.is_empty() {
            self.lose(Loss::Uncertified);
            self.end_after_work(Cause::Ended);
            return self.ended();
        }
        if self
            .swap_engine(fresh, generation, Loss::Uncertified)
            .is_err()
        {
            self.end_after_work(Cause::Ended);
            return self.ended();
        }
        *launch.recipe.lock_ignore_poison() = recipe;
        RebindOutcome::Rebound
    }

    pub(in crate::agent) fn apply_clear(
        &mut self,
        fresh: Engine,
        generation: u64,
    ) -> Result<(), String> {
        self.join_helpers();
        self.swap_engine(fresh, generation, Loss::Uncertified)?;
        self.body.pins.clear();
        self.body.schedules.clear();
        self.body.gauges = gauge::Gauges::default();
        self.body.nudges = self.body.nudges.reborn();
        Ok(())
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        if matches!(self.state, EngineState::Retired) {
            return;
        }
        if let Some(close) = self.fleet.log.closed_at(self.id()) {
            let _certified = self.fleet.log.ensure_synced(close);
            self.address()
                .scope_node()
                .cancel(ral_core::process::CancelCause::Cancelled);
            self.address().wake();
        } else {
            self.fleet
                .registry
                .exit_root(self.address().root().id(), Cause::Ended);
        }
        let _teardown = self.teardown();
    }
}
