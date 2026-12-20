//! Typed sites for the user's own filesystem authority.

use crate::site::Site;

/// Sites that raise no card.
#[derive(Clone, Copy)]
pub(super) enum Silent {
    /// Read program files, user configuration or user-supplied names outside
    /// grant enforcement and read cards.
    Read,
    /// List only entries whose native names are Unicode.
    ListEntryName,
    /// Write program files or layout directories, create user-named files,
    /// or write user-named directories outside grants and write cards.
    Write,
}

impl Site for Silent {}
