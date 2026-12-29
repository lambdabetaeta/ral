//! The Linux host: a step is an `O_PATH` open, and everything about it is read
//! from the descriptor it returns.

use super::unix::oflags;
use super::{
    Access, Child, EntryName, Kind, ObjectId, ObjectStat, OpenDirectory, RootName, Sharing, Stat,
    Step,
};
use crate::path::site::{Audited, Silent};
use crate::site::site;
use rustix::fs::{
    AtFlags, FileType, Mode, OFlags, PROC_SUPER_MAGIC, RawMode, StatVfsMountFlags, Statx,
    StatxFlags, StatxTimestamp, XattrFlags,
};
use rustix::io::Errno;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

pub(super) use super::unix::{
    DirInfo, Lister, answers, copy_permissions, create, create_sibling, discard, list, may_write,
    mkdir, names, open_discard, opened_to_owner, remove, remove_empty_dir, rename, rename_staged,
    sync_dir, validate_scoped_directory, validate_scoped_parent,
};

/// Whether `uid` may `chmod` the held object.
///
/// # Errors
/// A failed descriptor or mount probe.
pub(crate) fn chmod_by(fd: BorrowedFd<'_>, uid: u32) -> io::Result<bool> {
    Ok(rustix::fs::fstat(fd)?.st_uid == uid
        && !(rustix::fs::fstatvfs(fd)?.f_flag).contains(StatVfsMountFlags::RDONLY))
}

/// Whether `uid` might write the held object, including after `chmod`.
///
/// # Errors
/// A failed descriptor or mount probe.
pub(crate) fn mutable_by(fd: BorrowedFd<'_>, uid: u32) -> io::Result<bool> {
    let stat = rustix::fs::fstat(fd)?;
    let mount = rustix::fs::fstatvfs(fd)?;
    Ok(mutable(
        stat.st_uid,
        stat.st_mode,
        mount.f_flag.contains(StatVfsMountFlags::RDONLY),
        uid,
    ))
}

fn mutable(st_uid: u32, st_mode: RawMode, read_only: bool, uid: u32) -> bool {
    !read_only && (st_uid == uid || st_mode & 0o022 != 0)
}

/// Read sorted entry types without stating the entries.
pub(super) fn kinds(dir: &File) -> io::Result<Vec<(EntryName, Option<Kind>)>> {
    let mut entries = Vec::new();
    for entry in rustix::fs::Dir::new(super::unix::reopen(dir)?)? {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        entries.push((
            EntryName::parse(OsStr::from_bytes(name))?,
            kind(entry.file_type()),
        ));
    }
    entries.sort_by(|(a, _), (b, _)| a.cmp(b));
    Ok(entries)
}

/// The identity a by-name `stat` reports, for a caller comparing it with
/// [`ObjectId::of`] of a handle.
impl From<&rustix::fs::Stat> for ObjectId {
    fn from(stat: &rustix::fs::Stat) -> Self {
        use rustix::fs::{major, makedev, minor};
        Self {
            volume: makedev(major(stat.st_dev), minor(stat.st_dev)),
            id: stat.st_ino.into(),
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
/// On `ENOTDIR`, retry without `O_DIRECTORY`. The recorded name is the
/// requested spelling, including on casefolded directories.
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

fn kind(file_type: FileType) -> Option<Kind> {
    match file_type {
        FileType::Directory => Some(Kind::Dir),
        FileType::RegularFile => Some(Kind::File),
        FileType::Symlink => Some(Kind::Symlink),
        FileType::Unknown => None,
        _ => Some(Kind::Other),
    }
}

fn from_statx(sx: &Statx) -> ObjectStat {
    let file_type = FileType::from_raw_mode(RawMode::from(sx.stx_mode));
    let mode = u32::from(sx.stx_mode) & 0o7777;
    let btime = (sx.stx_mask & StatxFlags::BTIME.bits() != 0).then_some(&sx.stx_btime);
    ObjectStat {
        id: ObjectId {
            volume: rustix::fs::makedev(sx.stx_dev_major, sx.stx_dev_minor),
            id: sx.stx_ino.into(),
        },
        stat: Stat {
            kind: kind(file_type).unwrap_or(Kind::Other),
            socket: file_type == FileType::Socket,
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

/// Reopens the held object through `/proc/self/fd`, without resolving the
/// original pathname again.
pub(super) fn derive(
    leaf: &File,
    _dir: &File,
    _name: &EntryName,
    _stat: &Stat,
    access: Access,
) -> io::Result<File> {
    let path = crate::path::proc_fd_path(leaf.as_raw_fd());
    Ok(File::from(site!(
        Audited::Reopen,
        rustix::fs::open(path, oflags(access) | OFlags::CLOEXEC, Mode::empty())
    )?))
}

const ACCESS_ACL: &str = "system.posix_acl_access";

/// The access ACL of `file`, as the kernel spells it; `None` where the mode says all.
pub(super) fn access_acl(file: &File) -> io::Result<Option<Vec<u8>>> {
    // The longest value that the kernel gives.
    let mut acl = vec![0; 1 << 16];
    // An `O_PATH` descriptor takes no `fgetxattr`.
    let path = crate::path::proc_fd_path(file.as_raw_fd());
    match rustix::fs::getxattr(path, ACCESS_ACL, &mut acl[..]) {
        Ok(len) => {
            acl.truncate(len);
            Ok(Some(acl))
        }
        Err(Errno::NODATA | Errno::NOTSUP | Errno::NOSYS) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// `file` given the access ACL of `old`, or none if it has none; `false` where
/// that cannot be. An ACL speaks of its file's group, so it goes only with that.
pub(super) fn copy_acl(old: &File, file: &File, group_kept: bool) -> io::Result<bool> {
    Ok(match access_acl(old)? {
        Some(acl) => {
            group_kept && rustix::fs::fsetxattr(file, ACCESS_ACL, &acl, XattrFlags::empty()).is_ok()
        }
        None => access_acl(file)?.is_none() || rustix::fs::fremovexattr(file, ACCESS_ACL).is_ok(),
    })
}

/// Whether the held object is on procfs, wherever that is mounted; one that cannot be asked is.
pub(super) fn on_procfs(leaf: &File) -> bool {
    rustix::fs::fstatfs(leaf).map_or(true, |fs| fs.f_type == PROC_SUPER_MAGIC)
}

/// The kernel's name for this descriptor; the caller verifies it by walking.
pub(super) fn current_path(file: &File) -> io::Result<PathBuf> {
    let path = crate::path::proc_fd_path(file.as_raw_fd());
    site!(Silent::WalkCurrent, std::fs::read_link(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writability_bounds_modes_and_ownership() {
        let uid = 1000;
        let other = 1001;
        for (owner, mode, read_only, expected) in [
            (uid, 0o555, false, true),
            (other, 0o755, false, false),
            (other, 0o775, false, true),
            (other, 0o757, false, true),
            (other, 0o1777, false, true),
            (uid, 0o777, true, false),
            (other, 0o777, true, false),
        ] {
            assert_eq!(
                mutable(owner, mode, read_only, uid),
                expected,
                "{owner} {mode:o} {read_only}"
            );
        }
    }
}
