use crate::assistant::attend::{Ask, Heard};
use exarch::provider::Holdings;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, mpsc};

/// Credential scrub runs once before threads; every command shares its outcome.
pub(crate) struct Accounts(Result<Holdings, String>);

impl Accounts {
    pub(crate) fn new(resolved: Result<Holdings, String>) -> Self {
        Self(resolved)
    }

    pub(crate) fn resolved(&self) -> Result<&Holdings, String> {
        self.0.as_ref().map_err(Clone::clone)
    }
}

/// The conversation of the window.
#[derive(Default)]
pub(crate) struct Running(pub(crate) Arc<Mutex<Option<Handle>>>);

#[allow(clippy::ref_option, reason = "the slot itself, as its lock lends it")]
pub(crate) fn owned_by(held: &Option<Handle>, generation: u64) -> bool {
    held.as_ref().is_some_and(|h| h.generation == generation)
}

/// Generation gates publication; the window's attempt gates incoming messages.
pub(crate) struct Handle {
    pub(crate) generation: u64,
    pub(crate) attempt: String,
    pub(crate) page: mpsc::Sender<Heard>,
}

impl Handle {
    pub(crate) fn ask(&self, ask: Ask) -> Result<(), String> {
        (self.page.send(Heard::Ask(ask))).map_err(|_| {
            "This conversation has ended; nothing was sent or changed. \
             Start a new conversation to continue."
                .into()
        })
    }

    /// Has the conversation wound down.
    pub(crate) fn end(&self) {
        // A worker that no longer hears is already winding down.
        let _ = self.ask(Ask::End);
    }
}

/// Single-flight sign-in avoids competing for the loopback port.
#[derive(Default)]
pub(crate) struct SignIn(pub(crate) Mutex<Option<Arc<AtomicBool>>>);
