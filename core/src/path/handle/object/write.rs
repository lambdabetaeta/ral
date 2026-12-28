//! Creates, replacements and removals through judged handles.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::sync::Arc;

use super::super::error::directory_error;
use super::{
    Authority, AuthorityMarker, Data, Dir, EntryName, Kind, Leaf, LeafMode, Located, Node,
    RealPath, Sharing, StagedWrite, Streamed, Trace, Writing, host, step_into,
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

#[derive(Clone, Copy)]
pub(super) enum Rename {
    Replace,
    Vacant,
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
            marker: AuthorityMarker::unjudged(),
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
        let target = self.0.create_target();
        let (dir, name) = target.expect("a directory rollback has an absent target");
        let _ = host::remove_empty_dir(&dir.directory.file, name);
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
            marker: AuthorityMarker::unjudged(),
        }
    }
}

impl Dir<Writing> {
    /// Remove everything in this directory, as [`Located::remove_all`] does.
    fn remove_entries<E>(
        &self,
        judge: &mut impl FnMut(Located) -> Result<Located<Writing>, E>,
    ) -> Result<Result<(), (RealPath, io::Error)>, E> {
        let names = match host::names(&self.node.directory.file) {
            Ok(names) => names,
            Err(e) => return Ok(Err((self.real().clone(), e))),
        };
        let mut emptied = Ok(());
        for name in names {
            let removed = match self.locate(&name, LeafMode::NoFollow) {
                Ok(child) => judge(child)?.remove_all_with(judge)?,
                Err(e) => Err((self.real().child(&name), e)),
            };
            let gone = matches!(&removed, Err((_, e)) if e.kind() == io::ErrorKind::NotFound);
            if !gone {
                emptied = emptied.and(removed);
            }
        }
        Ok(emptied)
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
    /// the held leaf.  `Truncate` does not truncate:
    /// [`Streamed::truncate`] does, after the caller has read its
    /// before-image. The read handle is `None` for a FIFO, a device, or a file
    /// the caller may not read.
    ///
    /// # Errors
    /// The open's: `AlreadyExists` where the leaf was absent at the walk and
    /// has appeared since.
    pub(crate) fn open_streaming(&self, access: Streaming) -> io::Result<Streamed> {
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
            trace: self.trace.clone(),
            stat,
            created,
        })
    }

    /// Stage an atomic write beside the leaf: a fresh exclusive sibling in
    /// `dir`, read and write, made with `visibility`.  A present leaf is
    /// staged over only where the user may write it: the rename asks the
    /// directory alone.  Only `Public` gives a present leaf's sibling its owner,
    /// mode and, where permitted, group; until then the sibling is its
    /// writer's alone. The staged write retains its target for publication.
    ///
    /// # Errors
    /// [`data`](Self::data)'s; `InvalidInput` for a special file, held or
    /// stated, which is streamed, not replaced;
    /// [`may_write`](Self::may_write)'s for a present leaf, which is the
    /// leaf's refusal, the host's own; `PermissionDenied` carrying the
    /// directory's refusal where the sibling's create is refused; the
    /// create's otherwise, but for `AlreadyExists`, which is retried under
    /// another name; `PermissionDenied` where the owner cannot be kept.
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
        #[cfg(unix)]
        if visibility == Visibility::Public && self.handle().is_some() {
            let staged = self.stage_sibling(Visibility::Private)?;
            if let Some(old) = staged.target.handle() {
                host::copy_permissions(old, staged.pending())?;
            }
            return Ok(staged);
        }
        self.stage_sibling(visibility)
    }

    /// Stage for an exclusive publication; refuse a target already observed present.
    pub(crate) fn stage_vacant(self, visibility: Visibility) -> io::Result<StagedWrite> {
        self.create_target()?;
        self.stage_sibling(visibility)
    }

    fn stage_sibling(self, visibility: Visibility) -> io::Result<StagedWrite> {
        let to = self
            .leaf_name()
            .expect("a staged write targets a named leaf");
        // A different final digit prevents aliasing the target, even by a DOS short name.
        let last_digit = to
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .rfind(|b| b.is_ascii_digit());
        let suffix = if last_digit == Some(&b'0') {
            ".1"
        } else {
            ".0"
        };
        loop {
            let name = EntryName::parse(OsStr::new(&EntryName::fresh_text(
                EntryName::STAGED,
                suffix,
            )))?;
            match host::create_sibling(self.dir(), &name, visibility) {
                Ok(file) => {
                    return Ok(StagedWrite {
                        target: self,
                        file: Some(file),
                        name,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                    return Err(directory_error());
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Opens the held leaf or creates the absent leaf exclusively with
    /// `visibility`. This does not truncate.
    ///
    /// # Errors
    /// The open's: `AlreadyExists` where the leaf was absent at the walk and
    /// has appeared since; `IsADirectory` for a directory leaf,
    /// `InvalidInput` for a link, which has no data.
    pub(crate) fn open_data(self, access: Access, visibility: Visibility) -> io::Result<File> {
        self.open(access, visibility)
    }

    /// Create a file at an absent leaf, exclusively and with `visibility`
    /// (`O_CREAT|O_EXCL|O_NOFOLLOW` on Unix), and return its write handle.
    ///
    /// # Errors
    /// `AlreadyExists` where the leaf is present, a link included, or has
    /// appeared since the walk; the create's.
    pub fn create_new(self, visibility: Visibility) -> io::Result<File> {
        let (dir, name) = self.create_target()?;
        host::create(&dir.directory.file, name, Access::Write, visibility)
    }

    /// Removes a file, link, or empty directory without following the leaf.
    /// On Windows the entry must have been located as a leaf: directories
    /// entered by the walk do not share delete access.
    ///
    /// # Errors
    /// `NotFound` for an absent leaf, or one gone before it was removed;
    /// `InvalidInput` for a root; the removal's, including `DirectoryNotEmpty`
    /// for a non-empty directory.
    pub fn remove(&self) -> io::Result<()> {
        let (kind, name) = self.present()?;
        host::remove(self.dir(), self.handle(), name, kind)
    }

    /// Remove this entry and, if it is a directory, everything beneath it:
    /// each descendant is located without following links and judged by
    /// `judge` before entering or removing it.  What is mounted beneath is not
    /// entered.  A directory that keeps its owner out, as each of Go's module
    /// cache does, is opened to him while it is emptied; on macOS only if he
    /// may read it.  An entry gone before its turn is skipped, and one that
    /// cannot be removed stays alone with its ancestors.  Where the host
    /// removes by handle (Windows), this entry must have been located as a
    /// leaf, as for [`remove`](Self::remove); its descendants are.
    ///
    /// # Errors
    /// `Err(e)` when `judge` refuses a descendant, leaving it and its
    /// ancestors intact (siblings visited before it may already be gone);
    /// `Ok(Err((at, io)))` for the first I/O failure, at `at`, the entry it concerns:
    /// `NotFound` at the target, `InvalidInput` for a root, or a listing's,
    /// a locate's or a removal's error.
    pub fn remove_all<E>(
        self,
        mut judge: impl FnMut(Located) -> Result<Self, E>,
    ) -> Result<Result<(), (RealPath, io::Error)>, E> {
        // Reject a root before removing any descendant.
        if let Err(e) = self.present() {
            return Ok(Err((self.real().clone(), e)));
        }
        self.remove_all_with(&mut judge)
    }

    fn remove_all_with<E>(
        self,
        judge: &mut impl FnMut(Located) -> Result<Self, E>,
    ) -> Result<Result<(), (RealPath, io::Error)>, E> {
        // Before it is entered: a mount point is busy, whatever is in it.
        let full = match self.remove() {
            Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => e,
            done => return Ok(done.map_err(|e| (self.real().clone(), e))),
        };
        let dir = match self.into_dir() {
            Ok(dir) => dir,
            Err(leaf) => return Ok(Err((leaf.real().clone(), full))),
        };
        let emptied = host::opened_to_owner(&dir.node.directory.file, &dir.stat, || {
            dir.remove_entries(judge)
        })?;
        Ok(emptied.and_then(|()| {
            let dir = dir.into_located();
            dir.remove().map_err(|e| (dir.real().clone(), e))
        }))
    }

    /// Renames the leaf to `to` in its own directory, replacing an existing
    /// target. On Windows the leaf must share delete access, as for
    /// [`Self::remove`].
    ///
    /// # Errors
    /// `NotFound` for an absent leaf; `InvalidInput` for a root; the
    /// rename's.
    pub(crate) fn rename(self, to: &EntryName) -> io::Result<()> {
        let (_, from) = self.present()?;
        host::rename(self.dir(), self.handle(), from, to, Rename::Replace)
    }

    /// Rename a leaf without replacing an existing target.
    pub(crate) fn rename_vacant(self, to: &EntryName) -> io::Result<()> {
        let (_, from) = self.present()?;
        // Some hosts accept a self-rename even with replacement disabled.
        if from == to {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        host::rename(self.dir(), self.handle(), from, to, Rename::Vacant)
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
        let (dir, name) = self.create_target()?;
        #[cfg(unix)]
        host::validate_scoped_parent(&dir.directory.file)?;
        #[cfg(windows)]
        host::validate_scoped_parents(
            std::iter::successors(Some(dir.as_ref()), |node| node.above.as_deref())
                .map(|node| node.directory.file.as_ref()),
        )?;
        host::mkdir(&dir.directory.file, name, Visibility::Secret)?;
        let rollback = DirectoryRollback(self);
        #[cfg(test)]
        super::tests::after_scoped_mkdir();
        let directory = rollback.0.open_made_dir(Sharing::Leaf)?;
        host::validate_scoped_directory(&directory.node.directory.file)?;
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
        let (dir, name) = self.create_target()?;
        host::mkdir(&dir.directory.file, name, visibility)?;
        self.open_made_dir(Sharing::Directory)
    }

    /// The directory just made at this target, by one step onto its name.
    fn open_made_dir(&self, sharing: Sharing) -> io::Result<Dir> {
        let (dir, name) = self.create_target()?;
        let (directory, step, stat) = step_into(&dir.directory, name, sharing)?.into_open()?;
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
            marker: AuthorityMarker::unjudged(),
        })
    }
}

impl StagedWrite {
    /// Written through before [`publish`](Self::publish) or
    /// [`install_vacant`](Self::install_vacant).
    pub(crate) fn file(&mut self) -> &mut File {
        self.file.as_mut().expect("the sibling has not landed")
    }

    fn pending(&self) -> &File {
        self.file.as_ref().expect("the sibling has not landed")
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
        self.sync()?;
        let _file = self.install(Rename::Replace)?;
        let _ = host::sync_dir(self.target.dir());
        Ok(())
    }

    /// Make the sibling's contents durable.
    ///
    /// # Errors
    /// The sync's.
    pub(crate) fn sync(&self) -> io::Result<()> {
        self.pending().sync_all()
    }

    /// Install the sibling without replacing the target, returning the
    /// original read-write handle. The caller has called
    /// [`sync`](Self::sync) and syncs the directory afterwards.
    ///
    /// # Errors
    /// The rename's; `AlreadyExists` where the name is taken.
    pub(crate) fn install_vacant(mut self) -> io::Result<File> {
        self.install(Rename::Vacant)
    }

    fn install(&mut self, rename: Rename) -> io::Result<File> {
        let file = self.pending();
        let to = self
            .target
            .leaf_name()
            .expect("a staged write targets a named leaf");
        host::rename_staged(self.target.dir(), file, &self.name, to, rename)?;
        Ok(self.file.take().expect("the sibling just landed"))
    }
}

impl Drop for StagedWrite {
    fn drop(&mut self) {
        if let Some(file) = &self.file {
            let _ = host::discard(self.target.dir(), file, &self.name);
        }
    }
}
