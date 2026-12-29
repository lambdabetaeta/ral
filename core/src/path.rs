//! Lexical path resolution and handle-based filesystem traversal.
//!
//! [`Resolver`] anchors paths without filesystem access.
//! [`walk()`] resolves an anchored path through directory handles and records a
//! [`Trace`]. Grants judge that trace; operations use the handles from the walk.
//! `Verdict` and `InstallToken` must be minted by the policy and sandbox
//! modules that own them.

mod abbrev;
mod basedir;
mod canon;
pub mod complete;
mod device;
mod forms;
pub mod git;
mod handle;
mod identity;
mod lex;
mod namespace;
#[cfg(target_os = "linux")]
mod procfs;
#[cfg(unix)]
mod render;
mod resolver;
mod rules;
#[cfg(unix)]
mod shebang;
mod show;
mod site;
pub mod tree;
mod which;

pub use abbrev::{Abbrev, Base, abbreviate_home, expand_typed};
pub(crate) use basedir::resolve_xdg_in;
pub use basedir::{XdgKind, app_dir, settings_trees};
#[cfg(all(test, target_os = "macos"))]
pub(crate) use canon::twins;
pub(crate) use device::is_dos_nul;
pub use forms::{CwdPath, GrantSpelling, LexicalPath, NotACwd};
#[cfg(any(target_os = "linux", windows))]
pub(crate) use handle::Installing;
#[cfg(windows)]
pub(crate) use handle::current_process_owner;
#[cfg(any(test, feature = "test-util"))]
pub(crate) use handle::steps_taken;
pub(crate) use handle::{
    Access, DirFailureTrace, ObjectStat, StagedWrite, Streamed, Streaming, dangling, failure_trace,
    io_failure, is_loop, sync_dir, sync_dir_chain, unsynced, walk_dir_made, walk_dir_made_synced,
};
pub use handle::{
    Authority, Dir, DirEntry, EntryName, Excluded, ExclusionEvidence, Handle, Kind, LeafMode,
    Listing, Located, NotAnEntryName, ObjectId, Op, Reading, RealPath, RootName, ScopedDir, Stat,
    Step, Trace, Unjudged, Visibility, Vouched, Walked, Writing, exists, kind_of, open_discard,
    walk, walk_dir, walk_lenient,
};
#[cfg(target_os = "linux")]
pub(crate) use handle::{Standing, chmod_by, mutable_by, standing};
#[cfg(unix)]
pub(crate) use handle::{Vetted, walk_with};
#[cfg(all(windows, test))]
pub(crate) use handle::{local_name, loop_trace};
pub use identity::MatchedBy;
#[cfg(windows)]
pub(crate) use identity::windows_collision_key;
pub(crate) use identity::{Depth, Subject, command_name_key};
#[cfg(test)]
pub(crate) use lex::fold_dots;
pub use lex::{
    AbsolutePathRefusal, NotUtf8, RelativeSubpathRefusal, basename, extension, file_name,
    is_absolute, join_slash, spelled_parent, utf8, with_appended_suffix,
};
pub(crate) use lex::{
    classify_subpath, grant_eligibility, has_drive, names_a_path, names_a_path_for,
    relative_suffix, windows_components,
};
#[cfg(windows)]
pub(crate) use lex::{is_batch_image, is_volume_guid};
pub use namespace::{EnginePath, RemotePath};
#[cfg(target_os = "linux")]
pub(crate) use procfs::proc_fd_path;
#[cfg(unix)]
pub(crate) use render::render_real;
#[cfg(target_os = "macos")]
pub(crate) use render::rendered_ancestors;
#[cfg(unix)]
pub(crate) use render::{Object, Rendered, pinned_dirs, render_excluded, render_objects};
pub use resolver::{Resolver, spelled, whereabouts};
pub use rules::PathRules;
pub use show::{shown, to_text};
#[cfg(target_os = "linux")]
pub(crate) use which::locate_in;
#[cfg(windows)]
pub(crate) use which::with_exec_extensions;
pub(crate) use which::{Candidate, WalkFailure, search};
pub use which::{locate, path_dirs, path_entries};
