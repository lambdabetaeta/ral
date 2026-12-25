//! One conversation on two threads, each of which waits on its own inbox alone: the page's side,
//! which never waits on work, and the host's side, which does one chore at a time.

mod host;
mod page;
mod words;

use super::conversation::Conversation;
use crate::folder::manifest::Stop;
use crate::wire::{ConversationUpdate, Opening};
use std::sync::mpsc::{self, Receiver, Sender};
use std::{panic, thread};
pub(crate) use words::{Ask, End, Heard, words_in};

const PAGE_PANICKED: &str = "The assistant's conversation driver stopped unexpectedly.";

/// Both sides of one conversation, to its joined end.
pub(crate) fn converse(
    begin: impl FnOnce() -> Result<(Conversation, Opening), String> + Send,
    stop: &Stop,
    page: &Sender<Heard>,
    heard: &Receiver<Heard>,
    publish: impl FnMut(ConversationUpdate),
) -> End {
    let (chores, todo) = mpsc::channel();
    thread::scope(|scope| {
        let host = scope.spawn(move || host::serve(begin, stop, page, &todo));
        let mut side = page::Page::new(publish, chores);
        // Asserted: after a panic the run is only quit and heard out.
        let run = panic::catch_unwind(panic::AssertUnwindSafe(|| side.run(heard)));
        let end = run.unwrap_or_else(|_| {
            side.fail(PAGE_PANICKED.into());
            side.leave(false);
            side.run(heard)
        });
        // Its last word has told of a panic.
        let _ = host.join();
        end
    })
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
