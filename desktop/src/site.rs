include!("../../lint/site.rs");

#[derive(Clone, Copy)]
pub(crate) enum Silent {
    /// Real host environment, without an overlay; territory is walked and judged afterwards.
    HostTerritory,
    /// Host change bookkeeping: listings and link targets only, never file bytes.
    FolderManifest,
    /// Diff review: a shared text file's bytes, read on the host for the user's change report,
    /// only for a product that reviews diffs.
    DiffReview,
    /// Host provenance mark before opening a guest-written file; its bytes stay untouched.
    #[cfg(windows)]
    MarkOfTheWeb,
    /// The user's report button: no-follow walk and kind check, without reading file bytes.
    #[cfg(any(
        target_os = "macos",
        windows,
        all(target_os = "linux", not(target_env = "musl"), feature = "linux-gui")
    ))]
    ReviewTarget,
}

impl Site for Silent {}
