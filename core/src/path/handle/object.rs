//! Held handles and the sealed authority that permits their use.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::error::unsynced_error;
use super::exclusion::ExclusionEvidence;
use super::names::{EntryName, RootName};
use super::trace::{Kind, ObjectId, ObjectStat, RealPath, Stat, Step, Trace};
use crate::authority::policy::{FsOp, Verdict};
use crate::path::LexicalPath;

mod directory;
mod read;
mod write;

#[path = "resolve.rs"]
pub(super) mod resolve;

pub use read::open_discard;
pub use resolve::{LeafMode, exists, kind_of, walk, walk_dir, walk_lenient};
#[cfg(target_os = "linux")]
pub(crate) use resolve::{Standing, standing};
#[cfg(unix)]
pub(crate) use resolve::{Vetted, walk_with};
pub(crate) use resolve::{walk_dir_made, walk_dir_made_synced};
pub(crate) use write::{Access, Streaming};
pub use write::{ScopedDir, Visibility};

#[cfg(unix)]
#[path = "unix.rs"]
mod unix;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod linux;
#[cfg(target_os = "linux")]
use linux as host;

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod macos;
#[cfg(target_os = "macos")]
use macos as host;

#[cfg(windows)]
#[path = "windows.rs"]
mod windows;
#[cfg(windows)]
use windows as host;

#[cfg(windows)]
pub(crate) use host::local_name;
#[cfg(target_os = "linux")]
pub(crate) use host::{chmod_by, mutable_by};

/// Sync the held directory, never its spelling.
pub(crate) fn sync_dir<A: Authority>(dir: &Dir<A>) -> io::Result<()> {
    host::sync_dir(&dir.node.directory.file)
}

/// Sync writable held directories, including an XDG cache winner, stopping at
/// the first nonwritable ancestor. A nonwritable leaf is skipped, not a boundary:
/// its writable parent may still owe persistence of the leaf's entry.
pub(crate) fn sync_dir_chain<A: Authority>(dir: &Dir<A>) -> io::Result<()> {
    #[cfg(windows)]
    {
        host::sync_dir(&dir.node.directory.file).map_err(|e| unsynced_error(e, dir.real().clone()))
    }
    #[cfg(unix)]
    {
        let mut node = Some(&dir.node);
        let mut hops = 0;
        while let Some(ancestor) = node {
            let failed = |e| unsynced_error(e, above(dir.real(), hops));
            if unix::effective_write_access(&ancestor.directory.file).map_err(failed)? {
                host::sync_dir(&ancestor.directory.file).map_err(failed)?;
            } else if hops > 0 {
                break;
            }
            hops += 1;
            node = ancestor.above.as_ref();
        }
        Ok(())
    }
}

/// The position `hops` held directories above `real`: one node per name of
/// the trace, so the walk's chain and `real`'s ancestry climb together.
#[cfg(unix)]
fn above(real: &RealPath, hops: usize) -> RealPath {
    std::iter::once(real.clone())
        .chain(real.ancestors_within(&RealPath::universal()))
        .nth(hops)
        .unwrap_or_else(RealPath::universal)
}

#[cfg(unix)]
pub(super) fn current_path(file: &File) -> io::Result<PathBuf> {
    host::current_path(file)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
#[path = "tests.rs"]
mod tests;

#[cfg(any(test, feature = "test-util"))]
thread_local! {
    /// How many roots and components the walks on this thread have opened.
    static STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many roots and components the walks on this thread have opened.
#[cfg(any(test, feature = "test-util"))]
pub(crate) fn steps_taken() -> usize {
    STEPS.with(std::cell::Cell::get)
}

/// One open a walk makes, counted under test.
fn counted() {
    #[cfg(any(test, feature = "test-util"))]
    STEPS.with(|taken| taken.set(taken.get() + 1));
}

/// [`host::step`], counted under test.
fn step_into(parent: &OpenDirectory, name: &EntryName, sharing: Sharing) -> io::Result<Child> {
    counted();
    host::step(parent, name, sharing)
}

mod private {
    pub trait Sealed {}
}

/// Who vouched for a held handle, and so what may be done through it.
///
/// [`Unjudged`]: nobody, what the walk returns.  [`Reading`] and [`Writing`]:
/// an fs judgment, made by [`Handle::judged`] against a [`Verdict`], whose
/// field is private to `authority/policy/fs.rs`.  [`Installing`]: the OS
/// sandbox side, at a position it is installing rules at; made by the two
/// `RealPath::open_*_nofollow` against an `InstallToken`, whose field is
/// private to `sandbox.rs`.  Each bound refines the last: [`Vouched`] stats,
/// lists and descends, [`Op`] also reads bytes, and `Writing` alone writes.
/// Sealed.
pub trait Authority: private::Sealed {}

/// Nobody has vouched: what the walk returns.
pub enum Unjudged {}

/// The grant stack vouched for reading.
pub enum Reading {}

/// The grant stack vouched for writing (which includes reading).
pub enum Writing {}

/// The OS sandbox side holds it, at a position it is installing rules at.
pub(crate) enum Installing {}

impl private::Sealed for Unjudged {}
impl private::Sealed for Reading {}
impl private::Sealed for Writing {}
impl private::Sealed for Installing {}

impl Authority for Unjudged {}
impl Authority for Reading {}
impl Authority for Writing {}
impl Authority for Installing {}

/// Vouched for metadata, listing, and descent: by an fs judgment or by the
/// sandbox installer.
///
/// `Child` is what a descent is marked: the sandbox side keeps its authority,
/// since it has no judge to ask again and renders a denied tree too; a judged
/// directory's children are [`Unjudged`], and the caller judges each on entry.
pub trait Vouched: Authority {
    type Child: Authority;
}

impl Vouched for Reading {
    type Child = Unjudged;
}
impl Vouched for Writing {
    type Child = Unjudged;
}
impl Vouched for Installing {
    type Child = Self;
}

/// The two fs ops as types, so a judgment's op is in the handle's type;
/// `FS` is the runtime value the fold uses.
///
/// Every `Op` permits reading bytes. Sealed.
pub trait Op: Vouched {
    const FS: FsOp;
}

impl Op for Reading {
    const FS: FsOp = FsOp::Read;
}
impl Op for Writing {
    const FS: FsOp = FsOp::Write;
}

/// Confines authority minting so even submodules of `object` cannot fabricate
/// an elevated marker without the matching proof token or parent marker.
mod marker {
    use std::marker::PhantomData;

    #[cfg(any(target_os = "linux", windows))]
    use super::Installing;
    use super::{Authority, Op, Unjudged, Verdict, Vouched};
    #[cfg(any(target_os = "linux", windows))]
    use crate::authority::sandbox::InstallToken;

    pub(super) struct AuthorityMarker<A: Authority>(PhantomData<A>);

    impl AuthorityMarker<Unjudged> {
        pub(super) const fn unjudged() -> Self {
            Self(PhantomData)
        }
    }

    impl<O: Op> AuthorityMarker<O> {
        pub(super) const fn judged(_: Verdict<O>) -> Self {
            Self(PhantomData)
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    impl AuthorityMarker<Installing> {
        pub(super) const fn installing(_: &InstallToken) -> Self {
            Self(PhantomData)
        }
    }

    impl<A: Vouched> AuthorityMarker<A> {
        pub(super) const fn child(_: &Self) -> AuthorityMarker<A::Child> {
            AuthorityMarker(PhantomData)
        }
    }

    #[cfg(test)]
    pub(super) const fn for_test<A: Authority>() -> AuthorityMarker<A> {
        AuthorityMarker(PhantomData)
    }
}

use marker::AuthorityMarker;

/// An unjudged [`Located`] or [`Dir`] returned by a walk. Sealed.
pub trait Handle: private::Sealed + Sized {
    /// This handle under the marker `B`.
    type As<B: Authority>;

    /// `rp` walked to a handle of this kind: the object it names, its leaf
    /// followed, or the directory, entered.
    ///
    /// # Errors
    /// The walk's.
    fn walk(rp: &LexicalPath) -> io::Result<Self>;

    fn trace(&self) -> &Trace;

    /// Whether the object is a process's memory: a procfs `mem`.
    fn is_process_memory(&self) -> bool {
        false
    }

    /// Applies the authority granted by the filesystem verdict.
    fn judged<O: Op>(self, _: Verdict<O>) -> Self::As<O>;
}

impl private::Sealed for Located {}
impl private::Sealed for Dir {}

impl Handle for Located {
    type As<B: Authority> = Located<B>;

    fn walk(rp: &LexicalPath) -> io::Result<Self> {
        walk(rp, LeafMode::Follow)
    }

    fn trace(&self) -> &Trace {
        &self.trace
    }

    #[cfg(target_os = "linux")]
    fn is_process_memory(&self) -> bool {
        self.entry() == "mem" && self.handle().is_some_and(host::on_procfs)
    }

    fn judged<O: Op>(self, verdict: Verdict<O>) -> Located<O> {
        self.with_marker(AuthorityMarker::judged(verdict))
    }
}

impl Handle for Dir {
    type As<B: Authority> = Dir<B>;

    fn walk(rp: &LexicalPath) -> io::Result<Self> {
        walk_dir(rp)
    }

    fn trace(&self) -> &Trace {
        &self.trace
    }

    fn judged<O: Op>(self, verdict: Verdict<O>) -> Dir<O> {
        self.with_marker(AuthorityMarker::judged(verdict))
    }
}

/// How a child is opened where a host shares by handle: a directory step
/// holds the directory itself in place (Windows: `FILE_TRAVERSE` without
/// delete sharing), a leaf step blocks no one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sharing {
    Directory,
    Leaf,
}

/// The shared handle and host data for a walk step. The walker also uses this
/// for an opened symlink while reading its target.
struct OpenDirectory {
    file: Arc<File>,
    #[cfg_attr(
        unix,
        expect(
            dead_code,
            reason = "read by Windows' step, which checks a child against its directory"
        )
    )]
    info: host::DirInfo,
}

/// A held directory and its shared parent. `above` is `None` at a root.
struct Node {
    directory: OpenDirectory,
    above: Option<Arc<Self>>,
}

impl Node {
    /// The directory this one is in; a root is its own, as `/..` says.
    fn container(self: &Arc<Self>) -> &Arc<Self> {
        self.above.as_ref().unwrap_or(self)
    }
}

/// What [`host::step`] returns: the handle opened, what it is, and the
/// host's record of it, which it keeps if it is a directory.  `handle` is
/// `None` only where the host will not hold the leaf: macOS, for a leaf the
/// user cannot open or a special file — a FIFO, a socket, a device — since
/// holding one is opening it.  It is then [`Leaf::Stated`]: a link or a
/// directory is always held.
struct Child {
    handle: Option<File>,
    step: Step,
    stat: Stat,
    info: host::DirInfo,
}

impl Child {
    /// Requires a handle for the child; its kind is checked by the caller.
    fn into_open(self) -> io::Result<(OpenDirectory, Step, Stat)> {
        let file = self.handle.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                crate::fact::PathIoLeaf::NotHeld,
            )
        })?;
        let opened = OpenDirectory {
            file: Arc::new(file),
            info: self.info,
        };
        Ok((opened, self.step, self.stat))
    }
}

/// An open directory: the node the walk holds it by, its trace, and its stat
/// taken once at the open.
///
/// The node is its handle and, shared, those of the directories the walk
/// opened above it, one per step of its trace.  `A` says who vouched for it.
#[must_use]
pub struct Dir<A: Authority = Unjudged> {
    node: Arc<Node>,
    trace: Trace,
    stat: Stat,
    marker: AuthorityMarker<A>,
}

impl<A: Authority> Dir<A> {
    pub fn trace(&self) -> &Trace {
        &self.trace
    }

    pub fn real(&self) -> &RealPath {
        self.trace.real()
    }

    pub(crate) fn into_located(self) -> Located<A> {
        Located {
            trace: self.trace,
            leaf: Leaf::Dir {
                node: self.node,
                stat: self.stat,
            },
            linked: None,
            marker: self.marker,
        }
    }

    /// The same directory under another authority marker.
    fn with_marker<B: Authority>(self, marker: AuthorityMarker<B>) -> Dir<B> {
        Dir {
            node: self.node,
            trace: self.trace,
            stat: self.stat,
            marker,
        }
    }

    #[cfg(test)]
    fn marked<B: Authority>(self) -> Dir<B> {
        self.with_marker(marker::for_test())
    }
}

/// A listing in progress: the sorted names, stated as they are yielded.
pub struct Listing<'a> {
    parent: &'a Trace,
    dir: &'a File,
    entries: std::vec::IntoIter<(EntryName, Option<Stat>)>,
}

/// One listing entry, borrowing the trace of the directory it was listed from.
///
/// It is judged only as that directory's entry: its name and, where
/// the stat after the listing succeeded, what it found; else why it did not
/// (`NotFound` for an entry gone meanwhile), so a lister tells "unstatable"
/// from "absent".
pub struct DirEntry<'a> {
    parent: &'a Trace,
    name: EntryName,
    stat: io::Result<ObjectStat>,
    /// Windows alone: the listing's own word on an entry that may not be opened.
    listed: Option<Stat>,
}

/// The parent's trace plus an entry stated by name after listing. This
/// evidence is for judging the listing, not authorising operations on a leaf.
pub(crate) struct Listed<'a> {
    parent: &'a Trace,
    name: &'a EntryName,
    id: ObjectId,
}

/// An object named exactly: its trace and its leaf, which carries what the
/// operations on it need.
///
/// A nonempty `trace.tail()` means the leaf is absent. `linked` retains the
/// target spelling when a link at the last component was followed.
#[must_use]
pub struct Located<A: Authority = Unjudged> {
    trace: Trace,
    leaf: Leaf,
    linked: Option<PathBuf>,
    marker: AuthorityMarker<A>,
}

/// A leaf as reached by the walk.
enum Leaf {
    /// Nothing at the name: a create target in `dir`, which keeps the
    /// directories above it, since what `create_dir` makes there is entered.
    Absent { dir: Arc<Node> },
    /// A directory, held as a node — entered (directory sharing) or reached
    /// as the last name (leaf sharing); `node.above` is the directory it is
    /// in, and the root is its own.
    Dir { node: Arc<Node>, stat: Stat },
    /// Anything else, held: its handle and stat, beside the handle of the
    /// directory it is in — that handle alone, never the ones above.
    Held {
        dir: Arc<File>,
        file: File,
        stat: Stat,
    },
    /// macOS alone: a leaf the host will not hold — its permissions refuse
    /// it, or it is a special file (a FIFO, a socket, a device), which macOS
    /// cannot hold without opening — its stat, and its directory's handle.
    /// Anywhere, a staged write's target as it lands.
    Stated { dir: Arc<File>, stat: Stat },
}

/// What a leaf offers a data operation: nothing yet (a create target), the handle
/// held and its stat, or a special file — a FIFO, a socket, a device — which
/// only macOS states without holding.
enum Data<'a> {
    Absent,
    Held(&'a File, &'a Stat),
    Special,
}

impl<A: Authority> Located<A> {
    pub fn trace(&self) -> &Trace {
        &self.trace
    }

    pub fn real(&self) -> &RealPath {
        self.trace.real()
    }

    /// Whether both name one regular file, or one absent name (under
    /// `collision_key`) at which a write would make it.
    pub(crate) fn same_file(&self, other: &Self) -> bool {
        match (self.trace.leaf_id(), other.trace.leaf_id()) {
            (None, None) => self.real().same_folded(other.real()),
            (here, there) => here == there && self.trace.kind() == Some(Kind::File),
        }
    }

    /// Consume the located object, releasing its handles and retaining only
    /// the resolved name. This name does not carry the object's authority.
    pub(crate) fn into_real(self) -> RealPath {
        self.trace.into_real()
    }

    /// Where a link at the spelling's last name led, as its target spelled it;
    /// `None` where that name was no link, or was not followed.
    pub(crate) fn linked_to(&self) -> Option<&Path> {
        self.linked.as_deref()
    }

    /// The same object under another authority marker.
    fn with_marker<B: Authority>(self, marker: AuthorityMarker<B>) -> Located<B> {
        Located {
            trace: self.trace,
            leaf: self.leaf,
            linked: self.linked,
            marker,
        }
    }

    #[cfg(test)]
    fn marked<B: Authority>(self) -> Located<B> {
        self.with_marker(marker::for_test())
    }

    /// What the walk stated of the leaf, for this module's own use: `None` when
    /// it is absent.
    fn observed(&self) -> Option<&Stat> {
        match &self.leaf {
            Leaf::Absent { .. } => None,
            Leaf::Dir { stat, .. } | Leaf::Held { stat, .. } | Leaf::Stated { stat, .. } => {
                Some(stat)
            }
        }
    }

    /// The handle of the directory the leaf is in: the root's own for the
    /// root.
    fn dir(&self) -> &File {
        match &self.leaf {
            Leaf::Absent { dir } => &dir.directory.file,
            Leaf::Dir { node, .. } => &node.container().directory.file,
            Leaf::Held { dir, .. } | Leaf::Stated { dir, .. } => dir,
        }
    }

    /// The leaf's own handle, where the walk holds one.
    fn handle(&self) -> Option<&File> {
        match &self.leaf {
            Leaf::Held { file, .. } => Some(file),
            Leaf::Dir { node, .. } => Some(&node.directory.file),
            Leaf::Absent { .. } | Leaf::Stated { .. } => None,
        }
    }

    /// Keep the trace and, on Unix, the deepest handle reached. For an absent
    /// leaf that is its directory; a `Stated` leaf has no retained handle.
    pub(super) fn into_exclusion_evidence(self) -> ExclusionEvidence {
        ExclusionEvidence::new(
            self.trace,
            #[cfg(unix)]
            match self.leaf {
                Leaf::Held { file, .. } => Some(Arc::new(file)),
                Leaf::Dir { node, .. } | Leaf::Absent { dir: node } => {
                    Some(Arc::clone(&node.directory.file))
                }
                Leaf::Stated { .. } => None,
            },
        )
    }

    /// The last step's name or the create target's name. `None` for the root.
    fn leaf_name(&self) -> Option<&EntryName> {
        self.trace
            .tail()
            .first()
            .or_else(|| self.trace.steps().last().map(Step::name))
    }

    /// The leaf's name as an entry of `dir`, `.` for the root.
    fn entry(&self) -> &OsStr {
        self.leaf_name()
            .map_or_else(|| OsStr::new("."), EntryName::as_os_str)
    }

    /// The leaf as one whose data may be opened or replaced: held, with its
    /// handle and stat; a special file, which macOS states and never holds;
    /// or a create target.
    ///
    /// # Errors
    /// `IsADirectory` for a directory; `InvalidInput` for a link, which has
    /// no data; `PermissionDenied` for any other stated leaf, the walk's
    /// refusal to hold it, after which nothing is opened or replaced through
    /// its name.
    fn data(&self) -> io::Result<Data<'_>> {
        match &self.leaf {
            Leaf::Dir { .. } => Err(io::ErrorKind::IsADirectory.into()),
            Leaf::Held { stat, .. } if stat.kind == Kind::Symlink => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                crate::fact::PathIoLeaf::LinkHasNoData,
            )),
            Leaf::Held { file, stat, .. } => Ok(Data::Held(file, stat)),
            Leaf::Stated { stat, .. } if stat.kind == Kind::Other => Ok(Data::Special),
            Leaf::Stated { .. } => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                crate::fact::PathIoLeaf::NotHeld,
            )),
            Leaf::Absent { .. } => Ok(Data::Absent),
        }
    }

    /// An absent leaf's directory and name, where one is to be made.
    ///
    /// # Errors
    /// `AlreadyExists` where the leaf is present.
    fn create_target(&self) -> io::Result<(&Arc<Node>, &EntryName)> {
        match (&self.leaf, self.leaf_name()) {
            (Leaf::Absent { dir }, Some(name)) => Ok((dir, name)),
            _ => Err(io::ErrorKind::AlreadyExists.into()),
        }
    }

    /// The leaf's kind and its name as an entry of its directory, for what
    /// acts on the entry: a removal, a rename.
    ///
    /// # Errors
    /// `NotFound` for an absent leaf; `InvalidInput` for a root, which is no
    /// directory's entry.
    fn present(&self) -> io::Result<(Kind, &EntryName)> {
        let kind = self
            .observed()
            .map(|stat| stat.kind)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let name = self.leaf_name().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                crate::fact::PathIoLeaf::RootHasNoEntry,
            )
        })?;
        Ok((kind, name))
    }

    /// This object as a directory, under the same authority, where the walk
    /// holds it as one, entered or reached as a leaf; handed back otherwise.
    ///
    /// # Errors
    /// `self`, where the leaf is not a held directory.
    #[expect(
        clippy::result_large_err,
        reason = "the object handed back is not an error"
    )]
    pub fn into_dir(self) -> Result<Dir<A>, Self> {
        match self.leaf {
            Leaf::Dir { node, stat } => Ok(Dir {
                node,
                trace: self.trace,
                stat,
                marker: self.marker,
            }),
            leaf => Err(Self { leaf, ..self }),
        }
    }
}

/// A streaming write, opened through the held leaf: the write handle, a read
/// handle on the same object for the before- and after-images where the leaf
/// is a regular file the caller may read, the stat of the handle opened, and
/// whether the leaf was created.
#[must_use]
pub(crate) struct Streamed {
    file: File,
    reader: Option<File>,
    trace: Trace,
    stat: Stat,
    created: bool,
}

/// Flush `file` to the disk.
///
/// # Errors
/// The flush's.
pub fn sync_file(file: &File) -> io::Result<()> {
    let full = file.sync_all();
    // A Mac's network share has no full flush, only the plain one; `ENOTTY` is also "no such call".
    #[cfg(target_os = "macos")]
    if full.as_ref().is_err_and(|e| {
        e.kind() == io::ErrorKind::Unsupported || e.raw_os_error() == Some(libc::ENOTTY)
    }) {
        return Ok(rustix::io::retry_on_intr(|| rustix::fs::fsync(file))?);
    }
    full
}

/// An atomic write owns its target and exclusive sibling together until it
/// lands. Dropping it before then unlinks the sibling. Replacement leaves existing hard links on the old inode; the
/// new file's owner, xattrs and ACLs follow kernel inheritance.
#[must_use]
pub(crate) struct StagedWrite {
    target: Located<Writing>,
    file: Option<File>,
    name: EntryName,
}
