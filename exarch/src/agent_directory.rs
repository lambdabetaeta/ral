//! A frontend's whole reach into a host's agents.

pub(crate) use crate::bus::{ActionId, Declined, UserAction, WORKER_PANIC_PREFIX};
pub use crate::bus::{Command, ContextRead, ContextRewrite, LogCursors, Vitals};
#[cfg(test)]
pub(crate) use crate::bus::{Emitter, LiveStates, commits};
pub(crate) use crate::bus::{LiveUpdate, SentStates, TextUpdate};

use crate::bus::{Live, Run, Visit};
use crate::provider::{ModelSelection, Usage};
use crate::record::{AgentId, Token, Unavailable};
use ral_core::process::RootCause;
use std::collections::BTreeSet;
use std::fs::File;
use std::io;
use std::sync::Arc;
use std::time::Duration;

/// Agents by id, through what their mailboxes publish.
///
/// The run holds nothing of the launch, so retaining the directory keeps no
/// engine factory alive.
#[derive(Clone)]
pub struct AgentDirectory {
    run: Arc<Run>,
}

impl AgentDirectory {
    pub(crate) fn new(run: Arc<Run>) -> Self {
        Self { run }
    }

    /// Carry out a window's action on `agent`: the line it became, or `None` if it
    /// is void. The line is written and not certified.
    ///
    /// # Errors
    /// It cannot be done, and nothing was written; or the run could not record it.
    pub(crate) fn act(
        &self,
        id: ActionId,
        agent: AgentId,
        action: UserAction,
    ) -> Result<Option<u64>, Declined> {
        self.run.judge(id, agent, action)
    }

    /// What a frontend waits on.
    pub(crate) fn live(&self) -> &Live {
        self.run.live()
    }

    /// How far the run log is written and certified.
    pub(crate) fn reach(&self) -> LogCursors {
        self.live().look(|state| state.reach)
    }

    /// As [`Run::standing`].
    pub(crate) fn standing(&self) -> Result<(LogCursors, BTreeSet<AgentId>), Unavailable> {
        self.run.standing()
    }

    /// The run log, open for reading.
    ///
    /// # Errors
    /// It cannot be opened.
    pub(crate) fn record(&self) -> io::Result<File> {
        self.run.record()
    }

    /// As [`Run::visit`].
    pub(crate) fn visit(
        &self,
        starter: bool,
        window: &Token,
        sent: Option<u64>,
    ) -> Result<Option<Visit>, Unavailable> {
        self.run.visit(starter, window, sent)
    }

    /// As [`Run::dissolve_when_idle`].
    pub(crate) fn dissolve_when_idle(&self, idle: Duration) {
        Run::dissolve_when_idle(Arc::downgrade(&self.run), idle, idle);
    }

    /// End the run, as [`crate::host::Host::end`] begins to.
    pub(crate) fn end_run(&self) {
        self.run.exit_run(RootCause::Cancelled);
    }

    /// As [`Run::end_unless_said_since`].
    pub(crate) fn end_unless_said_since(&self, line: u64) {
        self.run.end_unless_said_since(line);
    }

    /// Return the agent's model, or `None` after it ends.
    pub(crate) fn selected(&self, agent: AgentId) -> Option<ModelSelection> {
        let address = self.run.address(agent).ok()?;
        address.inspect(|view| view.selected().clone()).ok()
    }

    /// Return once record line `line` is durable, whether or not its agent lives. A front
    /// end asks this before it releases a result that rests on the line.
    ///
    /// # Errors
    /// The line could not be certified.
    pub fn certify(&self, line: u64) -> Result<(), Unavailable> {
        self.run.certify(line)
    }

    /// This run's spend, metered on append.
    pub fn usage(&self) -> Usage {
        self.run.usage()
    }
}
