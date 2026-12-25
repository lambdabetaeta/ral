//! All that crosses between the two sides of a conversation.

use crate::wire::{FolderChange, FolderOutcome, JobId, Opening, RequestId, TenureDto};
use exarch::provider::Pick;
use exarch::record::AgentId;
use exarch::window::Window;
use ral_core::own::OwnDir;
use std::sync::mpsc::Receiver;

/// What the user asks.
pub(crate) enum Ask {
    Say(String),
    Change(RequestId, FolderChange),
    Recall,
    Stop(JobId),
    Rewind(u64),
    Model(Pick),
    End,
}

/// What the page's side has the host's do, one at a time.
pub(crate) enum Chore {
    /// Note that the admitted job has settled.
    Settle,
    Change(RequestId, FolderChange),
    Release,
}

/// What came of the start or of a chore.
pub(crate) enum Done {
    Begun(Box<Begun>),
    Released,
    /// The change must wait: a job may be coming, or an agent is at work.
    NotYet,
    Settled,
    Changed(RequestId, FolderOutcome, Vec<TenureDto>),
    Failed(String),
    /// No more chores; the folders as they are left.
    Left(Vec<TenureDto>),
    /// The last word: the host has ended.
    Over(Result<(), String>),
}

pub(crate) struct Begun {
    pub(super) window: Window,
    pub(super) root: AgentId,
    pub(super) run_dir: OwnDir,
    pub(super) opening: Opening,
    pub(super) folders: Vec<TenureDto>,
}

/// All that the page's side hears.
pub(crate) enum Heard {
    Ask(Ask),
    Done(Done),
    /// The window has more to hear.
    News,
}

/// The words of the asks still in `heard`.
pub(crate) fn words_in(heard: &Receiver<Heard>) -> Vec<String> {
    heard
        .try_iter()
        .filter_map(|heard| match heard {
            Heard::Ask(Ask::Say(text)) => Some(text),
            _ => None,
        })
        .collect()
}

/// How a conversation ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// The user ended or replaced it.
    Wished,
    /// A `Failure` has said why.
    Failed,
    /// The assistant stopped, and nothing says why.
    Unexplained,
}

pub(super) const FINISHED: &str = "The assistant has finished; this message was not sent.";

impl End {
    /// Why a message sent after it comes back, unless the user knows.
    pub(crate) fn why_unsent(self) -> Option<&'static str> {
        (self != Self::Wished).then_some(FINISHED)
    }
}
