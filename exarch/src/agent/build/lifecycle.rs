//! In-place engine replacement, grant rebind, `/clear`, and terminal loss.

use crate::agent::engine::{Engine, UninstalledEngine};
use crate::agent::fleet::Recipe;
use crate::agent::location::{BootFailure, Location};
use crate::agent::{
    Agent, ENGINE_ENDED, EngineLost, EngineState, Loss, MAX_CONSECUTIVE_LOSSES, RebindMode,
    RebindOutcome,
};
use crate::bus::Emitter;
use crate::record::Forensic;
use ral_core::authority::policy::GrantStack;
use ral_core::carrier::{IdentityTransport, Severed};
use ral_core::error::Error;
use ral_core::path::{CwdPath, EnginePath};
use ral_core::protocol::Origin;
use ral_core::sync::LockExt;
use std::mem;
use std::sync::Arc;

impl Agent {
    /// The one terminal exit: retire a still-live engine, record `loss`, and
    /// end the agent.
    pub(in crate::agent) fn lose(&mut self, loss: Loss) {
        let displaced = mem::replace(&mut self.state, EngineState::Replacing);
        self.retire(displaced);
        if let Loss::Severed(cause) = &loss {
            self.record_severed(cause);
        }
        self.state = EngineState::Lost(loss);
        self.handle.end();
    }

    /// Record the engine's death, and tell its location.
    pub(in crate::agent) fn record_severed(&self, cause: &Severed) {
        self.fleet
            .launch
            .location
            .lost(&EngineLost::running(cause, self.run_dir()));
        self.recorder().emit_or_end(Forensic::EngineSevered {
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
        self.body.record_teardown_failure(failure.clone());
        Some(failure)
    }

    fn install(&mut self, engine: Engine, generation: u64) {
        engine.install(&self.mailbox.address(), generation);
        self.body.readings.gauges.reset_engine_local();
        self.state = EngineState::Live { engine, generation };
    }

    /// End and join every helper, keeping each uncertified teardown.
    pub(in crate::agent) fn dismiss_helpers(&mut self) {
        let failures = mem::take(&mut self.body.nursery).dismiss_all();
        self.body.failures.extend(failures);
        self.mailbox.clear_gone();
    }

    /// Retire `fresh` unused: its end's line, recorded, if that could not be
    /// certified.
    fn abandon(&mut self, fresh: UninstalledEngine) -> Option<String> {
        let why = fresh.retire().err()?;
        Some(self.body.record_unused(&why))
    }

    /// Replace a severed engine in place; transcript, helpers, pins and
    /// schedules stand.
    ///
    /// # Errors
    /// The severance, where the agent has ended instead.
    pub(crate) fn replace_engine(&mut self, cause: Severed) -> Result<(), Severed> {
        let EngineState::Live { generation, .. } = self.state else {
            return Err(cause);
        };
        let Some(fresh) = self.successor(&cause) else {
            self.lose(Loss::Severed(cause.clone()));
            return Err(cause);
        };
        self.install(fresh, generation + 1);
        self.losses += 1;
        Ok(())
    }

    /// The successor to an engine severed by `cause`, booted only over a
    /// certified end; `None` where the agent must end instead.
    fn successor(&mut self, cause: &Severed) -> Option<Engine> {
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
        let outgoing = mem::replace(&mut self.state, EngineState::Replacing);
        if self.retire(outgoing).is_some() {
            return None;
        }
        match self.fleet.launch.location.make(self.replacement()) {
            Ok(fresh) => Some(fresh.into_installed()),
            Err(BootFailure { cause, uncertified }) => {
                if let Some(why) = uncertified {
                    self.body.record_unused(&why);
                }
                self.note_error(&format!(
                    "could not replace the lost ral engine: {}",
                    Error::from(cause).plain()
                ));
                None
            }
        }
    }

    /// The launch recipe under this agent's recorded grants: what replaces
    /// its engine.
    fn replacement(&self) -> Origin {
        Origin::Recipe(
            self.fleet
                .launch
                .recipe()
                .engine
                .with_under(self.body.log.grants().clone())
                .with_console(self.owns_console()),
        )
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
        let EngineState::Live { engine, generation } = &self.state else {
            return self.ended();
        };
        let generation = *generation;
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
        let Location::Identity {
            runtime, installer, ..
        } = &fleet.launch.location
        else {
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
            engine: mut recipe,
        } = fleet.launch.recipe();
        recipe.grants = grants;
        if let Some(cwd) = cwd {
            recipe.cwd = EnginePath::Host(cwd.into_inner());
        }
        let template = template.map_or(launched, Arc::from);
        let booted = Origin::Recipe(recipe.clone().with_console(self.owns_console()));
        let fresh = match IdentityTransport::make(Arc::clone(runtime), installer, &booted) {
            Ok(transport) => UninstalledEngine::from(transport),
            Err(cause) => {
                return RebindOutcome::Failed(format!(
                    "could not start the shell under its new grants: {}",
                    cause.plain()
                ));
            }
        };
        // Only a root is rebound (`Host::rebind_engine`), and a root returns as its launch says.
        let launch = &fleet.launch;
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
                if self.abandon(fresh).is_some() {
                    self.lose(Loss::Uncertified);
                    return self.ended();
                }
                return RebindOutcome::Failed(format!(
                    "the restarted shell could not report its grants: {lost}"
                ));
            }
        };
        if let Err(why) = self.body.log.set_system(system) {
            let why = why.to_string();
            return RebindOutcome::LogRefused(match self.abandon(fresh) {
                Some(failure) => format!("{why}; {failure}"),
                None => why,
            });
        }
        self.dismiss_helpers();
        let outgoing = mem::replace(&mut self.state, EngineState::Replacing);
        self.retire(outgoing);
        if !self.body.failures.is_empty() {
            self.abandon(fresh);
            self.lose(Loss::Uncertified);
            return self.ended();
        }
        self.install(fresh.into_installed(), generation + 1);
        *fleet.launch.recipe.lock_ignore_poison() = Recipe {
            template,
            engine: recipe,
        };
        RebindOutcome::Rebound
    }

    pub(crate) fn clear(&mut self) -> Result<(), String> {
        let EngineState::Live { generation, .. } = self.state else {
            return Err(ENGINE_ENDED.into());
        };
        self.body
            .log
            .prepare_clear()
            .map_err(|why| why.to_string())?;
        let fresh = match self.fleet.launch.location.make(self.replacement()) {
            Ok(fresh) => fresh,
            Err(BootFailure {
                cause,
                uncertified: None,
            }) => return Err(Error::from(cause).plain()),
            Err(BootFailure {
                cause,
                uncertified: Some(why),
            }) => {
                let failure = self.body.record_unused(&why);
                self.lose(Loss::Uncertified);
                return Err(format!("{}\n{failure}", Error::from(cause).plain()));
            }
        };
        self.dismiss_helpers();
        if let Err(why) = self.body.log.clear() {
            let why = why.to_string();
            return Err(match self.abandon(fresh) {
                Some(failure) => {
                    self.lose(Loss::Uncertified);
                    format!("{why}; {failure}")
                }
                None => why,
            });
        }
        let outgoing = mem::replace(&mut self.state, EngineState::Replacing);
        if let Some(failure) = self.retire(outgoing) {
            self.abandon(fresh);
            self.lose(Loss::Uncertified);
            return Err(failure);
        }
        self.install(fresh.into_installed(), generation + 1);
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
