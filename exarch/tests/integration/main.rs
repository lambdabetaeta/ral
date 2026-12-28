//! exarch's integration tests: what its library hands a host.

#![allow(clippy::disallowed_methods, reason = "test code")]

#[cfg(target_os = "linux")]
mod accounts;
mod credentials;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod model;
mod model_cache;
#[cfg(target_os = "linux")]
mod place;
mod policy;
#[cfg(target_os = "linux")]
mod resume;
#[cfg(target_os = "linux")]
mod scripted_home;
mod socket;
mod starting;
#[cfg(target_os = "linux")]
mod window;

exarch::pre_main_ctor!();
