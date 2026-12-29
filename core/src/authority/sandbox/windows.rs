//! Windows 11's sandbox by path. Each launch hands Windows a list of places, and
//! ral holds what the list names where it is until the launch's last program has
//! ended.

#[cfg(windows)]
mod confine;
#[cfg(windows)]
mod hold;
/// No call of Windows', so that every system's tests judge it.
mod policy;
#[cfg(all(windows, test))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;

#[cfg(windows)]
pub(super) use confine::confine;
