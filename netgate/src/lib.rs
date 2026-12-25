//! The guest's only way out is a `CONNECT` proxy on the host, given one stream for each connection.
//! Exact public DNS names on port 443 are admitted; tunnel bytes stay opaque.

pub mod connect;
mod gate;
mod judge;
mod ledger;
mod refusal;
mod site;
pub(crate) mod vet;

pub use gate::Gate;
pub use judge::Config;
pub use ledger::{AuditLog, LEDGER};
pub use vet::{Dialer, System};

#[cfg(feature = "test-util")]
pub use judge::refusal;
