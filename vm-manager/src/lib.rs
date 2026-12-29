//! Only real machines are constructed; unavailable backends or media yield refusals.
//! Machines boot with no folder; every folder arrives through `Machine::mount`, and all product
//! policy stays above this crate. Boot returns the machine and its accepted control connection together.

mod dial;
mod error;
#[cfg(any(test, target_os = "macos", windows))]
mod lifecycle;
mod machine;
pub mod media;
#[cfg(any(windows, test))]
mod openvmm;
#[cfg(any(test, target_os = "macos", windows))]
mod shares;
mod site;
mod spec;
#[cfg(target_os = "macos")]
pub mod vz;

pub use dial::{DialBackend, DialError};
pub use error::{
    Error, ErrorDisplay, FileOp, GuestConsole, HostFile, MachineFiles, PowerEvent, Spelling,
};
pub use guest_abi::mounts::{FolderName, Survivors};
pub use machine::{
    Booted, Hypervisor, MAX_FOLDERS, Machine, MountError, Socket, StopEvidence, TunnelHandler,
    UnmountError, WithdrawalProof,
};
pub use media::RootfsFlavor;
pub use spec::{BootArtifact, Resources, SIZE, Share};

/// Lazy so a refused backend never inflates media.
pub type BootMedia = Box<dyn FnOnce() -> Result<BootArtifact, Error>>;

/// The hypervisor this host would boot with.
enum Backend {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    Vz,
    #[cfg(windows)]
    OpenVmm(std::path::PathBuf),
}

impl Backend {
    /// Asks the platform and its entitlement; reads no media.
    fn here() -> Result<Self, Error> {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        return if vz::entitled() {
            Ok(Self::Vz)
        } else {
            Err(Error::Unentitled)
        };
        #[cfg(windows)]
        return openvmm::available().map(Self::OpenVmm);
        #[cfg(not(any(windows, all(target_os = "macos", target_arch = "aarch64"))))]
        Err(Error::NoBackend)
    }

    fn machine(self, artifact: BootArtifact, sessions: std::path::PathBuf) -> Box<dyn Hypervisor> {
        // Paired, so that where `Backend` is empty the artifact and folder are still consumed.
        match (self, artifact, sessions) {
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            (Self::Vz, artifact, sessions) => Box::new(vz::Vz::new(artifact, sessions)),
            #[cfg(windows)]
            (Self::OpenVmm(vmm), artifact, sessions) => {
                Box::new(openvmm::OpenVmm::new(artifact, vmm, sessions))
            }
        }
    }
}

/// Whether this host could boot `flavor` from the media found for `exe`: the backend, its
/// entitlement and the media's presence, never inflating or hashing it.
///
/// # Errors
/// Returns the platform, entitlement or missing-media refusal.
pub fn available(exe: &std::path::Path, flavor: RootfsFlavor) -> Result<(), Error> {
    Backend::here()?;
    media::locate(exe, flavor).map(drop)
}

/// # Errors
/// Returns the platform, entitlement or boot-file refusal.
pub fn direct(
    artifact: BootArtifact,
    sessions: std::path::PathBuf,
) -> Result<Box<dyn Hypervisor>, Error> {
    detect(Box::new(|| Ok(artifact)), sessions)
}

/// `sessions` holds each machine's disk and sockets: a folder of the user's alone, short on
/// Windows (`AF_UNIX`).
///
/// # Errors
/// Returns the platform, entitlement or media refusal.
pub fn detect(
    media: BootMedia,
    sessions: std::path::PathBuf,
) -> Result<Box<dyn Hypervisor>, Error> {
    let backend = Backend::here()?;
    Ok(backend.machine(media()?.resolve()?, sessions))
}

#[cfg(test)]
#[cfg(not(any(windows, all(target_os = "macos", target_arch = "aarch64"))))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    #[test]
    fn without_a_backend_nothing_is_available() {
        assert!(matches!(
            available(std::path::Path::new("/nonexistent"), RootfsFlavor::Dev),
            Err(Error::NoBackend)
        ));
    }

    #[test]
    fn without_a_backend_detect_does_not_ready_media() {
        assert!(matches!(
            detect(
                Box::new(|| panic!("a platform without a backend needs no media")),
                std::path::PathBuf::new()
            ),
            Err(Error::NoBackend)
        ));
    }
}
