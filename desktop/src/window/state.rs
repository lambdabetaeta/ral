use crate::assistant::attend::{InboxMessage, Request};
use exarch::provider::ProviderStores;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, mpsc};

/// Credential scrub runs once before threads; every command shares its outcome.
pub(crate) struct Accounts(Result<ProviderStores, String>);

impl Accounts {
    pub(crate) fn new(resolved: Result<ProviderStores, String>) -> Self {
        Self(resolved)
    }

    pub(crate) fn resolved(&self) -> Result<&ProviderStores, String> {
        self.0.as_ref().map_err(Clone::clone)
    }
}

/// The conversation of the window.
#[derive(Default)]
pub(crate) struct CurrentConversation(pub(crate) Arc<Mutex<Option<Handle>>>);

/// The page's number for it, new for each, says what it may publish and what is asked of it.
pub(crate) struct Handle {
    pub(crate) attempt: String,
    pub(crate) page: mpsc::Sender<InboxMessage>,
}

impl Handle {
    pub(crate) fn ask(&self, ask: Request) -> Result<(), String> {
        (self.page.send(InboxMessage::Request(ask))).map_err(|_| {
            "This conversation has ended; nothing was sent or changed. \
             Start a new conversation to continue."
                .into()
        })
    }
}

/// Single-flight sign-in avoids competing for the loopback port.
#[derive(Default)]
pub(crate) struct SignIn(pub(crate) Mutex<Option<Arc<AtomicBool>>>);
