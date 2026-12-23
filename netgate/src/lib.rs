//! A CONNECT proxy: a guest's only network endpoint, and a command's.
//! Exact public DNS names on port 443 are admitted; tunnel bytes stay opaque.

pub mod connect;
pub(crate) mod device;
mod judge;
mod ledger;
pub(crate) mod pipe;
mod refusal;
#[cfg(target_os = "linux")]
mod route;
mod site;
pub(crate) mod stack;
pub(crate) mod vet;

pub use judge::Config;
pub use ledger::{AuditLog, LEDGER};
#[cfg(target_os = "linux")]
pub use route::CommandGate;
pub use stack::Session;
pub use vet::{Dialer, System};

#[cfg(feature = "test-util")]
pub use device::{TunDevice, spawn as spawn_device};
#[cfg(feature = "test-util")]
pub use stack::refusal;

/// # Errors
/// Reports wire cloning or thread startup failure; the wire uses `guest_abi::packet` framing.
pub fn run(
    wire: ral_core::protocol::channel::WireStream,
    hosts: ral_core::egress::Hosts,
    config: Config,
) -> std::io::Result<Session> {
    stack::run(wire, hosts, config)
}
