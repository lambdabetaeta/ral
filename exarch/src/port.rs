//! A frontend's whole reach into a host's agents.

pub(crate) use crate::bus::{Asked, Declined, Deed, WORKER_PANIC_PREFIX};
pub use crate::bus::{BusReceiver, Command, Reach, Read, Rewrite, Signal, Sink};
#[cfg(test)]
pub(crate) use crate::bus::{Emitter, channel, commits};

use crate::bus::{Run, Visit};
use crate::provider::{Selected, Usage};
use crate::record::{AgentId, Unavailable};
use ral_core::process::RootCause;
use std::fs::File;
use std::io;
use std::sync::Arc;
use std::time::Duration;

/// Agents by id, through what their mailboxes publish.
///
/// The run holds nothing of the launch, so a port kept past the end keeps no
/// engine factory alive.
#[derive(Clone)]
pub struct Port {
    run: Arc<Run>,
}

impl Port {
    pub(crate) fn new(run: Arc<Run>) -> Self {
        Self { run }
    }

    /// Carry out a window's act on `agent`: the line it became, or `None` if it
    /// had been done before. The line is written and not certified.
    ///
    /// # Errors
    /// It cannot be done, and nothing was written; or the run could not record it.
    pub(crate) fn act(
        &self,
        asked: Asked,
        agent: AgentId,
        deed: Deed,
    ) -> Result<Option<u64>, Declined> {
        self.run.judge(asked, agent, deed)
    }

    /// How far the run log is written and certified.
    pub(crate) fn reach(&self) -> Reach {
        self.run.reach()
    }

    /// The run log, open for reading.
    ///
    /// # Errors
    /// It cannot be opened.
    pub(crate) fn record(&self) -> io::Result<File> {
        self.run.record()
    }

    /// As [`Run::visit`].
    pub(crate) fn visit(&self) -> Result<Visit, Unavailable> {
        self.run.visit()
    }

    /// As [`Run::dissolve_when_idle`].
    pub(crate) fn dissolve_when_idle(&self, idle: Duration) {
        Run::dissolve_when_idle(Arc::downgrade(&self.run), idle, idle);
    }

    /// End the run, as [`crate::host::Host::end`] begins to.
    pub(crate) fn end_run(&self) {
        self.run.exit_run(RootCause::Cancelled);
    }

    /// What `agent` runs on; `None` once it has ended.
    pub(crate) fn selected(&self, agent: AgentId) -> Option<Selected> {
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

    /// This run's spend, metered at the seam.
    pub fn usage(&self) -> Usage {
        self.run.publisher().meter().total()
    }
}
