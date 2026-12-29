//! Windows shares its console with children; only its modes need restoring.

use std::io;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, OwnedHandle};
use std::sync::Arc;

use windows_sys::Win32::System::Console::{
    GetConsoleMode, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetConsoleMode,
};

use crate::io::terminal::ControllingTerminal;
use crate::process::{LeaderGroup, Pgid};

#[derive(Debug)]
pub(super) struct Saved {
    modes: [Option<ConsoleMode>; 3],
}

#[derive(Debug)]
struct ConsoleMode {
    handle: OwnedHandle,
    mode: u32,
}

impl ConsoleMode {
    fn of(handle: OwnedHandle) -> Option<Self> {
        let mut mode = 0;
        (unsafe { GetConsoleMode(handle.as_raw_handle(), &raw mut mode) } != 0)
            .then_some(Self { handle, mode })
    }

    fn standard(id: u32) -> Option<Self> {
        let raw = unsafe { GetStdHandle(id) };
        if raw.is_null() || raw == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return None;
        }
        // Retain the same console object even if a standard handle is replaced.
        let handle = unsafe { BorrowedHandle::borrow_raw(raw) }
            .try_clone_to_owned()
            .ok()?;
        Self::of(handle)
    }
}

impl Saved {
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the Unix capture keeps the terminal"
    )]
    pub(super) fn capture(terminal: Arc<ControllingTerminal>) -> Self {
        let input = terminal.input.try_clone().ok();
        Self {
            modes: [
                input.and_then(|file| ConsoleMode::of(file.into())),
                ConsoleMode::standard(STD_OUTPUT_HANDLE),
                ConsoleMode::standard(STD_ERROR_HANDLE),
            ],
        }
    }

    #[expect(
        clippy::unnecessary_wraps,
        clippy::unused_self,
        reason = "a shared console has no handoff to refuse"
    )]
    pub(super) fn hand_over(&self, _leader: LeaderGroup<'_>) -> io::Result<()> {
        Ok(())
    }

    pub(super) const fn lent(self, _group: Pgid) -> Self {
        self
    }
}

impl Drop for Saved {
    fn drop(&mut self) {
        for saved in self.modes.iter().flatten() {
            if unsafe { SetConsoleMode(saved.handle.as_raw_handle(), saved.mode) } == 0 {
                crate::dbg_trace!(
                    "fg",
                    "release: SetConsoleMode failed: {}",
                    std::io::Error::last_os_error()
                );
            }
        }
    }
}
