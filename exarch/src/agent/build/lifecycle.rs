//! In-place engine replacement, dismissal and waking, grant rebind, `/clear`, and terminal loss.

use crate::agent::engine::{Engine, failure};
use crate::agent::outcome::Fault;
use crate::agent::{
    Agent, ENGINE_ENDED, EngineLost, EngineState, Loss, MAX_CONSECUTIVE_LOSSES, RebindOutcome,
    Successor, gauge,
};
use crate::failure::panic_msg;
use crate::failure::{EngineStep, LocationError};
use crate::record::{Cause, Forensic, NonEmpty, ShellLocation, SideRow, Survivors, Unavailable};
use ral_core::authority::policy::GrantStack;
use ral_core::carrier::Disconnect;
use ral_core::path::{CwdPath, EnginePath};
use ral_core::process::Scope;
use ral_core::sync::LockExt;
use std::fmt::Write as _;
use std::mem;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;
use std::time::Duration;

/// How long the shell of a dismissed agent may take to end.
const PARTING: Duration = Duration::from_secs(30);

impl Agent {
    /// End this agent's life, and yield its failures: certify its written close,
    /// else cut its root if it is still open under it; then release what it holds.
    pub(crate) fn end(&mut self, reason: Cause) -> Vec<String> {
        if let Some(close) = self.fleet.exarchate.closed_at(self.id()) {
            let _certified = self.fleet.exarchate.certify(close);
        } else {
            self.mailbox.cut(reason);
        }
        self.mailbox.retire();
        let released = panic::catch_unwind(AssertUnwindSafe(|| {
            self.join_helpers();
            let home = self.address().home().clone();
            self.retire(EngineState::Absent, &home);
        }));
        if let Err(payload) = released {
            let why = format!("agent teardown panicked: {}", panic_msg(&payload));
            self.body.failures.push(why);
        }
        mem::take(&mut self.body.failures)
    }

    /// Lose the engine without foreclosing repair of an in-flight batch.
    pub(in crate::agent) fn lose(&mut self) {
        let home = self.address().home().clone();
        self.retire(EngineState::Lost(Loss::Uncertified), &home);
    }

    /// End the shell of the dismissed agent, which lives on though that cannot be certified.
    pub(in crate::agent) fn end_shell(&mut self) {
        let within = self.address().home().child_for(PARTING);
        self.retire(EngineState::Absent, &within);
        self.mailbox.shell_ended();
    }

    /// Make the shell that a dismissal has left this agent without.
    pub(in crate::agent) fn make_shell(&mut self, exchange: &Scope) -> Result<(), Fault> {
        let row = Forensic::SystemNote {
            text: "it was dismissed, and is woken: a fresh shell is starting".into(),
        };
        let failing = "no fresh shell could be had, and the next message tries again";
        let (fresh, generation) = self.boot(row.into(), failing, exchange)?;
        Ok(self.install(fresh, generation)?)
    }

    /// Record the engine's death, if that is how it was lost, and tell its location.
    fn record_disconnect(&self) {
        let EngineState::Lost(Loss::Disconnected(cause)) = &self.state else {
            return;
        };
        self.fleet
            .launch
            .factory
            .lost(&EngineLost::running(cause, self.dir()));
        self.emitter().emit_or_end(Forensic::EngineDisconnected {
            cause: cause.clone(),
        });
    }

    /// End the live engine, if any, leaving `state` in its place.
    fn retire(&mut self, state: EngineState, within: &Scope) {
        if let EngineState::Live { engine } = mem::replace(&mut self.state, state)
            && let Err(why) = engine.end(within)
        {
            let _ = self.uncertified(&why);
        }
    }

    /// Record that an engine's end could not be certified, and say so.
    fn uncertified(&mut self, why: &LocationError) -> String {
        let mut failure = format!(
            "nobody can say whether the shell of agent '{}' has ended, so what it started may \
             still run: {why}",
            self.address().name()
        );
        if let location @ ShellLocation::At(_) = self.fleet.launch.factory.location() {
            let _ = write!(
                failure,
                ". `exarch{} --resume` ends it first, once the place answers",
                location.flag()
            );
        }
        if self.address().is_live() {
            self.emitter().emit_or_end(Forensic::TeardownFailed {
                failure: failure.clone(),
            });
        }
        self.body.failures.push(failure.clone());
        failure
    }

    /// Fence and sync (S7) before dismissing helpers or retiring the engine.
    fn fence_engine(&self, row: SideRow) -> Result<u64, Unavailable> {
        let (commit, generation) = self.mailbox.fence(NonEmpty::one(row))?;
        self.fleet.exarchate.certify(commit.number())?;
        Ok(generation)
    }

    /// End the live engine, leaving `loss` in its place. A `within` cancelled before the end is
    /// certified leaves the engine live.
    fn end_live(&mut self, loss: Loss, within: &Scope) -> Result<(), String> {
        if matches!(self.state, EngineState::Absent) {
            return Ok(());
        }
        let outgoing = mem::replace(&mut self.state, EngineState::Lost(loss));
        let EngineState::Live { engine } = outgoing else {
            return Err(ENGINE_ENDED.into());
        };
        let Err(why) = engine.end(within) else {
            return Ok(());
        };
        if within.is_cancelled() {
            self.state = EngineState::Live { engine };
            return Err(format!("stopped before the old shell had ended: {why}"));
        }
        let failure = self.uncertified(&why);
        self.record_disconnect();
        Err(failure)
    }

    /// Install `fresh` at the fenced generation once the live engine's end is
    /// certified; else drop it unused, as [`Self::end_live`].
    fn swap_engine(
        &mut self,
        fresh: Engine,
        generation: u64,
        loss: Loss,
        within: &Scope,
    ) -> Result<(), String> {
        self.end_live(loss, within)?;
        (self.install(fresh, generation)).map_err(|why| why.to_string())
    }

    fn install(&mut self, fresh: Engine, generation: u64) -> Result<(), Unavailable> {
        self.note_engine(&fresh)?;
        self.emitter().admit()?;
        fresh.install(self.address(), generation, &self.fleet);
        self.body.gauges.reset_engine_local();
        self.state = EngineState::Live { engine: fresh };
        Ok(())
    }

    fn join_helpers(&mut self) {
        let id = self.id();
        let failures = self.fleet.join(|who| who.parent_id() == Some(id));
        self.body.failures.extend(failures);
    }

    /// Replace a disconnected engine in place; transcript, helpers, pins and
    /// schedules stand.
    pub(crate) fn replace_engine(&mut self, cause: &Disconnect, exchange: &Scope) -> Successor {
        let EngineState::Live { .. } = self.state else {
            return Successor::None;
        };
        let loss = || Loss::Disconnected(cause.clone());
        if let Some((fresh, generation)) = self.successor(cause, exchange)
            && (self.swap_engine(fresh, generation, loss(), exchange)).is_ok()
        {
            self.losses += 1;
            return Successor::Here;
        }
        // With no successor the lost engine is ended all the same.
        if let EngineState::Live { .. } = self.state
            && !exchange.is_cancelled()
            && self.end_live(loss(), exchange).is_ok()
        {
            self.record_disconnect();
        }
        match self.state {
            EngineState::Live { .. } => Successor::Due,
            EngineState::Lost(_) | EngineState::Absent => Successor::None,
        }
    }

    /// A booted successor to an engine disconnected by `cause`, its replacement
    /// recorded first; `None` where the agent must end instead.
    fn successor(&self, cause: &Disconnect, exchange: &Scope) -> Option<(Engine, u64)> {
        if self.losses >= MAX_CONSECUTIVE_LOSSES {
            return None;
        }
        self.fleet
            .launch
            .factory
            .lost(&EngineLost::replacing(cause, self.dir()));
        let row = Forensic::EngineReplacing {
            cause: cause.clone(),
        };
        let failing = "could not replace the lost ral engine";
        self.boot(row.into(), failing, exchange).ok()
    }

    /// Boot an engine for a generation of its own, which begins with `row`. The tab says why there
    /// is none, after `failing`, unless a stop ended the wait.
    fn boot(&self, row: SideRow, failing: &str, exchange: &Scope) -> Result<(Engine, u64), Fault> {
        let generation = self.fence_engine(row)?;
        let grants = self.body.log.grants().clone();
        let made = (self.fleet.launch).boot(grants, self.owns_console(), exchange);
        let fresh = made.inspect_err(|why| {
            if !exchange.is_cancelled() {
                let why = failure(EngineStep::Starting, why.clone()).plain();
                self.note_error(&format!("{failing}: {why}"));
            }
        })?;
        Ok((fresh, generation))
    }

    fn ended(&self) -> RebindOutcome {
        RebindOutcome::Ended {
            teardown_failures: self.body.failures.clone(),
        }
    }

    /// Reboot this root's engine under `grants` and `cwd`, its prompt rendered
    /// from `template`, and swap it in only once every helper and the outgoing
    /// engine are certified stopped. The caller ends the agent, for it still has a line to write.
    /// `within` stops a wait for the old shell's answer or the new one's start.
    pub(crate) fn rebind(
        &mut self,
        grants: GrantStack,
        cwd: CwdPath,
        template: String,
        survivors: Survivors,
        within: &Scope,
    ) -> RebindOutcome {
        let roots = self.fleet.exarchate.roots().len();
        if roots > 1 {
            return RebindOutcome::Failed(format!(
                "cannot rebind agent '{}': {roots} roots share this fleet, and launch grants belong to the whole fleet",
                self.address().name()
            ));
        }
        let EngineState::Live { engine } = &self.state else {
            return self.ended();
        };
        if survivors == Survivors::Spare {
            let workers = match engine.read(within, |t| t.workers()) {
                Ok(workers) => workers,
                Err(lost) => {
                    return RebindOutcome::Failed(format!(
                        "could not ask the shell which commands are still running: {lost}"
                    ));
                }
            };
            let busy: Vec<_> = workers
                .into_iter()
                .filter(|w| w.state.live())
                .map(|w| format!("worker {} ({})", w.id, w.title))
                .chain(
                    (self.fleet.exarchate.engaged_below(self.id()).iter()).map(ToString::to_string),
                )
                .collect();
            if !busy.is_empty() {
                return RebindOutcome::Busy { workers: busy };
            }
        }
        let fleet = Arc::clone(&self.fleet);
        let launch = &fleet.launch;
        let mut recipe = launch.recipe();
        if let EnginePath::Remote(_) = recipe.engine.cwd {
            return RebindOutcome::Failed(
                "this root's engine is on another machine, where grants that were resolved on this one mean nothing"
                    .into(),
            );
        }
        // No withdrawal can certify that nothing survives an earlier uncertified teardown.
        if !self.body.failures.is_empty() {
            self.lose();
            return self.ended();
        }
        recipe.engine.ceiling = grants;
        recipe.engine.cwd = EnginePath::Host(cwd.into_inner());
        recipe.template = Arc::from(template);
        let fresh = match launch.factory.make(
            recipe.fresh(self.body.log.grants().clone(), self.owns_console()),
            within,
        ) {
            Ok(fresh) => fresh,
            Err(why) => {
                return RebindOutcome::Failed(format!(
                    "could not start the shell under its new grants: {}",
                    failure(EngineStep::Starting, why).plain()
                ));
            }
        };
        let system = launch.prompt_for(&recipe.template, &fresh, self.address().who());
        let generation = match self.mailbox.rebound(system, &mut self.body.log) {
            Ok(generation) => generation,
            Err(Unavailable::Ended) => return self.ended(),
            Err(why @ Unavailable::Failed(_)) => {
                return RebindOutcome::LogRefused(why.to_string());
            }
        };
        self.body.gauges.context_edited();
        self.join_helpers();
        if !self.body.failures.is_empty() {
            self.lose();
            return self.ended();
        }
        let home = self.address().home().clone();
        if self
            .swap_engine(fresh, generation, Loss::Uncertified, &home)
            .is_err()
        {
            return self.ended();
        }
        *launch.recipe.lock_ignore_poison() = recipe;
        RebindOutcome::Rebound
    }

    /// The clear is written: a `within` that stops the wait for the old engine cuts it off.
    pub(in crate::agent) fn apply_clear(
        &mut self,
        fresh: Engine,
        generation: u64,
        within: &Scope,
    ) -> Result<(), String> {
        self.join_helpers();
        self.body.gauges = gauge::Gauges::default();
        self.body.nudges = self.body.nudges.reborn();
        self.losses = 0;
        self.swap_engine(fresh, generation, Loss::Uncertified, within)
            .inspect_err(|_| self.live_engine().into_iter().for_each(Engine::sever))
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _failures = self.end(Cause::Ended);
    }
}
