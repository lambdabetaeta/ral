//! [`walk`] resolves spellings through directory handles and records a
//! [`Trace`]. Operations use the retained handles under the appropriate
//! [`Authority`] marker.

mod error;
mod exclusion;
mod names;
mod object;
mod trace;

#[cfg(all(windows, test))]
pub(crate) use error::loop_trace;
pub(crate) use error::{DirFailureTrace, dangling, failure_trace, io_failure, is_loop, unsynced};
pub use exclusion::{Excluded, ExclusionEvidence, Walked};
pub use names::{EntryName, NotAnEntryName, RootName};
#[cfg(any(target_os = "linux", windows))]
pub(crate) use object::Installing;
#[cfg(windows)]
pub(crate) use object::current_process_owner;
#[cfg(all(windows, test))]
pub(crate) use object::local_name;
#[cfg(any(test, feature = "test-util"))]
pub(crate) use object::steps_taken;
pub(crate) use object::{
    Access, Listed, StagedWrite, Streamed, Streaming, sync_dir, sync_dir_chain, walk_dir_made,
    walk_dir_made_synced,
};
pub use object::{
    Authority, Dir, DirEntry, Handle, LeafMode, Listing, Located, Op, Reading, ScopedDir, Unjudged,
    Visibility, Vouched, Writing, exists, kind_of, open_discard, walk, walk_dir, walk_lenient,
};
#[cfg(target_os = "linux")]
pub(crate) use object::{Standing, chmod_by, mutable_by, standing};
#[cfg(unix)]
pub(crate) use object::{Vetted, walk_with};
pub(crate) use trace::ObjectStat;
pub use trace::{Kind, ObjectId, RealPath, Stat, Step, Trace};
