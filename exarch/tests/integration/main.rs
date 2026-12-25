//! exarch's integration tests: what its library hands a host.

#![allow(clippy::disallowed_methods, reason = "test code")]

mod credentials;
#[cfg(target_os = "linux")]
mod draft;
mod model_cache;
#[cfg(target_os = "linux")]
mod place;
mod policy;
#[cfg(target_os = "linux")]
mod window;
mod wire;

exarch::pre_main_ctor!();
