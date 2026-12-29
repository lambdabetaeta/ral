//! One conversation, on a thread that waits on its inbox alone, and never on work.

mod driver;

use crate::desktop_app::{DesktopApp, RuntimeMode};
use crate::page::messages::{ConversationUpdate, FolderChange, FolderRequestId, JobId};
use driver::ConversationDriver;
use exarch::record::UserMessage;
use exarch::window::{Opening, PickByName};
use std::panic;
use std::sync::mpsc::Receiver;

const PAGE_PANICKED: &str = "The assistant's conversation driver stopped unexpectedly.";
const FINISHED: &str = "This conversation has ended here, so this message was not sent.";

/// A request from the user.
pub(crate) enum Request {
    Send(UserMessage),
    Change(FolderRequestId, FolderChange),
    Recall,
    Stop(JobId),
    Rewind(u64),
    Model(PickByName),
    /// The accounts have changed, and this one is used no more.
    Accounts(Option<String>),
    End,
    /// The window goes, and the exarchate goes on.
    Leave,
}

impl Request {
    fn into_words(self) -> Option<UserMessage> {
        match self {
            Self::Send(message) => Some(message),
            _ => None,
        }
    }
}

pub(crate) enum InboxMessage {
    Request(Request),
    /// The exarchate has said more.
    WindowEvent,
}

/// Collect the prompts still in `incoming`.
pub(crate) fn words_in(incoming: &Receiver<InboxMessage>) -> Vec<UserMessage> {
    incoming
        .try_iter()
        .filter_map(|incoming| match incoming {
            InboxMessage::Request(ask) => ask.into_words(),
            InboxMessage::WindowEvent => None,
        })
        .collect()
}

/// Where the exarchate lives.
pub(crate) enum Location {
    Here(RuntimeMode),
    /// `run` is its name there.
    Elsewhere {
        place: String,
        run: String,
    },
}

/// How a conversation ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// The user ended it.
    ByUser,
    /// The user went on to another, and it goes on.
    Left,
    /// A `Failure` has said why.
    Failed,
    /// The assistant stopped, and nothing says why.
    Unknown,
}

impl End {
    /// Why a message sent after it comes back, unless the user knows.
    pub(crate) fn why_unsent(self) -> Option<&'static str> {
        (!matches!(self, Self::ByUser | Self::Left)).then_some(FINISHED)
    }
}

/// Start the conversation with `begin` and follow it to completion.
pub(crate) fn converse(
    begin: impl FnOnce() -> Result<Opening, String>,
    desktop: &'static DesktopApp,
    location: Location,
    incoming: &Receiver<InboxMessage>,
    publish: impl FnMut(ConversationUpdate),
) -> End {
    let mut page = ConversationDriver::new(publish, desktop, location);
    // Asserted: after a panic the page only says so, quits the exarchate and gives words back.
    let run = panic::catch_unwind(panic::AssertUnwindSafe(|| {
        page.begin(begin());
        page.run(incoming)
    }));
    run.unwrap_or_else(|_| {
        page.fail(PAGE_PANICKED.into());
        page.leave(false);
        page.run(incoming)
    })
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
