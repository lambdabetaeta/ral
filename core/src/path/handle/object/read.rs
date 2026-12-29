//! Reads and sandbox handoffs through a held leaf.

use std::fs::File;
use std::io;
#[cfg(target_os = "linux")]
use std::os::fd::{AsFd, BorrowedFd};
use std::path::PathBuf;

#[cfg(windows)]
use super::RealPath;
use super::{
    Access, Authority, Data, Installing, Kind, Leaf, Located, ObjectId, Op, Stat, Visibility,
    Vouched, host,
};

impl ObjectId {
    /// The identity of the object `f` holds, read from the handle.
    pub(crate) fn of(f: &File) -> io::Result<Self> {
        host::stat(f).map(|object| object.id)
    }
}

impl<A: Authority> Located<A> {
    /// A regular file, with an execute bit on Unix. PATH search can ask before
    /// judgment; callers outside `path` use [`Self::is_executable`].
    pub(in crate::path) fn holds_program(&self) -> bool {
        self.observed().is_some_and(|stat| {
            #[cfg(unix)]
            let runs = stat.mode & 0o111 != 0;
            #[cfg(not(unix))]
            let runs = true;
            stat.kind == Kind::File && runs
        })
    }
}

impl<A: Vouched> Located<A> {
    /// `None` when the leaf is absent.  No syscall: taken at the walk.
    pub fn stat(&self) -> Option<&Stat> {
        self.observed()
    }

    /// [`Self::holds_program`], asked of an admitted program, never before
    /// the judgment.
    pub(crate) fn is_executable(&self) -> bool {
        self.holds_program()
    }

    /// The link's target, read through the held leaf handle.
    ///
    /// # Errors
    /// `InvalidInput` where the leaf is not a link: a `Stated` leaf is never
    /// one, since a link is always held.  `NotFound` for an absent leaf.
    pub fn read_link(&self) -> io::Result<PathBuf> {
        match &self.leaf {
            Leaf::Held { file, stat, .. } if stat.kind == Kind::Symlink => host::read_link(file),
            Leaf::Absent { .. } => Err(io::ErrorKind::NotFound.into()),
            _ => Err(io::ErrorKind::InvalidInput.into()),
        }
    }

    /// `access(2)` for writing by the effective ids (Windows: an open for
    /// writing), never the stat's mode bits, which ignore ownership.  Follows,
    /// as `test -w` does.
    ///
    /// # Errors
    /// The host's refusal.
    pub(crate) fn may_write(&self) -> io::Result<()> {
        host::may_write(self.dir(), self.entry())
    }
}

impl Located<Installing> {
    /// The held leaf, for a bind source; `None` for an absent or stated leaf.
    #[cfg(target_os = "linux")]
    pub(crate) fn leaf_fd(&self) -> Option<BorrowedFd<'_>> {
        self.handle().map(AsFd::as_fd)
    }

    /// A handle on the leaf with `access`, sharing read, write and delete,
    /// derived from the held one: what DACL stamping needs beyond attributes.
    ///
    /// # Errors
    /// The reopen's; `NotFound` for a leaf that is not held.
    #[cfg(windows)]
    pub(crate) fn reopen(&self, access: u32) -> io::Result<File> {
        self.handle()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
            .and_then(|file| host::reopen_shared(file, access))
    }

    /// A handle that keeps the leaf in its place ([`host::pin`]).
    ///
    /// # Errors
    /// The reopen's; `NotFound` for a leaf that is not held.
    #[cfg(windows)]
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "only the sandbox to come asks it")
    )]
    pub(crate) fn pin(&self) -> io::Result<File> {
        let (file, stat) = (self.handle())
            .zip(self.observed())
            .ok_or(io::ErrorKind::NotFound)?;
        host::pin(file, stat.kind)
    }

    /// Where Windows says the leaf is; `None` off a local fixed volume.
    ///
    /// # Errors
    /// The query's; `NotFound` for a leaf that is not held.
    #[cfg(windows)]
    pub(crate) fn local_name(&self) -> io::Result<Option<RealPath>> {
        (self.handle()).map_or_else(|| Err(io::ErrorKind::NotFound.into()), host::local_name)
    }

    /// Every name of a file that has several; none for a file of one name.
    ///
    /// # Errors
    /// The queries'; `NotFound` for a leaf that is not held.
    #[cfg(windows)]
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "only the sandbox to come asks it")
    )]
    pub(crate) fn link_names(&self) -> io::Result<Vec<RealPath>> {
        let file = self.handle().ok_or(io::ErrorKind::NotFound)?;
        host::link_names(file, self.real())
    }
}

impl<O: Op> Located<O> {
    /// A data handle on the leaf.  Held: derived from the held handle where
    /// the host can, else opened by name under `dir` and verified.  A special
    /// file (macOS): opened by name under `dir` and verified against the
    /// identity its step recorded, and to be a special file still.  Any
    /// other stated leaf: `PermissionDenied`, the walk's; nothing is opened.
    /// Absent: created exclusively with `visibility` for `Append` and `Write`,
    /// `NotFound` for `Read` and `Update`. `Update` requires a held regular file.
    ///
    /// # Errors
    /// The open's; `IsADirectory` for a directory leaf, `InvalidInput` for a
    /// link, which has no data.
    pub(super) fn open(&self, access: Access, visibility: Visibility) -> io::Result<File> {
        if access == Access::Update {
            match &self.leaf {
                Leaf::Held { stat, .. } if stat.kind == Kind::File => {}
                Leaf::Absent { .. } => return Err(io::ErrorKind::NotFound.into()),
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        crate::fact::PathIoLeaf::UpdateNeedsHeldFile,
                    ));
                }
            }
        }
        let named = || {
            self.leaf_name()
                .expect("a leaf that is not a directory has a name")
        };
        match (self.data()?, access) {
            (Data::Held(file, stat), _) => host::derive(file, self.dir(), named(), stat, access),
            #[cfg(target_os = "macos")]
            (Data::Special, _) => {
                host::open_special(self.dir(), named(), self.trace.last_id(), access)
            }
            #[cfg(not(target_os = "macos"))]
            (Data::Special, _) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                crate::fact::PathIoLeaf::NotHeld,
            )),
            (Data::Absent, Access::Read | Access::Update) => Err(io::ErrorKind::NotFound.into()),
            (Data::Absent, _) => {
                let (dir, name) = self.create_target()?;
                host::create(&dir.directory.file, name, access, visibility)
            }
        }
    }

    /// # Errors
    /// The open's, including `NotFound`.
    pub fn read(&self) -> io::Result<File> {
        self.open(Access::Read, Visibility::Public)
    }

    /// [`Self::read`] for a caller that needs an end: a FIFO's open waits for
    /// a writer, and a device may never end.
    ///
    /// # Errors
    /// The open's; `InvalidInput` for a FIFO, a socket or a device.
    pub fn read_regular(&self) -> io::Result<File> {
        if self.stat().is_some_and(|stat| stat.kind == Kind::Other) {
            let why = crate::fact::PathIoLeaf::NotRegular;
            return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
        }
        self.read()
    }

    /// The interpreter of the leaf's `#!` line, read through its own handle:
    /// the object judged, whatever its name holds by now.
    #[cfg(unix)]
    pub(crate) fn interpreter(&self) -> Option<PathBuf> {
        crate::path::shebang::shebang(self.read().ok()?)
    }
}

/// Opens the discard device by fixed name (`/dev/null` or `\\.\NUL`) without
/// a walk or grant check. A spelling that folds to this name can resolve to a
/// different object through a link.
///
/// # Errors
/// The open's.
pub fn open_discard() -> io::Result<File> {
    host::open_discard()
}
