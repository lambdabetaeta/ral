//! One conversation, on a thread that waits on its inbox alone, and never on work.

mod page;

use crate::desktop_app::{DesktopApp, RuntimeMode};
use crate::page::messages::{ConversationUpdate, FolderChange, JobId, RequestId};
use exarch::window::{Named, Opening};
use page::Page;
use std::panic;
use std::sync::mpsc::Receiver;

const PAGE_PANICKED: &str = "The assistant's conversation driver stopped unexpectedly.";
const FINISHED: &str = "The assistant has finished; this message was not sent.";

/// A request from the user.
pub(crate) enum Ask {
    Say(String),
    Change(RequestId, FolderChange),
    Recall,
    Stop(JobId),
    Rewind(u64),
    Model(Named),
    /// The accounts have changed, and this one is used no more.
    Accounts(Option<String>),
    End,
    /// The window goes, and the exarchate goes on.
    Leave,
}

impl Ask {
    fn into_words(self) -> Option<String> {
        match self {
            Self::Say(text) => Some(text),
            _ => None,
        }
    }
}

pub(crate) enum Heard {
    Ask(Ask),
    /// The exarchate has said more.
    News,
}

/// The words of the asks still in `heard`.
pub(crate) fn words_in(heard: &Receiver<Heard>) -> Vec<String> {
    heard
        .try_iter()
        .filter_map(|heard| match heard {
            Heard::Ask(ask) => ask.into_words(),
            Heard::News => None,
        })
        .collect()
}

/// How a conversation ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// The user ended it.
    Wished,
    /// The user went on to another, and it goes on.
    Left,
    /// A `Failure` has said why.
    Failed,
    /// The assistant stopped, and nothing says why.
    Unexplained,
}

impl End {
    /// Why a message sent after it comes back, unless the user knows.
    pub(crate) fn why_unsent(self) -> Option<&'static str> {
        (!matches!(self, Self::Wished | Self::Left)).then_some(FINISHED)
    }
}

/// The conversation with the exarchate that `begin` founds, to its end.
pub(crate) fn converse(
    begin: impl FnOnce() -> Result<Opening, String>,
    desktop: &'static DesktopApp,
    mode: RuntimeMode,
    heard: &Receiver<Heard>,
    publish: impl FnMut(ConversationUpdate),
) -> End {
    let mut page = Page::new(publish, desktop, mode);
    // Asserted: after a panic the page only says so, quits the exarchate and gives words back.
    let run = panic::catch_unwind(panic::AssertUnwindSafe(|| {
        page.begin(begin());
        page.run(heard)
    }));
    run.unwrap_or_else(|_| {
        page.fail(PAGE_PANICKED.into());
        page.leave(false);
        page.run(heard)
    })
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
