//! In-place engine replacement, grant rebind, `/clear`, and terminal loss.

use crate::agent::engine::Engine;
use crate::agent::fleet::Recipe;
use crate::agent::location::Location;
use crate::agent::{
    Agent, ENGINE_ENDED, EngineLost, EngineState, Loss, MAX_CONSECUTIVE_LOSSES, RebindMode,
    RebindOutcome,
};
use crate::bus::Emitter;
use crate::record::Forensic;
use ral_core::authority::policy::GrantStack;
use ral_core::carrier::Disconnect;
use ral_core::error::Error;
use ral_core::path::{CwdPath, EnginePath};
use ral_core::protocol::{FreshSession, Origin};
use ral_core::sync::LockExt;
use std::mem;
use std::sync::Arc;

impl Agent {
    /// The one terminal exit: retire a still-live engine, record `loss`, and
    /// end the agent.
    pub(in crate::agent) fn lose(&mut self, loss: Loss) {
        let displaced = mem::replace(&mut self.state, EngineState::Replacing);
        self.retire(displaced);
        if let Loss::Disconnected(cause) = &loss {
            self.record_disconnect(cause);
        }
        self.state = EngineState::Lost(loss);
        self.handle.end();
    }

    /// Record the engine's death, and tell its location.
    pub(in crate::agent) fn record_disconnect(&self, cause: &Disconnect) {
        self.fleet
            .launch
            .location
            .lost(&EngineLost::running(cause, self.run_dir()));
        self.recorder().emit_or_end(Forensic::EngineDisconnected {
            cause: cause.clone(),
        });
    }

    /// End the engine `displaced` holds, if any: its end's line, recorded, if
    /// that could not be certified.
    pub(in crate::agent) fn retire(&mut self, displaced: EngineState) -> Option<String> {
        let EngineState::Live { engine, .. } = displaced else {
            return None;
        };
        let why = engine.end().err()?;
        let failure = format!(
            "agent '{}' ended without certified engine teardown: {why}",
            self.handle.0.name
        );
        self.recorder().emit_or_end(Forensic::TeardownFailed {
            failure: failure.clone(),
        });
        self.body.failures.push(failure.clone());
        Some(failure)
    }

    /// Install `fresh` at the next generation once the live engine's end is
    /// certified; else end the agent with `loss`, `fresh` dropped unused.
    ///
    /// # Errors
    /// Why there was no live engine, or why its end could not be certified.
    fn swap_engine(&mut self, fresh: Engine, loss: Loss) -> Result<(), String> {
        let EngineState::Live { generation, .. } = self.state else {
            return Err(ENGINE_ENDED.into());
        };
        let outgoing = mem::replace(&mut self.state, EngineState::Replacing);
        if let Some(failure) = self.retire(outgoing) {
            self.lose(loss);
            return Err(failure);
        }
        fresh.install(&self.mailbox.address(), generation + 1);
        self.body.readings.gauges.reset_engine_local();
        self.state = EngineState::Live {
            engine: fresh,
            generation: generation + 1,
        };
        Ok(())
    }

    /// End and join every helper, keeping each uncertified teardown.
    pub(in crate::agent) fn dismiss_helpers(&mut self) {
        let failures = mem::take(&mut self.body.nursery).dismiss_all();
        self.body.failures.extend(failures);
        self.mailbox.clear_gone();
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
        let Some(fresh) = self.successor(&cause) else {
            self.lose(Loss::Disconnected(cause.clone()));
            return Err(cause);
        };
        if self
            .swap_engine(fresh, Loss::Disconnected(cause.clone()))
            .is_err()
        {
            return Err(cause);
        }
        self.losses += 1;
        Ok(())
    }

    /// A booted successor to an engine disconnected by `cause`, its replacement
    /// recorded first; `None` where the agent must end instead.
    fn successor(&self, cause: &Disconnect) -> Option<Engine> {
        if self.losses >= MAX_CONSECUTIVE_LOSSES {
            return None;
        }
        self.fleet
            .launch
            .location
            .lost(&EngineLost::replacing(cause, self.run_dir()));
        let recorder = self.recorder();
        recorder
            .emit(Forensic::EngineReplacing {
                cause: cause.clone(),
            })
            .and_then(|_| recorder.sync())
            .ok()?;
        match self.fleet.launch.location.make(self.replacement()) {
            Ok(fresh) => Some(fresh),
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
        Origin::Fresh(FreshSession {
            recorded: self.body.log.grants().clone(),
            console: self.owns_console(),
            ..self.fleet.launch.recipe().engine
        })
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
        let EngineState::Live { engine, .. } = &self.state else {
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
        let template = template.map_or(launched, Arc::from);
        let fresh = match launch.location.make(Origin::Fresh(FreshSession {
            console: self.owns_console(),
            ..session.clone()
        })) {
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
            &template,
            &fresh,
            &self.handle.0.name,
            self.handle.0.parent.as_ref(),
            launch.returns,
            self.handle.0.fuel,
        ) {
            Ok(system) => system,
            Err(lost) => {
                return RebindOutcome::Failed(format!(
                    "the restarted shell could not report its grants: {lost}"
                ));
            }
        };
        if let Err(why) = self.body.log.set_system(system) {
            return RebindOutcome::LogRefused(why.to_string());
        }
        self.dismiss_helpers();
        if !self.body.failures.is_empty() {
            self.lose(Loss::Uncertified);
            return self.ended();
        }
        if self.swap_engine(fresh, Loss::Uncertified).is_err() {
            return self.ended();
        }
        *launch.recipe.lock_ignore_poison() = Recipe {
            template,
            engine: session,
        };
        RebindOutcome::Rebound
    }

    pub(crate) fn clear(&mut self) -> Result<(), String> {
        let EngineState::Live { .. } = self.state else {
            return Err(ENGINE_ENDED.into());
        };
        self.body
            .log
            .prepare_clear()
            .map_err(|why| why.to_string())?;
        let fresh = self
            .fleet
            .launch
            .location
            .make(self.replacement())
            .map_err(|unbooted| Error::from(unbooted).plain())?;
        self.dismiss_helpers();
        self.body.log.clear().map_err(|why| why.to_string())?;
        self.swap_engine(fresh, Loss::Uncertified)?;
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
}
