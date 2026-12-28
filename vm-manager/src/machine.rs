use guest_abi::mounts::{FolderName, Survivors};

use crate::dial::DialError;
use crate::error::{Error, GuestConsole};
use crate::spec::Share;

/// The most folders a machine shares at once; VZ boots one slot device for each.
pub const MAX_FOLDERS: usize = 8;

/// Takes each stream that a guest opens to `ports::NET`, from its boot to its end. It must not block.
pub type TunnelHandler = Box<dyn Fn(Socket) + Send + Sync>;

pub trait Hypervisor: Sync {
    /// # Errors
    /// Returns the backend's boot refusal.
    fn boot(&self, tunnels: TunnelHandler) -> Result<Booted, Error>;
}

#[cfg(unix)]
pub type Socket = std::os::fd::OwnedFd;

#[cfg(windows)]
pub type Socket = std::os::windows::io::OwnedSocket;

pub struct Booted {
    pub machine: Box<dyn Machine>,
    /// The host end of the control connection, on which the first engine speaks.
    pub control: Socket,
}

/// How an ended machine was seen to stop; only affirmative evidence is `Confirmed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopEvidence {
    Confirmed,
    Unconfirmed { why: String },
}

/// What a successful withdrawal proves; Synod words it, never more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WithdrawalProof {
    /// The hypervisor removed the device: nothing in the machine, its kernel included, reaches the folder.
    Removed,
    /// No guest process holds the folder and a fresh mount reaches nothing; the hypervisor gives no
    /// evidence about handles the guest kernel already holds. A `Confirmed` stop completes it.
    Vacated,
}

/// Why [`Machine::mount`] shared nothing.
#[derive(Debug, Clone)]
pub enum MountError {
    /// Nothing changed.
    Refused(Error),
    /// The change could not be confirmed; the machine has been ended and refuses every later call.
    Ended { why: String, stop: StopEvidence },
}

/// Why [`Machine::unmount`] withdrew nothing.
#[derive(Debug, Clone)]
pub enum UnmountError {
    /// Nothing changed.
    Refused(Error),
    /// Under `Survivors::Spare` only: these processes may hold the folder; nothing changed.
    Busy(String),
    /// The change could not be confirmed; the machine has been ended and refuses every later call.
    Ended { why: String, stop: StopEvidence },
}

pub trait Machine: Send {
    /// # Errors
    /// Returns the typed failure from connecting to the guest's factory port.
    fn dial_engine(&self) -> Result<Socket, DialError>;

    /// # Errors
    /// Returns the backend's typed dial failure.
    fn connect_guest(&self, port: u32) -> Result<Socket, DialError>;

    fn console(&self) -> GuestConsole;

    /// Exposes `share` on the host, then mounts it in the guest at `/work/<name>`.
    /// # Errors
    /// Returns the refusal, or the end of the machine if the change could not be confirmed.
    fn mount(&mut self, name: &FolderName, share: &Share) -> Result<(), MountError>;

    /// Certifies the guest's unmount of `/work/<name>`, then withdraws it on the host.
    /// # Errors
    /// Returns the refusal, the survivors, or the end of the machine if the change could not be
    /// confirmed.
    fn unmount(
        &mut self,
        name: &FolderName,
        survivors: Survivors,
    ) -> Result<WithdrawalProof, UnmountError>;

    /// # Errors
    /// Returns [`Error`] if the machine did not stop cleanly.
    fn shutdown(self: Box<Self>) -> Result<(), Error>;
}

/// How long a stop waits to hand guest init `Request::Halt` before the hypervisor's own stop.
#[cfg(any(target_os = "macos", windows))]
pub(crate) const HALT_DIAL_PATIENCE: std::time::Duration = std::time::Duration::from_secs(1);

/// Best-effort one-way `Request::Halt` to guest PID 1; `stop_within` enforces the stop deadline.
#[cfg(any(target_os = "macos", windows))]
pub(crate) fn send_halt(mut connection: impl crate::shares::Timed) {
    let _ = connection.set_timeouts(Some(HALT_DIAL_PATIENCE));
    let _ = guest_abi::init::write_request(&mut connection, &guest_abi::init::Request::Halt);
}
