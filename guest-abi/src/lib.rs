//! The runtime ABI shared by the host, guest PID 1, engine, synod and build-tools.
//! Changes to `boot`, `codec`, `init`, `layout`, `packet`, `mounts`, the frames of `tunnel`, or a
//! vsock port in `ports` other than `CONTROL` bump `boot::CONTRACT`.

pub mod boot;
pub mod codec;
pub mod egress;
pub mod init;
pub mod layout;
pub mod mounts;
pub mod packet;
pub mod ports;
#[cfg(any(test, feature = "test-util"))]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub mod relay;
pub mod tunnel;
