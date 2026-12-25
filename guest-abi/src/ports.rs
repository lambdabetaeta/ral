use std::net::{Ipv4Addr, SocketAddrV4};

pub const CONTROL: u32 = 1729;
/// Each connection to it is one tunnel to the host's proxy.
pub const NET: u32 = 1730;
pub const FACTORY: u32 = 1731;
pub const INIT: u32 = 1732;
pub const MOUNTS: u32 = 1733;

/// Where a guest's programs find the proxy: PID 1 listens, and dials [`NET`] for each connection.
pub const PROXY: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 3128);

/// The most tunnels PID 1 carries at once; further connections wait.
pub const TUNNELS: usize = 32;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn every_port_is_distinct() {
        let ports = [CONTROL, NET, FACTORY, INIT, MOUNTS];
        assert_eq!(
            ports.iter().collect::<BTreeSet<_>>().len(),
            ports.len(),
            "{ports:?}"
        );
    }
}
