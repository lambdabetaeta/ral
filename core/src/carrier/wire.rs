//! [`WireTransport`] connects the front end to the engine process.

mod front;
pub(super) mod line;
#[cfg(unix)]
mod serve;

pub use front::WireTransport;
#[cfg(unix)]
pub use serve::run_engine;
