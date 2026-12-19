//! Creates, replacements and removals through judged handles.

use std::fs::File;
use std::io;
use std::sync::Arc;

use super::super::error::directory_error;
use super::{
    Authority, Data, Dir, EntryName, Kind, Leaf, LeafMode, Located, Node, RealPath, Sharing,
    StagedWrite, Stamp, Streamed, Trace, Writing, host, step_into,
};

/// What a data open is for: [`Located::open_data`]'s argument, and what each
/// of the walk's other data opens asks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Read,
    Update,
    Append,
    Write,
}

/// Who may reach a leaf made absent.
///
/// `Public` is under the process umask, as a shell's `>` or `mkdir` make it.
/// `Private` is owner-only (0600/0700), as `mktemp(1)` makes a name the program
/// invented; Windows inherits the directory's ACL for both.  `Secret` is
/// owner-only on every host, whatever the directory would hand down: 0600, and
/// on Windows a protected DACL naming the owner alone, inheritable for
/// directories. On Unix directories are 0700 for the last two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    Public,
    Private,
    Secret,
}

/// How a streaming write opens its target.
#[derive(Clone, Copy)]
pub(crate) enum Streaming {
    Append,
    Truncate,
}

/// A private directory whose pathname is protected from other users.
///
/// Same-user and privileged interference are outside this guarantee.
/// On Windows, so are attacker security handles retained from formerly unsafe
/// ACLs: Windows does not revoke their granted rights when the ACL changes.
/// Tree removal requires fresh per-entry judgments starting from
/// [`Self::cleanup_target`].
#[must_use]
pub struct ScopedDir {
    directory: Dir,
    _rollback: DirectoryRollback,
}

impl ScopedDir {
    /// An unjudged handle for obtaining explicit grants on the directory.
    pub fn directory(&self) -> Dir {
        Dir {
            node: Arc::clone(&self.directory.node),
            trace: self.directory.trace.clone(),
            stat: self.directory.stat.clone(),
            stamp: Stamp::unjudged(),
        }
    }

    /// The actual held directory, not a fresh lookup of its creation name.
    /// Judge this target and its descendants before removing the tree: creation
    /// proves no ownership.
    pub fn cleanup_target(&self) -> Located {
        self.directory().into_located()
    }
}

/// Owns only the empty-directory rollback, never a tree traversal.
struct DirectoryRollback(Located<Writing>);

impl Drop for DirectoryRollback {
    fn drop(&mut self) {
        let _ = host::remove_empty_dir(
            self.0.dir(),
            self.0
                .absent_name()
                .expect("a directory rollback has an absent target"),
        );
    }
}

impl<A: Authority> Dir<A> {
    /// The absent entry `name` of this directory, as a create target: a
    /// [`Located`] whose leaf is absent, whose trace is this directory's plus
    /// a one-name tail, and whose directory is this one, by the walk's own
    /// node: no syscall. The target is unjudged regardless of the directory's
    /// authority: exclusions can name absent children.
    pub fn absent(&self, name: EntryName) -> Located {
        Located {
            trace: self.trace.extended([], vec![name]),
            leaf: Leaf::Absent {
                dir: Arc::clone(&self.node),
            },
            linked: None,
            stamp: Stamp::unjudged(),
        }
    }
}

impl Streamed {
    pub(crate) fn file(&mut self) -> &mut File {
        &mut self.file
    }

    /// Seek to 0 before each image.
    pub(crate) fn reader(&mut self) -> Option<&mut File> {
        self.reader.as_mut()
    }

    pub(crate) fn trace(&self) -> &Trace {
        &self.trace
    }

    pub(crate) fn created(&self) -> bool {
        self.created
    }

    /// `set_len(0)` where `stat` is a regular file; a no-op otherwise, so a
    /// FIFO or a device streams.
    ///
    /// # Errors
    /// The truncate's.
    pub(crate) fn truncate(&self) -> io::Result<()> {
        if self.stat.kind == Kind::File {
            self.file.set_len(0)?;
        }
        Ok(())
    }
}

impl Located<Writing> {
    /// A streaming write — `>>`, or a `>` that cannot stage — opened through
    /// the held leaf and consumed.  `Truncate` does not truncate:
    /// [`Streamed::truncate`] does, after the caller has read its
    /// before-image.  The read handle is `None` for a FIFO, a device, or a
    /// file the caller may not read.  Takes `self`: after this the object is
    /// the handles.
    ///
    /// # Errors
    /// The open's: `AlreadyExists` where the leaf was absent at the walk and
    /// has appeared since.
    pub(crate) fn open_streaming(self, access: Streaming) -> io::Result<Streamed> {
        let access = match access {
            Streaming::Append => Access::Append,
            Streaming::Truncate => Access::Write,
        };
        let created = matches!(self.leaf, Leaf::Absent { .. });
        let file = self.open(access, Visibility::Public)?;
        let stat = host::stat(&file)?.stat;
        let reader = self
            .leaf_name()
            .filter(|_| stat.kind == Kind::File)
            .and_then(|name| host::derive(&file, self.dir(), name, &stat, Access::Read).ok());
        Ok(Streamed {
            file,
            reader,
            trace: self.trace,
            stat,
            created,
        })
    }

    /// Stage an atomic write beside the leaf: a fresh exclusive sibling in
    /// `dir`, read and write, made with `visibility`.  A present leaf is
    /// staged over only where the user may write it: the rename asks the
    /// directory alone.  Only `Public` takes the leaf's mode, copied from its
    /// stat taken at the walk; the others are owner-only whatever the leaf
    /// was.  Takes `self`: the staged write owns its target from here, so a
    /// sibling can land only over the leaf it was staged beside.
    ///
    /// # Errors
    /// [`data`](Self::data)'s; `InvalidInput` for a special file, held or
    /// stated, which is streamed, not replaced;
    /// [`may_write`](Self::may_write)'s for a present leaf, which is the
    /// leaf's refusal, the host's own; `PermissionDenied` carrying the
    /// directory's refusal where the sibling's create is refused; the
    /// create's otherwise, but for `AlreadyExists`, which is retried under
    /// another name; the mode's.
    pub(crate) fn stage(self, visibility: Visibility) -> io::Result<StagedWrite> {
        match self.data()? {
            Data::Held(_, stat) if stat.kind == Kind::File => self.may_write()?,
            Data::Held(..) | Data::Special => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    crate::fact::PathIoLeaf::SpecialFileNotReplaceable,
                ));
            }
            Data::Absent => {}
        }
        let (file, name) = loop {
            let name = EntryName::fresh(".ral-write-")?;
            match host::create_sibling(self.dir(), &name, visibility) {
                Ok(file) => break (file, name),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                    return Err(directory_error());
                }
                Err(e) => return Err(e),
            }
        };
        // Latched before the first fallible step, so an early `?` unlinks it.
        let staged = StagedWrite {
            target: self,
            file,
            name,
            settled: false,
        };
        // A Windows file carries no mode beyond its create's attributes.
        #[cfg(unix)]
        if visibility == Visibility::Public
            && let Some(stat) = staged.target.stat()
        {
            host::copy_mode(&staged.file, stat)?;
        }
        Ok(staged)
    }

    /// A data handle for `access`, consuming the object: derived from the held
    /// leaf, or the absent leaf made exclusively with `visibility`.  Never
    /// truncates.  After this the object is the handle.
    ///
    /// # Errors
    /// The open's: `AlreadyExists` where the leaf was absent at the walk and
    /// has appeared since; `IsADirectory` for a directory leaf,
    /// `InvalidInput` for a link, which has no data.
    pub(crate) fn open_data(self, access: Access, visibility: Visibility) -> io::Result<File> {
        self.open(access, visibility)
    }

    /// A data handle for `access` on an absent leaf, made exclusively
    /// (`O_CREAT|O_EXCL|O_NOFOLLOW`) with `visibility`: never over anything
    /// there.  [`open_data`](Self::open_data) makes an absent leaf too, but
    /// opens a present one; this is the make alone.  Takes `self`: after this
    /// the object is the handle.
    ///
    /// # Errors
    /// `AlreadyExists` where the leaf is present, a link included, or has
    /// appeared since the walk; the create's.
    pub(crate) fn create_new(self, access: Access, visibility: Visibility) -> io::Result<File> {
        host::create(self.dir(), self.absent_name()?, access, visibility)
    }

    /// Create a file exclusively at an absent leaf, retaining its write handle.
    ///
    /// # Errors
    /// [`create_new`](Self::create_new)'s.
    pub fn create_writable_file(self, visibility: Visibility) -> io::Result<File> {
        self.create_new(Access::Write, visibility)
    }

    /// An empty file made exclusively at an absent leaf, its handle dropped:
    /// the name is made and nothing is written.  Takes `self`: after this the
    /// object is the file made.
    ///
    /// # Errors
    /// [`create_new`](Self::create_new)'s.
    pub(crate) fn create_file(self, visibility: Visibility) -> io::Result<()> {
        self.create_new(Access::Write, visibility).map(drop)
    }

    /// Remove this single entry from its directory: a file, a link as the
    /// link, or an empty directory.  Takes `self`: after this the object is
    /// gone.  Where the host removes by handle (Windows), the leaf must have
    /// been located as a leaf: a directory the walk entered shares no delete.
    ///
    /// # Errors
    /// `NotFound` for an absent leaf, or one gone before it was removed;
    /// `InvalidInput` for a root; the removal's, including `DirectoryNotEmpty`
    /// for a non-empty directory.
    pub fn remove(self) -> io::Result<()> {
        let (kind, name) = self.present()?;
        host::remove(self.dir(), self.handle(), name, kind)
    }

    /// Remove this entry and, if it is a directory, everything beneath it:
    /// each descendant is located without following links and judged by
    /// `judge` before entering or removing it.  An entry gone before its turn
    /// is skipped.  Where the host removes by handle (Windows), this entry
    /// must have been located as a leaf, as for [`remove`](Self::remove); its
    /// descendants are.
    ///
    /// # Errors
    /// `Err(e)` when `judge` refuses a descendant, leaving it and its
    /// ancestors intact (siblings visited before it may already be gone);
    /// `Ok(Err((at, io)))` for an I/O failure at `at`, the entry it concerns:
    /// `NotFound` at the target, `InvalidInput` for a root, or a listing's,
    /// a locate's or a removal's error.
    pub fn remove_all<E>(
        self,
        mut judge: impl FnMut(Located) -> Result<Self, E>,
    ) -> Result<Result<(), (RealPath, io::Error)>, E> {
        // Check once before descending so a root is refused rather than emptied.
        if let Err(e) = self.present() {
            return Ok(Err((self.real().clone(), e)));
        }
        self.remove_all_with(&mut judge)
    }

    fn remove_all_with<E>(
        self,
        judge: &mut impl FnMut(Located) -> Result<Self, E>,
    ) -> Result<Result<(), (RealPath, io::Error)>, E> {
        let entry = match self.into_dir() {
            Ok(dir) => {
                let names = match host::names(&dir.node.directory.file) {
                    Ok(names) => names,
                    Err(e) => return Ok(Err((dir.real().clone(), e))),
                };
                for name in names {
                    let removed = match dir.locate(&name, LeafMode::NoFollow) {
                        Ok(child) => judge(child)?.remove_all_with(judge)?,
                        Err(e) => Err((dir.real().child(&name), e)),
                    };
                    if let Err((at, e)) = removed
                        && e.kind() != io::ErrorKind::NotFound
                    {
                        return Ok(Err((at, e)));
                    }
                }
                dir.into_located()
            }
            Err(leaf) => leaf,
        };
        let at = entry.real().clone();
        Ok(entry.remove().map_err(|e| (at, e)))
    }

    /// Rename the leaf to `to` in its own directory, over whatever `to` is.
    /// Takes `self`: after this the object is at another name.  Where the
    /// host renames by handle (Windows), the leaf must have been located as a
    /// leaf: a directory the walk entered shares no delete.
    ///
    /// # Errors
    /// `NotFound` for an absent leaf; `InvalidInput` for a root; the
    /// rename's.
    pub(crate) fn rename(self, to: &EntryName) -> io::Result<()> {
        let (_, from) = self.present()?;
        host::rename(self.dir(), self.handle(), from, to)
    }

    /// Create a private directory at this absent, write-judged target.
    /// Validate the parent before creation and the held workspace after open.
    /// Unix ancestors must resist cross-user replacement; Windows holds them
    /// without delete sharing and proves ACL safety through a protected boundary.
    /// Drop rolls back only an empty directory; cleanup needs a fresh judgment.
    ///
    /// # Errors
    /// `PermissionDenied` for an unsafe parent, ancestor, or reopened workspace;
    /// `AlreadyExists` for a present target; the create's or the open's error.
    pub fn create_scoped_dir(self) -> io::Result<ScopedDir> {
        let name = self.absent_name()?;
        let Leaf::Absent { dir } = &self.leaf else {
            unreachable!("absent_name requires an absent target");
        };
        #[cfg(unix)]
        host::validate_scoped_parent(&dir.directory.file)?;
        #[cfg(windows)]
        host::validate_scoped_parents(
            std::iter::successors(Some(dir.as_ref()), |node| node.above.as_deref())
                .map(|node| node.directory.file.as_ref()),
        )?;
        host::mkdir(self.dir(), name, Visibility::Secret)?;
        let rollback = DirectoryRollback(self);
        #[cfg(test)]
        super::tests::after_scoped_mkdir();
        let target = &rollback.0;
        let Leaf::Absent { dir } = &target.leaf else {
            unreachable!("only an absent target can create a scoped directory");
        };
        let name = target.absent_name()?;
        let (directory, step, stat) =
            step_into(&dir.directory, name, Sharing::Leaf)?.into_open()?;
        if step.kind != Kind::Dir {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        host::validate_scoped_directory(&directory.file)?;
        let directory = Dir {
            node: Arc::new(Node {
                directory,
                above: Some(Arc::clone(dir)),
            }),
            trace: target.trace.extended([step], Vec::new()),
            stat,
            stamp: Stamp::unjudged(),
        };
        Ok(ScopedDir {
            directory,
            _rollback: rollback,
        })
    }

    /// `mkdir` on an absent leaf, then one step onto the name made: the
    /// directory found there, as entered.  Unjudged: the caller judges it as
    /// it would any directory (not provably fresh).
    ///
    /// # Errors
    /// `AlreadyExists` where the leaf is present; the make's or the step's.
    pub(crate) fn create_dir(self, visibility: Visibility) -> io::Result<Dir> {
        let (Leaf::Absent { dir }, Some(name)) = (&self.leaf, self.leaf_name()) else {
            return Err(io::ErrorKind::AlreadyExists.into());
        };
        host::mkdir(&dir.directory.file, name, visibility)?;
        let (directory, step, stat) =
            step_into(&dir.directory, name, Sharing::Directory)?.into_open()?;
        if step.kind != Kind::Dir {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        Ok(Dir {
            node: Arc::new(Node {
                directory,
                above: Some(Arc::clone(dir)),
            }),
            trace: self.trace.extended([step], Vec::new()),
            stat,
            stamp: Stamp::unjudged(),
        })
    }
}

impl StagedWrite {
    /// Written through before [`publish`](Self::publish).
    pub(crate) fn file(&mut self) -> &mut File {
        &mut self.file
    }

    pub(crate) fn target(&self) -> &Located<Writing> {
        &self.target
    }

    /// Commit: sync the sibling, then rename it over the leaf's name.  Where
    /// the host renames by name, as Unix does, the source is `name` under
    /// `dir`: POSIX has no publish-by-handle, so a process with write
    /// permission on the directory can put a substitute at the sibling's name
    /// between the sync and the rename.  On failure the sibling is unlinked
    /// before the error returns, so a failed publish leaves the target as it
    /// was and nothing beside it.  Then the directory is synced, best effort.
    /// No check follows: what the name holds later is not this write's to
    /// assert.
    ///
    /// # Errors
    /// The sync's, or the rename's.
    pub(crate) fn publish(mut self) -> io::Result<()> {
        // Data blocks before any directory entry, or a crash can commit the
        // entry with the blocks still unwritten: a renamed zero-length file.
        self.file.sync_all()?;
        self.settled = true;
        let to = self
            .target
            .leaf_name()
            .expect("a staged write targets a leaf with a name");
        let landed = host::rename_over(self.target.dir(), &self.file, &self.name, to);
        if landed.is_err() {
            let _ = host::discard(self.target.dir(), &self.file, &self.name);
        } else {
            // Windows has no directory flush.
            #[cfg(unix)]
            let _ = host::sync_dir(self.target.dir());
        }
        landed
    }
}

impl Drop for StagedWrite {
    fn drop(&mut self) {
        if !self.settled {
            let _ = host::discard(self.target.dir(), &self.file, &self.name);
        }
    }
}
