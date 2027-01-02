//! [`SocketTransport`] connects the front end to the engine process.

use crate::error::Error;
use crate::fact::ProtocolFailure;

mod front;
pub(super) mod line;
#[cfg(unix)]
mod serve;

pub use front::SocketTransport;
pub use line::Hearing;
#[cfg(unix)]
pub use serve::run_engine;

fn mismatch(front: u32, engine: u32) -> Error {
    let mismatch = ProtocolFailure::VersionMismatch { front, engine };
    Error::new(mismatch)
}
