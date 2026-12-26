//! Written grants and their resolution against the host environment.

pub mod freeze;
pub(crate) mod host;
mod paths;
mod resolve;
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod rewritable_tests;
pub mod toolchains;
pub mod value;

pub(crate) use paths::Polar;
#[cfg(test)]
pub(crate) use resolve::name_rules;
