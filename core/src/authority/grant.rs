//! Written grants and their resolution against the host environment.

pub mod freeze;
pub(crate) mod host;
mod paths;
mod resolve;
pub mod toolchains;
pub mod value;

pub(crate) use paths::Polar;
#[cfg(test)]
pub(crate) use resolve::name_rules;
