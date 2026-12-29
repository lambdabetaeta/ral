//! Windows `AppContainer` confinement. Profiles isolate named objects by
//! filesystem projection; each launch receives its own capability set.

#[cfg(windows)]
pub(crate) mod appcontainer;
#[cfg(windows)]
pub(crate) mod dacl;
#[cfg(windows)]
mod local;
#[cfg(windows)]
pub(crate) mod session;

// What is to take the place of the above; so far only its tests use it.
#[cfg(all(windows, test))]
mod environment;
#[cfg(all(windows, test))]
mod hold;
#[cfg(test)]
mod policy;
#[cfg(all(windows, test))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
