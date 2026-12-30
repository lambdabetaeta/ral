//! Metadata, listing and descent through a held directory.

use std::io;
#[cfg(target_os = "linux")]
use std::os::fd::{AsFd, BorrowedFd};
use std::sync::Arc;

#[cfg(any(target_os = "linux", windows))]
use super::Installing;
use super::{
    AuthorityMarker, Dir, DirEntry, EntryName, Kind, Leaf, LeafMode, Listed, Listing, Located,
    Node, ObjectId, ObjectStat, RealPath, Sharing, Stat, Trace, Vouched, host, step_into,
};
use crate::text::quote_native;

/// The bwrap handoff and Landlock lend the handle, never a name.
/// `Installing` alone: an `O_PATH` directory descriptor opens children,
/// which an unjudged holder may not.
#[cfg(target_os = "linux")]
impl AsFd for Dir<Installing> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.node.directory.file.as_fd()
    }
}

#[cfg(target_os = "linux")]
impl Dir<Installing> {
    /// Sorted entry names with the types reported by the directory read.
    pub(crate) fn kinds(&self) -> io::Result<Vec<(EntryName, Option<Kind>)>> {
        host::kinds(&self.node.directory.file)
    }
}

#[cfg(windows)]
impl Dir<Installing> {
    /// Where Windows says the directory is; `None` off a local fixed volume.
    ///
    /// # Errors
    /// The query's.
    pub(crate) fn local_name(&self) -> io::Result<Option<RealPath>> {
        host::local_name(&self.node.directory.file)
    }
}

#[cfg(windows)]
use host::listing;

/// Elsewhere a listing says too little of an entry to stand for its stat.
#[cfg(not(windows))]
fn listing(dir: &std::fs::File) -> io::Result<Vec<(EntryName, Option<Stat>)>> {
    Ok(host::names(dir)?.into_iter().map(|n| (n, None)).collect())
}

impl<A: Vouched> Dir<A> {
    pub(crate) fn stat(&self) -> &Stat {
        &self.stat
    }

    /// The entries of this directory from the held handle, in name order,
    /// each stated as it is yielded, nothing followed: the names are read
    /// first, from a handle reopened for listing, then each is stated as the
    /// iterator reaches it, so a caller polls its cancel scope between
    /// entries.  An entry whose stat fails is yielded with that error, since
    /// "listed, then unstatable" is a state a manifest keeps apart from
    /// absence, never dropped.
    ///
    /// # Errors
    /// The reopen's: a directory that cannot be listed refuses here, not at
    /// the walk.
    pub fn read_dir(&self) -> io::Result<Listing<'_>> {
        let dir = &self.node.directory.file;
        Ok(Listing {
            parent: &self.trace,
            dir,
            entries: listing(dir)?.into_iter(),
        })
    }

    /// The entries' names, sorted.
    ///
    /// # Errors
    /// As [`Self::read_dir`].
    pub(crate) fn names(&self) -> io::Result<Vec<EntryName>> {
        host::names(&self.node.directory.file)
    }

    /// # Errors
    /// `PermissionDenied` unless it is this user's and nobody else may enter: on Windows, by a
    /// protected DACL that names him alone.
    pub(crate) fn validate_private(&self) -> io::Result<()> {
        host::validate_scoped_directory(&self.node.directory.file)
    }

    /// Opens `name` with directory sharing. The child carries the authority
    /// specified by [`Vouched::Child`].
    ///
    /// # Errors
    /// The open's; `NotADirectory` for a link or anything else but a directory.
    pub fn open_dir(&self, name: &EntryName) -> io::Result<Dir<A::Child>> {
        let child = step_into(&self.node.directory, name, Sharing::Directory)?;
        match child.step.kind {
            Kind::Dir => {
                let (directory, step, stat) = child.into_open()?;
                Ok(Dir {
                    node: Arc::new(Node {
                        directory,
                        above: Some(Arc::clone(&self.node)),
                    }),
                    trace: self.trace.extended([step], Vec::new()),
                    stat,
                    marker: AuthorityMarker::child(&self.marker),
                })
            }
            Kind::Symlink => Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                crate::fact::PathIoLeaf::NotDirectory(quote_native(name.as_os_str())),
            )),
            _ => Err(io::ErrorKind::NotADirectory.into()),
        }
    }

    /// The entry `name` as an object: one leaf step under the held handle,
    /// `mode` deciding a link.  A link at `name` is followed as any walk
    /// follows one: a `..` in its target climbs the directories this one was
    /// opened from, and at a root stays.
    ///
    /// # Errors
    /// Walk failures, or `NotFound` if `name` is absent.
    pub fn locate(&self, name: &EntryName, mode: LeafMode) -> io::Result<Located<A::Child>> {
        let located = self.target(name, mode)?;
        match located.leaf {
            Leaf::Absent { .. } => Err(io::ErrorKind::NotFound.into()),
            _ => Ok(located),
        }
    }
}

impl<'a> Iterator for Listing<'a> {
    type Item = DirEntry<'a>;

    fn next(&mut self) -> Option<DirEntry<'a>> {
        let (name, listed) = self.entries.next()?;
        let stat = host::stat_at(self.dir, name.as_os_str());
        #[cfg(windows)]
        let listed = listed.filter(|_| stat.as_ref().is_err_and(host::open_refused));
        Some(DirEntry {
            parent: self.parent,
            name,
            stat,
            listed,
        })
    }
}

impl DirEntry<'_> {
    pub fn name(&self) -> &EntryName {
        &self.name
    }

    /// The position of this entry in the directory it was listed from, for
    /// the region that judges an unseen one: no object is behind it.
    pub(crate) fn real(&self) -> RealPath {
        self.parent.real().child(&self.name)
    }

    pub(crate) fn stat(&self) -> Result<&ObjectStat, &io::Error> {
        self.stat.as_ref()
    }

    /// [`Self::stat`], or what the listing said of an entry that may not be
    /// opened: to be shown only, having no identity to judge.
    pub(crate) fn shown_stat(&self) -> Result<&Stat, &io::Error> {
        let stat = self.stat.as_ref().map(|object| &object.stat);
        stat.or_else(|e| self.listed.as_ref().ok_or(e))
    }

    pub(crate) fn into_parts(self) -> (EntryName, io::Result<ObjectStat>) {
        (self.name, self.stat)
    }

    /// Listing evidence for judging this name. Using the object requires a
    /// walk. Returns `None` if the listing could not stat the entry.
    pub(crate) fn listed(&self) -> Option<Listed<'_>> {
        let object = self.stat.as_ref().ok()?;
        Some(Listed {
            parent: self.parent,
            name: &self.name,
            id: object.id,
        })
    }
}

impl<'a> Listed<'a> {
    pub(crate) fn real(&self) -> RealPath {
        self.parent.real().child(self.name)
    }

    pub(in crate::path) fn parent(&self) -> &'a Trace {
        self.parent
    }

    pub(in crate::path) fn name(&self) -> &'a EntryName {
        self.name
    }

    pub(in crate::path) fn id(&self) -> ObjectId {
        self.id
    }
}
