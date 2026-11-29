//! The runtime ABI shared by the host, guest PID 1, engine, synod and build-tools.
//! Changes to `boot`, `layout`, `packet`, `mounts`, `ports::FACTORY` or `ports::MOUNTS` bump
//! `boot::CONTRACT`.

pub mod boot;
pub mod layout;
pub mod link;
pub mod mounts;
pub mod packet;
pub mod ports;
