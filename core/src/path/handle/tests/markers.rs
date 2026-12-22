//! What each authority marker may and may not do, its `pub(crate)`
//! operations included.
//!
//! An operation is *absent* where a call on the handle finds no inherent method of
//! its name and falls through to [`Fallback`]'s, which answers [`Absent`]:
//! inherent methods win wherever their impl applies, so a call typed `Absent`
//! found none, and a call that finds the method stops this module compiling.

use super::super::super::names::EntryName;
use super::super::super::trace::{RealPath, Stat, Trace};
#[cfg(target_os = "linux")]
use super::super::Writing;
use super::super::resolve::{LeafMode, walk, walk_dir};
use super::super::{Dir, Installing, Listing, Located, Reading, Unjudged};
use crate::path::LexicalPath;
use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

/// What a call answers when no method of that name was there.
struct Absent;

/// Every operation the markers withhold, as a method no inherent one shadows.
macro_rules! withheld {
    ($($op:ident($($unit:ty),*))*) => {
        trait Fallback {
            $(fn $op(&self $(, _: $unit)*) -> Absent {
                Absent
            })*
        }
    };
}
withheld! {
    read() stat() read_link() read_dir() leaf_fd() is_local() clone() remove()
    open_dir(()) reopen(()) open_streaming(()) stage(()) create_file(()) create_dir(())
    remove_all(()) rename(()) locate((), ()) target((), ()) open_data((), ()) create_new((), ())
}

impl<T> Fallback for T {}

macro_rules! absent {
    ($handle:ident: $($op:ident($($unit:expr),*))*) => {
        $(let _: Absent = $handle.$op($($unit),*);)*
    };
}

macro_rules! no_write {
    ($handle:ident) => {
        absent!($handle: open_streaming(()) stage(()) open_data((), ()) create_new((), ()));
        absent!($handle: create_file(()) create_dir(()) remove() remove_all(()) rename(()));
    };
}

/// A file and a directory under a fresh root, walked: the unjudged handles
/// the walk returns.
fn walked() -> (tempfile::TempDir, Located, Dir) {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join("sub")).unwrap();
    std::fs::write(tmp.path().join("f"), b"x").unwrap();
    let at = |path: &Path| LexicalPath::absolute(path).expect("a temp path is absolute");
    let located = walk(&at(&tmp.path().join("f")), LeafMode::Follow).unwrap();
    let dir = walk_dir(&at(tmp.path())).unwrap();
    (tmp, located, dir)
}

fn sub() -> EntryName {
    EntryName::parse(OsStr::new("sub")).expect("a name")
}

#[test]
fn an_unjudged_object_offers_its_trace_and_nothing_more() {
    let (_tmp, located, _) = walked();
    let _: &Trace = located.trace();
    let _: &RealPath = located.real();
    absent!(located: read() stat() read_link() leaf_fd() reopen(()) is_local() clone());
    no_write!(located);
}

#[test]
fn an_unjudged_directory_lists_nothing_and_states_nothing() {
    let (_tmp, _, dir) = walked();
    let _: &Trace = dir.trace();
    let _: &RealPath = dir.real();
    absent!(dir: read_dir() stat() open_dir(()) locate((), ()) target((), ()));
    absent!(dir: reopen(()) is_local() clone());
}

#[test]
fn a_read_judged_object_reads_and_states_and_has_no_write_operation() {
    let (_tmp, located, _) = walked();
    let located: Located<Reading> = located.marked();
    let _: io::Result<File> = located.read();
    let _: Option<&Stat> = located.stat();
    let _: io::Result<PathBuf> = located.read_link();
    absent!(located: leaf_fd() reopen(()) is_local());
    no_write!(located);
}

/// A judged directory's children are unjudged: the region judges each on entry.
#[test]
fn a_read_judged_directory_descends_to_an_unjudged_one() {
    let (_tmp, _, dir) = walked();
    let dir: Dir<Reading> = dir.marked();
    let _: io::Result<Listing<'_>> = dir.read_dir();
    let _: io::Result<Dir<Unjudged>> = dir.open_dir(&sub());
    absent!(dir: reopen(()) is_local());
}

/// The sandbox side keeps its authority down a tree, and reads nothing.
#[test]
fn an_installing_object_states_and_reads_nothing() {
    let (_tmp, located, dir) = walked();
    let dir: Dir<Installing> = dir.marked();
    let _: io::Result<Listing<'_>> = dir.read_dir();
    let _: io::Result<Dir<Installing>> = dir.open_dir(&sub());
    absent!(dir: read());
    let located: Located<Installing> = located.marked();
    let _: Option<&Stat> = located.stat();
    absent!(located: read());
    no_write!(located);
}

/// Whether `T` is `AsFd`, as an associated constant, which an inherent
/// `impl` bounded by the trait overrides where the bound holds.
#[cfg(target_os = "linux")]
mod lends {
    use std::marker::PhantomData;
    use std::os::fd::AsFd;

    pub struct Is<T>(pub PhantomData<T>);

    pub trait Not {
        const AS_FD: bool = false;
    }

    impl<T> Not for Is<T> {}

    impl<T: AsFd> Is<T> {
        pub const AS_FD: bool = true;
    }
}

/// The raw handle leaves the type under `Installing` alone: an `O_PATH`
/// directory descriptor opens children, which an unjudged holder may not.
#[cfg(target_os = "linux")]
#[test]
fn only_an_installing_handle_lends_its_descriptor() {
    use lends::{Is, Not as _};
    use std::os::fd::BorrowedFd;
    macro_rules! lends {
        ($t:ty) => {
            std::hint::black_box(Is::<$t>::AS_FD)
        };
    }
    assert!(lends!(Dir<Installing>));
    assert!(!lends!(Dir<Unjudged>));
    assert!(!lends!(Dir<Reading>));
    assert!(!lends!(Dir<Writing>));

    let (_tmp, located, _) = walked();
    let located: Located<Installing> = located.marked();
    let _: Option<BorrowedFd<'_>> = located.leaf_fd();
}
