//! The runtime ABI shared by the host, guest PID 1, engine, synod and build-tools.
//! Changes to `boot`, `codec`, `init`, `layout`, `packet`, `mounts`, or a vsock port in `ports`
//! other than `CONTROL` bump `boot::CONTRACT`.

pub mod boot;
pub mod codec;
pub mod init;
pub mod layout;
pub mod mounts;
pub mod packet;
pub mod ports;
