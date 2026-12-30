//! Crash cuts for the subprocess harness. A production build has the points, and
//! its cuts do nothing.

#[cfg(any(test, feature = "test-util"))]
mod harness;
#[cfg(all(test, unix))]
pub(crate) use harness::{AT, POWER_LOSS, RELEASE, SIDECAR, WAIT, control, validate};
#[cfg(any(test, feature = "test-util"))]
pub(crate) use harness::{certified, hit};

#[cfg(not(any(test, feature = "test-util")))]
#[inline]
pub(crate) fn hit(_: Point) {}

/// The line `commit`, ending at byte `end`, is now durable.
#[cfg(not(any(test, feature = "test-util")))]
#[inline]
pub(crate) fn certified(_: &ral_core::own::OwnDir, _commit: u64, _end: u64) {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::AsRefStr, strum::EnumString)]
#[repr(u8)]
pub(crate) enum Point {
    #[strum(serialize = "found.staged")]
    StartStaged = 1,
    #[strum(serialize = "found.published")]
    StartPublished,
    #[strum(serialize = "scratch.bound")]
    ScratchBound,
    #[strum(serialize = "act.committed")]
    ActCommitted,
    #[strum(serialize = "take.committed")]
    ItemsTaken,
    #[strum(serialize = "dispatch.synced")]
    DispatchSynced,
    #[strum(serialize = "batch.result_1")]
    BatchResult1,
    #[strum(serialize = "batch.call_2_started")]
    BatchCall2Started,
    #[strum(serialize = "birth.committed")]
    BirthCommitted,
    #[strum(serialize = "birth.bound")]
    BirthBound,
    #[strum(serialize = "post.written")]
    PostWritten,
    #[strum(serialize = "post.committed")]
    PostCommitted,
    #[strum(serialize = "dismiss.committed")]
    DismissCommitted,
    #[strum(serialize = "report.committed")]
    ReportCommitted,
    #[strum(serialize = "close.committed")]
    CloseCommitted,
    #[strum(serialize = "root.cut")]
    RootCut,
    #[strum(serialize = "clear.committed")]
    ClearCommitted,
    #[strum(serialize = "rebind.committed")]
    RebindCommitted,
    #[strum(serialize = "folders.asked")]
    FoldersAsked,
    #[strum(serialize = "folders.changed")]
    FoldersChanged,
    #[strum(serialize = "fire.committed")]
    FireCommitted,
    #[strum(serialize = "resume.truncated")]
    ResumeTruncated,
    #[strum(serialize = "resume.synced")]
    ResumeSynced,
    #[strum(serialize = "scratch.retired")]
    ScratchRetired,
    #[strum(serialize = "scratch.made")]
    ScratchMade,
}
