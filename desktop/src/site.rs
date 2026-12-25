include!("../../lint/site.rs");

#[derive(Clone, Copy)]
pub(crate) enum Silent {
    /// Real host environment, without an overlay; territory is walked and judged afterwards.
    HostTerritory,
}

impl Site for Silent {}
