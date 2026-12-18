//! The runtime ABI shared by the host, guest PID 1, engine, synod and build-tools.
//! Changes to `boot`, `codec`, `init`, `layout`, `packet`, `mounts`, `ports::FACTORY`,
//! `ports::INIT` or `ports::MOUNTS` bump `boot::CONTRACT`.

pub mod boot;
pub mod codec;
pub mod init;
pub mod layout;
pub mod link;
pub mod mounts;
pub mod packet;
pub mod ports;
