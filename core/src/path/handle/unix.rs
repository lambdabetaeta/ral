//! Unix operations relative to a held directory handle.

use super::write::Rename;
use super::{Access, EntryName, Kind, ObjectId, ObjectStat, Stat, Visibility, host};
use crate::path::site::{Audited, Silent};
use crate::site::site;
use rustix::fs::{Access as Amode, AtFlags, Gid, Mode, OFlags, RawMode, RenameFlags, Uid};
use std::ffi::OsStr;
use std::fs::File;
use std::io;
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::vec::IntoIter;

#[derive(Clone)]
pub(super) struct DirInfo;

/// Check physical ancestry: a walk's held lineage can predate a rename.
pub(super) fn validate_scoped_parent(file: &File) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    let search = OFlags::PATH;
    #[cfg(target_os = "macos")]
    let search = OFlags::from_bits_retain(libc::O_SEARCH.cast_unsigned());
    let flags = search | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut directory = file.try_clone()?;
    loop {
        validate_scoped_ancestor(&directory)?;
        let mode = Mode::empty();
        let parent = File::from(site!(
            Silent::WalkStep,
            rustix::fs::openat(&directory, "..", flags, mode)
        )?);
        if ObjectId::of(&directory)? == ObjectId::of(&parent)? {
            return Ok(());
        }
        directory = parent;
    }
}

/// Reject ancestors that permit another user to replace a trusted child.
fn validate_scoped_ancestor(file: &File) -> io::Result<()> {
    let stat = rustix::fs::fstat(file)?;
    let uid = rustix::process::geteuid().as_raw();
    if (stat.st_uid != uid && stat.st_uid != 0)
        || (stat.st_mode & 0o022 != 0 && stat.st_mode & 0o1000 == 0)
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            crate::fact::PathIoLeaf::PrivateAncestorOwnerOrMode,
        ));
    }
    validate_scoped_acl(file)
}

/// Check the object actually opened, not the preceding mkdir's intention.
pub(super) fn validate_scoped_directory(file: &File) -> io::Result<()> {
    let stat = rustix::fs::fstat(file)?;
    if stat.st_uid != rustix::process::geteuid().as_raw() || stat.st_mode & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            crate::fact::PathIoLeaf::PrivateDirectoryOwnerOrMode,
        ));
    }
    validate_scoped_acl(file)
}

#[cfg(target_os = "linux")]
#[allow(clippy::unnecessary_wraps, reason = "the macOS ACL check is fallible")]
fn validate_scoped_acl(_: &File) -> io::Result<()> {
    // POSIX ACL effective permissions are bounded by the mode's group mask.
    Ok(())
}

#[cfg(target_os = "macos")]
fn validate_scoped_acl(file: &File) -> io::Result<()> {
    use std::ffi::c_void;
    use std::os::fd::AsRawFd;

    unsafe extern "C" {
        fn acl_get_fd_np(fd: libc::c_int, kind: libc::c_int) -> *mut c_void;
        fn acl_get_entry(
            acl: *mut c_void,
            index: libc::c_int,
            entry: *mut *mut c_void,
        ) -> libc::c_int;
        fn acl_free(acl: *mut c_void) -> libc::c_int;
    }
    // Darwin ACL_TYPE_EXTENDED and ACL_FIRST_ENTRY (sys/acl.h).
    // SAFETY: the descriptor is live; the returned ACL is owned until acl_free.
    let acl = unsafe { acl_get_fd_np(file.as_raw_fd(), 0x100) };
    if acl.is_null() {
        // Darwin's filesec reports an object with no extended ACL as ENOENT.
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ENOENT) => Ok(()),
            _ => Err(error),
        };
    }
    let mut entry = std::ptr::null_mut();
    // SAFETY: acl is valid, entry is an out-parameter, and neither escapes.
    let result = unsafe { acl_get_entry(acl, 0, &raw mut entry) };
    let error = io::Error::last_os_error();
    // SAFETY: this allocation came from acl_get_fd_np and is freed once.
    unsafe { acl_free(acl) };
    match result {
        -1 if error.raw_os_error() == Some(libc::EINVAL) => Ok(()),
        -1 => Err(error),
        _ => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            crate::fact::PathIoLeaf::ExtendedAcl,
        )),
    }
}

/// The flags a data open of `access` asks, beside what the host adds.
pub(super) fn oflags(access: Access) -> OFlags {
    match access {
        Access::Read => OFlags::RDONLY,
        Access::Update => OFlags::RDWR,
        Access::Append => OFlags::WRONLY | OFlags::APPEND,
        Access::Write => OFlags::WRONLY,
    }
}

/// The instant `nanos` nanoseconds past `sec` seconds from the epoch; `None`
/// where the clock cannot show it.
pub(super) fn time(sec: i64, nanos: u32) -> Option<SystemTime> {
    let nanos = Duration::from_nanos(u64::from(nanos));
    match u64::try_from(sec) {
        Ok(secs) => UNIX_EPOCH.checked_add(Duration::from_secs(secs)),
        Err(_) => UNIX_EPOCH.checked_sub(Duration::from_secs(sec.unsigned_abs())),
    }?
    .checked_add(nanos)
}

fn opened(fd: rustix::io::Result<rustix::fd::OwnedFd>) -> io::Result<File> {
    Ok(File::from(fd?))
}

/// The permission bits a file of `visibility` is made with, under the umask:
/// only `Public` leaves the rest to it.
const fn file_mode(visibility: Visibility) -> RawMode {
    match visibility {
        Visibility::Public => 0o666,
        Visibility::Private | Visibility::Secret => 0o600,
    }
}

/// The entry `name` made exclusively for `access`: what a leaf absent at the
/// walk becomes.
pub(super) fn create(
    dir: &File,
    name: &EntryName,
    access: Access,
    visibility: Visibility,
) -> io::Result<File> {
    make(Audited::Create, dir, name, oflags(access), visibility)
}

/// A fresh sibling, read and write, that no one else has.
pub(super) fn create_sibling(
    dir: &File,
    name: &EntryName,
    visibility: Visibility,
) -> io::Result<File> {
    make(Audited::Stage, dir, name, OFlags::RDWR, visibility)
}

fn make(
    site: Audited,
    dir: &File,
    name: &EntryName,
    access: OFlags,
    visibility: Visibility,
) -> io::Result<File> {
    let flags = access | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mode = Mode::from_bits_truncate(file_mode(visibility));
    opened(site!(
        site,
        rustix::fs::openat(dir, name.as_os_str(), flags, mode)
    ))
}

pub(super) fn mkdir(dir: &File, name: &EntryName, visibility: Visibility) -> io::Result<()> {
    let mode = match visibility {
        Visibility::Public => 0o777,
        Visibility::Private | Visibility::Secret => 0o700,
    };
    Ok(site!(
        Silent::WalkMkdir,
        rustix::fs::mkdirat(dir, name.as_os_str(), Mode::from_bits_truncate(mode))
    )?)
}

/// POSIX publishes by name under the held directory, not by file handle.
pub(super) fn rename_staged(
    dir: &File,
    _sibling: &File,
    from: &EntryName,
    to: &EntryName,
    rename: Rename,
) -> io::Result<()> {
    match rename {
        Rename::Replace => Ok(site!(
            Audited::Publish,
            rustix::fs::renameat(dir, from.as_os_str(), dir, to.as_os_str())
        )?),
        Rename::Vacant => rename_vacant(dir, from, to),
    }
}

/// `unlinkat` under `dir`: POSIX discards by name, so `sibling`, the object, is
/// not asked.
pub(super) fn discard(dir: &File, _sibling: &File, name: &EntryName) -> io::Result<()> {
    Ok(site!(
        Silent::WalkAbandon,
        rustix::fs::unlinkat(dir, name.as_os_str(), AtFlags::empty())
    )?)
}

/// `unlinkat` under `dir`: POSIX removes by name, so `leaf`, the object the
/// walk holds, is not asked.  A directory goes with `REMOVEDIR`, and only once
/// it is empty.
pub(super) fn remove(
    dir: &File,
    _leaf: Option<&File>,
    name: &EntryName,
    kind: Kind,
) -> io::Result<()> {
    let flags = if kind == Kind::Dir {
        AtFlags::REMOVEDIR
    } else {
        AtFlags::empty()
    };
    Ok(site!(
        Silent::WalkRemove,
        rustix::fs::unlinkat(dir, name.as_os_str(), flags)
    )?)
}

/// Roll back a create without entering or traversing the directory.
pub(super) fn remove_empty_dir(dir: &File, name: &EntryName) -> io::Result<()> {
    remove(dir, None, name, Kind::Dir)
}

/// POSIX renames by name under the held directory, not by leaf handle.
pub(super) fn rename(
    dir: &File,
    _leaf: Option<&File>,
    from: &EntryName,
    to: &EntryName,
    rename: Rename,
) -> io::Result<()> {
    match rename {
        Rename::Replace => Ok(site!(
            Silent::WalkRename,
            rustix::fs::renameat(dir, from.as_os_str(), dir, to.as_os_str())
        )?),
        Rename::Vacant => rename_vacant(dir, from, to),
    }
}

/// `renameat2` on Linux, `renameatx_np` on macOS; never falls back to replacement.
fn rename_vacant(dir: &File, from: &EntryName, to: &EntryName) -> io::Result<()> {
    Ok(site!(
        Silent::RenameVacant,
        rustix::fs::renameat_with(
            dir,
            from.as_os_str(),
            dir,
            to.as_os_str(),
            RenameFlags::NOREPLACE,
        )
    )?)
}

/// `fsync` of a read handle reopened on `dir`: an `O_PATH` or `O_SEARCH`
/// descriptor cannot be synced.
pub(super) fn sync_dir(dir: &File) -> io::Result<()> {
    Ok(rustix::fs::fsync(reopen(dir)?)?)
}

/// Whether effective credentials may write the held directory, including ACLs
/// and read-only mounts. Only denied access identifies a certification boundary.
pub(super) fn effective_write_access(dir: &File) -> io::Result<bool> {
    match site!(
        Silent::WalkAccess,
        rustix::fs::accessat(dir, ".", Amode::WRITE_OK, AtFlags::EACCESS)
    ) {
        Ok(()) => Ok(true),
        Err(rustix::io::Errno::ACCESS | rustix::io::Errno::PERM | rustix::io::Errno::ROFS) => {
            Ok(false)
        }
        Err(error) => Err(error.into()),
    }
}

/// Reopens the held directory with read access.
pub(super) fn reopen(dir: &File) -> io::Result<File> {
    opened(site!(
        Silent::WalkReopenDir,
        rustix::fs::openat(
            dir,
            ".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
    ))
}

/// `access(2)` for writing, by the ids that an open is judged by; follows.
pub(super) fn may_write(dir: &File, name: &OsStr) -> io::Result<()> {
    Ok(site!(
        Silent::WalkAccess,
        rustix::fs::accessat(dir, name, Amode::WRITE_OK, AtFlags::EACCESS)
    )?)
}

/// What a user namespace shows for every group that it has no name for: a file
/// that shows it may be in any of them.
const UNNAMED_GROUP: u32 = 65534;

/// `file` given the owner and permission bits of `held`, and its group where that
/// is permitted; on Linux its access ACL too, without which only the owner's bits
/// are given.
///
/// # Errors
/// `PermissionDenied` where this user may not give it the owner; the read's, where
/// the ACL cannot be read.
pub(super) fn copy_permissions(held: &File, file: &File) -> io::Result<()> {
    let (old, new) = (rustix::fs::fstat(held)?, rustix::fs::fstat(file)?);
    // The group first, while the file is surely ours; both before the mode,
    // since a change of either clears the set-id bits.
    let group_kept = old.st_gid != UNNAMED_GROUP
        && (old.st_gid == new.st_gid || chown(file, None, Some(Gid::from_raw(old.st_gid)))?);
    if old.st_uid != new.st_uid && !chown(file, Some(Uid::from_raw(old.st_uid)), None)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            crate::fact::PathIoLeaf::OwnerNotKept(old.st_uid),
        ));
    }
    let mode = Mode::from_raw_mode(old.st_mode);
    // Before the mode: an ACL that a file has from its folder changes what the bits mean.
    #[cfg(target_os = "linux")]
    if !host::copy_acl(held, file, group_kept)? {
        return Ok(rustix::fs::fchmod(file, mode & Mode::RWXU)?);
    }
    let mode = if group_kept {
        mode
    } else {
        mode_for_another_group(mode)
    };
    Ok(rustix::fs::fchmod(file, mode)?)
}

/// `fchown`; `false` where this user may not, or the group's quota is full.
fn chown(file: &File, uid: Option<Uid>, gid: Option<Gid>) -> io::Result<bool> {
    use rustix::io::Errno;
    match rustix::fs::fchown(file, uid, gid) {
        Ok(()) => Ok(true),
        // `INVAL`: a user namespace has no name for the id. The last three: a
        // file server's answers.
        Err(
            Errno::PERM
            | Errno::DQUOT
            | Errno::INVAL
            | Errno::ACCESS
            | Errno::NOTSUP
            | Errno::NOSYS,
        ) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// `mode` for a file in a group it was not written for: the group and the others
/// each get only what both had, and no set-id bit stays.
pub(super) fn mode_for_another_group(mode: Mode) -> Mode {
    let mode = mode.as_raw_mode();
    let both = (mode >> 3) & mode & 0o007;
    Mode::from_raw_mode((mode & 0o700) | (both << 3) | both)
}

/// `f`, while the owner of the directory `dir`, which `stat` describes, may list and change it.
pub(super) fn opened_to_owner<T>(dir: &File, stat: &Stat, f: impl FnOnce() -> T) -> T {
    if stat.mode & 0o700 == 0o700 {
        return f();
    }
    // A refusal shows again in what `f` does.
    let set_mode = |mode| {
        let mode = Mode::from_bits_truncate(RawMode::try_from(mode).unwrap_or(0o700));
        // An `O_PATH` descriptor takes no `fchmod`.
        #[cfg(target_os = "linux")]
        let _ = rustix::fs::chmod(crate::path::proc_fd_path(dir.as_raw_fd()), mode);
        #[cfg(target_os = "macos")]
        let _ = rustix::fs::fchmod(dir, mode);
    };
    set_mode(stat.mode | 0o700);
    let done = f();
    set_mode(stat.mode);
    done
}

/// The discard device, by its fixed name.
pub(super) fn open_discard() -> io::Result<File> {
    opened(site!(
        Silent::DiscardDevice,
        rustix::fs::open("/dev/null", OFlags::RDWR | OFlags::CLOEXEC, Mode::empty())
    ))
}

/// The names of a directory, sorted, each stated as it is yielded.
pub(super) struct Lister<'a> {
    dir: &'a File,
    names: IntoIter<EntryName>,
}

/// List `dir`, each name stated as it is yielded ([`names`]).
pub(super) fn list(dir: &File) -> io::Result<Lister<'_>> {
    Ok(Lister {
        dir,
        names: names(dir)?.into_iter(),
    })
}

/// The names of `dir`, read through a reopened handle, since the held one
/// cannot enumerate, and sorted so a listing does not depend on the order the
/// kernel hands them back.
pub(super) fn names(dir: &File) -> io::Result<Vec<EntryName>> {
    let mut names = Vec::new();
    for entry in rustix::fs::Dir::new(reopen(dir)?)? {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if name != b"." && name != b".." {
            names.push(EntryName::parse(OsStr::from_bytes(name))?);
        }
    }
    names.sort();
    Ok(names)
}

/// Every name by which a lookup in `dir` finds an entry, but for how the volume folds names.
pub(super) fn answers(dir: &File) -> io::Result<Vec<EntryName>> {
    names(dir)
}

impl Iterator for Lister<'_> {
    type Item = (EntryName, io::Result<ObjectStat>);

    fn next(&mut self) -> Option<Self::Item> {
        let name = self.names.next()?;
        let stat = host::stat_at(self.dir, name.as_os_str());
        Some((name, stat))
    }
}
