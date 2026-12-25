use crate::assistant::attend::{Ask, Heard};
use crate::wire::{TenureId, WindowReport};
use exarch::provider::Holdings;
use ral_core::sync::LockExt;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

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

#[derive(Default)]
pub(crate) struct Running(pub(crate) Arc<Mutex<Owner>>);

pub(crate) enum Owner {
    Open(Option<Handle>),
    Closing,
}

impl Default for Owner {
    fn default() -> Self {
        Self::Open(None)
    }
}

impl Owner {
    pub(crate) fn current(&self) -> Option<&Handle> {
        match self {
            Self::Open(handle) => handle.as_ref(),
            Self::Closing => None,
        }
    }

    pub(crate) fn open(&mut self) -> Option<&mut Option<Handle>> {
        match self {
            Self::Open(handle) => Some(handle),
            Self::Closing => None,
        }
    }

    pub(crate) fn owned_by(&self, generation: u64) -> Option<&Handle> {
        self.current().filter(|h| h.generation == generation)
    }
}

/// Only the first close owns shutdown; consume it outside the owner lock.
#[must_use]
pub(crate) struct Close(Option<Handle>);

impl Close {
    pub(crate) fn wait(self) {
        let Some(handle) = self.0 else { return };
        let join = handle.stop();
        let (done, wait) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            let _ = join.join();
            let _ = done.send(());
        });
        let _ = wait.recv_timeout(Duration::from_secs(5));
    }
}

impl Running {
    /// Atomically forbid registration and hand shutdown to the first caller.
    pub(crate) fn begin_close(&self) -> Option<Close> {
        let previous = std::mem::replace(&mut *self.0.lock_ignore_poison(), Owner::Closing);
        match previous {
            Owner::Open(handle) => Some(Close(handle)),
            Owner::Closing => None,
        }
    }
}

/// Generation gates publication; the window's attempt gates incoming messages.
pub(crate) struct Handle {
    pub(crate) generation: u64,
    pub(crate) attempt: String,
    pub(crate) page: mpsc::Sender<Heard>,
    pub(crate) join: JoinHandle<()>,
    /// Ending, restart and close stop it; the worker's start then stands down.
    pub(crate) stop: crate::folder::manifest::Stop,
}

impl Handle {
    pub(crate) fn ask(&self, ask: Ask) -> Result<(), String> {
        (self.page.send(Heard::Ask(ask))).map_err(|_| {
            "This conversation has ended; nothing was sent or changed. \
             Start a new conversation to continue."
                .into()
        })
    }

    /// Winds the worker down without joining it.
    pub(crate) fn end(&self) {
        // A worker that no longer hears is already winding down.
        let _ = self.ask(Ask::End);
        self.stop.stop();
    }

    pub(crate) fn stop(self) -> JoinHandle<()> {
        self.end();
        self.join
    }
}

pub(crate) struct Held {
    /// Kept after worker exit so held report cards remain openable.
    pub(crate) folder: PathBuf,
    pub(crate) report: WindowReport,
}

/// The accounts the window shows, by tenure.
#[derive(Default)]
pub(crate) struct Review(pub(crate) Mutex<BTreeMap<TenureId, Held>>);

/// Single-flight sign-in avoids competing for the loopback port.
#[derive(Default)]
pub(crate) struct SignIn(pub(crate) Mutex<Option<Arc<AtomicBool>>>);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder::manifest::Stop;

    fn handle(generation: u64) -> (Handle, Stop, mpsc::Receiver<Heard>) {
        let stop = Stop::default();
        let (page, heard) = mpsc::channel();
        let handle = Handle {
            generation,
            attempt: "attempt".into(),
            page,
            join: std::thread::spawn(|| {}),
            stop: stop.clone(),
        };
        (handle, stop, heard)
    }

    #[test]
    fn begin_close_hands_shutdown_to_exactly_one_caller() {
        let (registered, stop, heard) = handle(1);
        let running = Running(Arc::new(Mutex::new(Owner::Open(Some(registered)))));

        let close = running
            .begin_close()
            .expect("the first close owns shutdown");
        assert!(running.begin_close().is_none());
        assert!(
            !stop.is_stopped(),
            "stopping waits for the owner of shutdown"
        );
        close.wait();
        assert!(stop.is_stopped());
        assert!(matches!(heard.try_recv(), Ok(Heard::Ask(Ask::End))));
        assert!(running.begin_close().is_none());
    }

    #[test]
    fn closing_an_empty_window_still_forbids_registration() {
        let running = Running::default();
        running.begin_close().expect("the first close").wait();
        assert!(running.0.lock_ignore_poison().open().is_none());
    }

    #[test]
    fn a_generation_owns_the_window_until_it_is_closing() {
        let (registered, _, _heard) = handle(7);
        let mut owner = Owner::Open(Some(registered));
        assert!(owner.owned_by(7).is_some());
        assert!(owner.owned_by(8).is_none());

        owner = Owner::Closing;
        assert!(owner.current().is_none());
        assert!(owner.owned_by(7).is_none());
    }
}
