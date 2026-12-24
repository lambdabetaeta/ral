//! A frontend's whole reach into a host's agents.

pub(crate) use crate::bus::WORKER_PANIC_PREFIX;
#[cfg(test)]
pub(crate) use crate::bus::commits;
#[cfg(any(test, feature = "test-util"))]
pub use crate::bus::{AgentLog, BusSender, Emitter, channel};
pub(crate) use crate::bus::{Asked, Declined, Deed};
pub use crate::bus::{
    Born, BusReceiver, Command, Ended, Reach, Read, Reader, Refused, Rewrite, Signal, Sink,
};

use crate::bus::{AgentAddress, Run, View};
use crate::card::Card;
use crate::provider::{Selected, Usage};
use crate::record::{AgentId, Cause, JobId, PostId, Unavailable};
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

/// One live agent, as its mailbox publishes it.
#[derive(Clone, Debug)]
pub struct AgentRow {
    pub id: AgentId,
    pub waiting_for_input: bool,
    /// Since its last exchange, or its birth.
    pub idle: Duration,
    pub selected: Selected,
}

/// Withdrawal may already have happened, even when its recording or sync failed.
#[derive(Debug)]
pub enum WithdrawalFailed {
    Ended(Ended),
    Unavailable(Unavailable),
}

impl std::fmt::Display for WithdrawalFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ended(ended) => ended.fmt(f),
            Self::Unavailable(why) => write!(
                f,
                "withdrawal could not be certified: {why}; cancellation or withdrawal may already have happened; inspect or resume the run before retrying"
            ),
        }
    }
}
impl std::error::Error for WithdrawalFailed {}

/// Why a frontend cannot cut a root.
#[derive(Debug, PartialEq, Eq)]
pub enum EndRefused {
    Ended(Ended),
    Helper(AgentId),
}

impl std::fmt::Display for EndRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ended(ended) => ended.fmt(f),
            Self::Helper(id) => write!(f, "agent {id} is a helper; only its owner can dismiss it"),
        }
    }
}
impl std::error::Error for EndRefused {}

impl Port {
    pub(crate) fn new(run: Arc<Run>) -> Self {
        Self { run }
    }

    /// Which life of the run this is: a [`Deed::Recall`] or [`Deed::Stop`] names it.
    pub(crate) fn life(&self) -> u64 {
        self.run.life()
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

    /// Send the feed the reach again, which wakes whoever waits on it.
    pub(crate) fn retell(&self) {
        self.run.retell();
    }

    /// The run log, open for reading.
    ///
    /// # Errors
    /// It cannot be opened.
    pub(crate) fn record(&self) -> io::Result<File> {
        self.run.record()
    }

    /// End the run, as [`crate::host::Host::end`] begins to.
    pub(crate) fn end_run(&self) {
        self.run.exit_run(RootCause::Cancelled);
    }

    /// The live agents, in id order.
    pub fn roster(&self) -> Vec<AgentRow> {
        self.run.survey(|view| Some(row_of(view)))
    }

    /// `agent`'s row while it lives.
    pub fn row(&self, agent: AgentId) -> Option<AgentRow> {
        let address = self.run.address(agent).ok()?;
        address
            .inspect(|view| view.is_live().then(|| row_of(view)))
            .ok()
            .flatten()
    }

    /// The cards `agent` has pinned, in the order of their keys.
    pub(crate) fn pins(&self, agent: AgentId) -> Vec<Arc<Card>> {
        self.run
            .address(agent)
            .and_then(|address| address.inspect(|view| view.pins().values().cloned().collect()))
            .unwrap_or_default()
    }

    /// Whether `agent` still lives, without reading its status.
    pub fn is_live(&self, agent: AgentId) -> bool {
        self.live(agent).is_ok()
    }

    /// Queue the human's `text` and return the post it became. Only the model reads `preface`.
    ///
    /// # Errors
    /// The agent cannot accept the post, or its append or certification failed.
    pub fn submit(
        &self,
        agent: AgentId,
        text: String,
        preface: Option<String>,
    ) -> Result<PostId, Refused> {
        self.run.address(agent)?.steer(text, preface)
    }

    /// The human prompts and the commands still queued, oldest first.
    ///
    /// # Errors
    /// Returns `Ended` once the agent has ended.
    pub fn queued(&self, agent: AgentId) -> Result<Vec<String>, Ended> {
        Ok(self.live(agent)?.queued())
    }

    /// The human prompts still queued, as `recall` would take them back.
    ///
    /// # Errors
    /// Returns `Ended` once the agent has ended.
    pub fn recallable(&self, agent: AgentId) -> Result<Vec<String>, Ended> {
        Ok(self.live(agent)?.recallable())
    }

    /// # Errors
    /// Returns `Ended` once the agent has ended.
    pub fn recall(&self, agent: AgentId) -> Result<Vec<String>, WithdrawalFailed> {
        self.run
            .address(agent)
            .and_then(|address| address.recall())
            .map_err(|error| withdrawal_error(agent, error))
    }

    /// Stop `job` if it is open, taking back its queued human prompts.
    ///
    /// # Errors
    /// Returns `Ended` once the agent has ended.
    pub fn stop(
        &self,
        agent: AgentId,
        job: JobId,
    ) -> Result<Option<Vec<String>>, WithdrawalFailed> {
        self.run
            .address(agent)
            .and_then(|address| address.stop(job))
            .map_err(|error| withdrawal_error(agent, error))
    }

    /// The post `command` became, whose `Control::Taken` says the agent took it up.
    ///
    /// # Errors
    /// Returns `Ended` once the agent has ended.
    pub fn command(&self, agent: AgentId, command: Command) -> Result<PostId, Refused> {
        self.run.address(agent)?.command(command)
    }

    /// Cut a human root and its descendants without writing a close. Their owners join them.
    ///
    /// # Errors
    /// The root has ended, or `agent` is a helper.
    pub fn end(&self, agent: AgentId) -> Result<(), EndRefused> {
        let address = self.live(agent).map_err(EndRefused::Ended)?;
        if address.parent().is_some() {
            return Err(EndRefused::Helper(agent));
        }
        self.run.exit_root(agent, Cause::Cancelled);
        Ok(())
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

    fn live(&self, agent: AgentId) -> Result<AgentAddress, Ended> {
        self.run.address(agent).map_err(|_| Ended(agent))
    }
}

fn withdrawal_error(agent: AgentId, error: Unavailable) -> WithdrawalFailed {
    match error {
        Unavailable::Ended => WithdrawalFailed::Ended(Ended(agent)),
        failed @ Unavailable::Failed(_) => WithdrawalFailed::Unavailable(failed),
    }
}

fn row_of(view: &View<'_>) -> AgentRow {
    AgentRow {
        id: view.who().id,
        waiting_for_input: view.waiting_for_input(),
        idle: view
            .last_exchange()
            .map_or_else(|| view.elapsed(), |at| at.elapsed()),
        selected: view.selected().clone(),
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
