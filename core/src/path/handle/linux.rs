//! The Linux host: a step is an `O_PATH` open, and everything about it is read
//! from the descriptor it returns.

use super::unix::oflags;
use super::{
    Access, Child, EntryName, ObjectId, ObjectStat, OpenDirectory, RootName, Sharing, Stat, Step,
};
use crate::path::site::{Silent, Surface};
use crate::site::site;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, RawMode, Statx, StatxFlags, StatxTimestamp};
use rustix::io::Errno;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

pub(super) use super::unix::{
    DirInfo, Lister, copy_mode, create, create_sibling, discard, list, may_read, may_write, mkdir,
    names, open_discard, remove, remove_empty_dir, rename, rename_over, sync_dir,
    validate_scoped_directory, validate_scoped_parent,
};

/// The identity a by-name `stat` reports, for a caller comparing it with
/// [`ObjectId::of`] of a handle.
impl From<&rustix::fs::Stat> for ObjectId {
    fn from(stat: &rustix::fs::Stat) -> Self {
        use rustix::fs::{major, makedev, minor};
        Self {
            dev: makedev(major(stat.st_dev), minor(stat.st_dev)),
            ino: stat.st_ino,
        }
    }
}

/// `/`, held as a search handle.
pub(super) fn open_root(_root: &RootName) -> io::Result<OpenDirectory> {
    let file = File::from(site!(
        Silent::WalkRoot,
        rustix::fs::open(
            "/",
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
    )?);
    Ok(OpenDirectory {
        file: Arc::new(file),
        info: DirInfo,
    })
}

/// The entry `name` of `parent` as an `O_PATH` descriptor, never followed.
///
/// A directory is asked for first: `O_DIRECTORY` sets `LOOKUP_DIRECTORY`,
/// which triggers an automount, whereas a plain `O_PATH` open of an
/// untriggered autofs mount point answers the empty directory underneath it.
/// `ENOTDIR` is a file or a link, opened again without it.  The name stored
/// is the name asked: `openat` made it an entry of `parent`, and Linux cannot be
/// asked for more of a casefolded one.  Sharing is a Windows matter.
pub(super) fn step(
    parent: &OpenDirectory,
    name: &EntryName,
    _sharing: Sharing,
) -> io::Result<Child> {
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let open = |flags| {
        site!(
            Silent::WalkStep,
            rustix::fs::openat(&parent.file, name.as_os_str(), flags, Mode::empty())
        )
    };
    let fd = match open(flags | OFlags::DIRECTORY) {
        Err(Errno::NOTDIR) => open(flags),
        opened => opened,
    }?;
    let handle = File::from(fd);
    let ObjectStat { stat, id } = stat(&handle)?;
    let step = Step {
        name: name.clone(),
        id,
        kind: stat.kind,
    };
    Ok(Child {
        handle: Some(handle),
        step,
        stat,
        info: DirInfo,
    })
}

/// What `f` is, by `statx` of the descriptor itself.
pub(super) fn stat(f: &File) -> io::Result<ObjectStat> {
    statx(f, "", AtFlags::EMPTY_PATH)
}

/// Stats the directory entry without following it.
pub(super) fn stat_at(dir: &File, name: &OsStr) -> io::Result<ObjectStat> {
    statx(dir, name, AtFlags::SYMLINK_NOFOLLOW)
}

fn statx(at: &File, name: impl rustix::path::Arg, flags: AtFlags) -> io::Result<ObjectStat> {
    let want = StatxFlags::BASIC_STATS | StatxFlags::BTIME;
    Ok(from_statx(&site!(
        Silent::WalkStat,
        rustix::fs::statx(at, name, flags, want)
    )?))
}

fn from_statx(sx: &Statx) -> ObjectStat {
    let kind = match FileType::from_raw_mode(RawMode::from(sx.stx_mode)) {
        FileType::Symlink => super::Kind::Symlink,
        FileType::Directory => super::Kind::Dir,
        FileType::RegularFile => super::Kind::File,
        _ => super::Kind::Other,
    };
    let mode = u32::from(sx.stx_mode) & 0o7777;
    let btime = (sx.stx_mask & StatxFlags::BTIME.bits() != 0).then_some(&sx.stx_btime);
    ObjectStat {
        id: ObjectId {
            dev: rustix::fs::makedev(sx.stx_dev_major, sx.stx_dev_minor),
            ino: sx.stx_ino,
        },
        stat: Stat {
            kind,
            len: sx.stx_size,
            readonly: mode & 0o222 == 0,
            mtime: time(&sx.stx_mtime),
            atime: time(&sx.stx_atime),
            btime: btime.and_then(time),
            mode,
        },
    }
}

fn time(t: &StatxTimestamp) -> Option<SystemTime> {
    super::unix::time(t.tv_sec, t.tv_nsec)
}

/// A link's target, read through the descriptor that opened it.
pub(super) fn read_link(link: &File) -> io::Result<PathBuf> {
    let target = site!(
        Silent::WalkLinkRead,
        rustix::fs::readlinkat(link, "", Vec::new())
    )?;
    Ok(PathBuf::from(OsString::from_vec(target.into_bytes())))
}

/// A data handle on the object `leaf` holds, derived from the descriptor
/// through `/proc/self/fd`, so no name is resolved again.  Nothing is asked of
/// `dir`, `name` and `stat`: macOS cannot derive and opens by name.
pub(super) fn derive(
    leaf: &File,
    _dir: &File,
    _name: &EntryName,
    _stat: &Stat,
    access: Access,
) -> io::Result<File> {
    let path = crate::path::proc_fd_path(leaf.as_raw_fd());
    Ok(File::from(site!(
        Surface::Reopen,
        rustix::fs::open(path, oflags(access) | OFlags::CLOEXEC, Mode::empty())
    )?))
}

/// The kernel's name for this descriptor; the caller verifies it by walking.
pub(super) fn current_path(file: &File) -> io::Result<PathBuf> {
    let path = crate::path::proc_fd_path(file.as_raw_fd());
    site!(Silent::WalkCurrent, std::fs::read_link(path))
}
