//! The lock poison policies' sites: see `lint/site.rs`.

use crate::site::Site;

/// Sites that raise no card.
#[derive(Clone, Copy)]
pub(super) enum Silent {
    /// Recover an in-process guard from poison.
    IgnorePoison,
    /// Refuse a poisoned in-process guard whose invariant may be broken.
    KeepPoison,
}

impl Site for Silent {}
