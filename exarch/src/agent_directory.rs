//! A frontend's whole reach into a host's agents.

pub(crate) use crate::exarchate::{ActionId, Declined, UserAction};
#[cfg(test)]
pub(crate) use crate::exarchate::{Emitter, LiveStates, commits};
pub(crate) use crate::exarchate::{LiveUpdate, SentStates, TextUpdate};
pub use crate::exarchate::{LogCursors, Vitals};

use crate::board::Board;
use crate::exarchate::{Exarchate, Live, Visit};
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
/// The exarchate holds nothing of the launch, so retaining the directory keeps no
/// engine factory alive.
#[derive(Clone)]
pub struct AgentDirectory {
    exarchate: Arc<Exarchate>,
    /// What answers a change of the config; it does not hold the launch either.
    answer: Option<Arc<Answering>>,
}

/// As [`AgentDirectory::answer`].
type Answering = dyn Fn(ActionId, AgentId, u64, bool) -> Result<Option<u64>, String> + Send + Sync;

impl AgentDirectory {
    pub(crate) fn new(exarchate: Arc<Exarchate>) -> Self {
        Self {
            exarchate,
            answer: None,
        }
    }

    /// This directory, where `answer` can change the config.
    pub(crate) fn answering(self, answer: Arc<Answering>) -> Self {
        let answer = Some(answer);
        Self { answer, ..self }
    }

    /// Answer the change of a config file that `agent` asked for in `line`, and do it at a yes. The
    /// line that this became, as [`Self::act`] gives it.
    ///
    /// # Errors
    /// Why nothing, or not all of it, is done.
    pub(crate) fn answer(
        &self,
        id: ActionId,
        agent: AgentId,
        line: u64,
        yes: bool,
    ) -> Result<Option<u64>, String> {
        (self.answer.as_ref()).ok_or("no config is changed here")?(id, agent, line, yes)
    }

    /// Carry out a window's action on `agent`: the line it became, or `None` if it
    /// is void. The line is written and not certified.
    ///
    /// # Errors
    /// It cannot be done, and nothing was written; or the exarchate could not record it.
    pub(crate) fn act(
        &self,
        id: ActionId,
        agent: AgentId,
        action: UserAction,
    ) -> Result<Option<u64>, Declined> {
        self.exarchate.judge(id, agent, action)
    }

    /// What a frontend waits on.
    pub(crate) fn live(&self) -> &Live {
        self.exarchate.live()
    }

    pub(crate) fn board(&self) -> &Board {
        self.exarchate.board()
    }

    /// How far the log is written and certified.
    pub(crate) fn cursors(&self) -> LogCursors {
        self.live().look(|state| state.cursors)
    }

    /// As [`Exarchate::standing`].
    pub(crate) fn standing(&self) -> Result<(LogCursors, BTreeSet<AgentId>), Unavailable> {
        self.exarchate.standing()
    }

    /// The log, open for reading.
    ///
    /// # Errors
    /// It cannot be opened.
    pub(crate) fn record(&self) -> io::Result<File> {
        self.exarchate.record()
    }

    /// As [`Exarchate::visit`].
    pub(crate) fn visit(
        &self,
        starter: bool,
        window: &Token,
        sent: Option<u64>,
    ) -> Result<Option<Visit>, Unavailable> {
        self.exarchate.visit(starter, window, sent)
    }

    /// As [`Exarchate::dissolve_if_idle`].
    pub(crate) fn dissolve_if_idle(&self, idle: Duration) -> Option<Duration> {
        self.exarchate.dissolve_if_idle(idle)
    }

    /// End the exarchate, as [`crate::host::Host::end`] begins to.
    pub(crate) fn end(&self) {
        self.exarchate.end(RootCause::Cancelled);
    }

    /// As [`Exarchate::end_unless_said_since`].
    pub(crate) fn end_unless_said_since(&self, line: u64) {
        self.exarchate.end_unless_said_since(line);
    }

    /// Return the agent's model, or `None` after it ends.
    pub(crate) fn selected(&self, agent: AgentId) -> Option<ModelSelection> {
        let address = self.exarchate.address(agent).ok()?;
        address.inspect(|view| view.selected().clone()).ok()
    }

    /// Return once record line `line` is durable, whether or not its agent lives. A front
    /// end asks this before it releases a result that rests on the line.
    ///
    /// # Errors
    /// The line could not be certified.
    pub fn certify(&self, line: u64) -> Result<(), Unavailable> {
        self.exarchate.certify(line)
    }

    /// This exarchate's spend, metered on append.
    pub fn usage(&self) -> Usage {
        self.exarchate.usage()
    }
}
