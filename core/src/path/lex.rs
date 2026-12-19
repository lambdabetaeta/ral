//! Path operations on spellings without filesystem access. Explicit-rule
//! operations can apply either platform's rules on any host.

mod anchoring;
mod command;
mod eligibility;
mod fold;
mod head;
mod join;
mod name;

pub(in crate::path) use anchoring::{anchor, anchor_on};
#[cfg(any(windows, test))]
pub(crate) use command::is_batch_image;
pub(crate) use command::{WINDOWS_EXEC_EXTENSIONS, names_a_path, names_a_path_for};
pub use eligibility::{AbsolutePathRefusal, RelativeSubpathRefusal};
pub(crate) use eligibility::{classify_subpath, grant_eligibility};
pub(crate) use fold::fold_dots;
pub(in crate::path) use fold::{fold_dots_under, verbatim_joined};
pub use head::is_absolute;
#[cfg(any(windows, test))]
pub(crate) use head::is_volume_guid;
pub(in crate::path) use head::{
    HeadKind, absolute_under, is_bare_root, is_cwd_relative, is_unparsed_head,
    is_working_directory, parse_bytes, windows_head,
};
pub(crate) use head::{has_drive, windows_components};
#[cfg(test)]
pub(in crate::path) use head::{is_network, is_verbatim_drive};
pub(crate) use join::relative_suffix;
pub(in crate::path) use join::{Rerooting, join_relative, join_under};
pub use join::{join_slash, strip_appended_suffix, with_appended_suffix};
pub use name::{
    NotUtf8, basename, descendant, extension, file_name, key_within, relative_key, spelled_parent,
    utf8,
};
pub(in crate::path) use name::{names_a_dir, parent_or_cwd, spelled_names};

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
