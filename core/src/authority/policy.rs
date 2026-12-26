//! The capability model: authority as data.
//!
//! A [`Grant<Resolved>`] is typed authority per effect, resolved where it was
//! decoded, a [`GrantStack`] their dynamic composition, and every question
//! over a stack a fold of its layers by `meet`: [`exec`]'s table of rules
//! about programs, [`fs`]'s table per op, [`deputy`]'s overlap of the two.  The model reads no session and
//! renders nothing; it has two consumers, the in-process guard
//! (`crate::authority::guard`) and the OS sandbox (`crate::authority::sandbox`), which cannot
//! disagree about what a stack permits because both ask these folds.

mod deputy;
mod exec;
mod fs;
mod lattice;
mod table;

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod lattice_tests;

pub use crate::authority::grant::value::{Grant, Resolved};
pub use deputy::deputy_prefixes;
pub(crate) use deputy::{refuse_led, replaceable};
#[cfg(any(seccomp, target_os = "macos", all(unix, feature = "test-util")))]
pub(crate) use exec::KernelAllow;
#[cfg(unix)]
pub(crate) use exec::Subject;
#[cfg(target_os = "linux")]
pub(crate) use exec::unsearched;
pub(crate) use exec::{Admitted, ExecDenial, ExecRules, Program, Rule, rules};
pub(crate) use exec::{ExecAllow, ExecDeny, KernelRules, Veto};
pub(crate) use fs::Verdict;
pub use fs::{Baseline, FsOp, LocateError, ReadRegion, Refused, Ungoverned};
pub(crate) use fs::{FsAllow, FsLayer, FsRules, region};
pub(crate) use lattice::Axis;
pub use lattice::{
    EditorVerb, Evidence, Extension, Extent, Flag, Gpu, GrantPath, GrantStack, Join, Meet, Net,
    ShellVerb,
};
pub use table::Withheld;
