pub const CONTROL: u32 = 1729;
pub const NET: u32 = 1730;
pub const FACTORY: u32 = 1731;
pub const INIT: u32 = 1732;
pub const MOUNTS: u32 = 1733;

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
