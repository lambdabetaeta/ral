//! Allocation-free Linux Landlock UAPI, shared by the jail and projection.

use crate::site::{Silent, site};
use libc::{c_int, c_uint};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};

/// `LANDLOCK_RULE_PATH_BENEATH`.
const RULE_PATH_BENEATH: c_uint = 1;

/// `struct landlock_ruleset_attr` at ABI 6; older kernels accept its zero tail.
#[repr(C)]
struct RulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
    scoped: u64,
}

#[repr(C, packed)]
struct PathBeneathAttr {
    allowed_access: u64,
    parent_fd: c_int,
}

const _: () = assert!(size_of::<PathBeneathAttr>() == 12);

/// A set of `LANDLOCK_ACCESS_FS_*` rights.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Rights(u64);

impl Rights {
    pub(crate) const NONE: Self = Self(0);
    pub(crate) const EXECUTE: Self = Self(1 << 0);
    pub(crate) const WRITE_FILE: Self = Self(1 << 1);
    pub(crate) const REMOVE_DIR: Self = Self(1 << 4);
    pub(crate) const REMOVE_FILE: Self = Self(1 << 5);
    pub(crate) const MAKE_CHAR: Self = Self(1 << 6);
    pub(crate) const MAKE_DIR: Self = Self(1 << 7);
    pub(crate) const MAKE_REG: Self = Self(1 << 8);
    pub(crate) const MAKE_SOCK: Self = Self(1 << 9);
    pub(crate) const MAKE_FIFO: Self = Self(1 << 10);
    pub(crate) const MAKE_BLOCK: Self = Self(1 << 11);
    pub(crate) const MAKE_SYM: Self = Self(1 << 12);
    pub(crate) const REFER: Self = Self(1 << 13);
    pub(crate) const TRUNCATE: Self = Self(1 << 14);
    pub(crate) const RESOLVE_UNIX: Self = Self(1 << 16);

    pub(crate) fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for Rights {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// A set of `LANDLOCK_SCOPE_*` scopes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Scoped(u64);

impl Scoped {
    pub(crate) const NONE: Self = Self(0);
    pub(crate) const ABSTRACT_UNIX_AND_SIGNAL: Self = Self(1 | 1 << 1);
}

pub(crate) struct Ruleset(OwnedFd);

impl Ruleset {
    pub(crate) fn create(handled: Rights, scoped: Scoped) -> io::Result<Self> {
        let attr = RulesetAttr {
            handled_access_fs: handled.0,
            handled_access_net: 0,
            scoped: scoped.0,
        };
        // SAFETY: `attr` is a live `landlock_ruleset_attr` of the size passed.
        let fd = unsafe {
            site!(
                Silent::LandlockCreate,
                libc::syscall(
                    libc::SYS_landlock_create_ruleset,
                    &raw const attr,
                    size_of::<RulesetAttr>(),
                    0 as c_uint,
                )
            )
        };
        match c_int::try_from(fd) {
            // SAFETY: a fresh descriptor the kernel just returned to us alone.
            Ok(fd) if fd >= 0 => Ok(Self(unsafe { OwnedFd::from_raw_fd(fd) })),
            _ => Err(io::Error::last_os_error()),
        }
    }

    /// Adopt an inherited ruleset descriptor.
    pub(crate) fn adopt(fd: OwnedFd) -> Self {
        Self(fd)
    }

    /// `rights` on `object` and, for a directory, everything beneath it.
    pub(crate) fn admit(&self, object: BorrowedFd<'_>, rights: Rights) -> io::Result<()> {
        let attr = PathBeneathAttr {
            allowed_access: rights.0,
            parent_fd: object.as_raw_fd(),
        };
        // SAFETY: `attr` is a live `landlock_path_beneath_attr`; both fds are open.
        let added = unsafe {
            site!(
                Silent::LandlockAdmit,
                libc::syscall(
                    libc::SYS_landlock_add_rule,
                    self.0.as_raw_fd(),
                    RULE_PATH_BENEATH,
                    &raw const attr,
                    0 as c_uint,
                )
            )
        };
        if added == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    /// Enter after setting `NO_NEW_PRIVS`; the descriptor closes.
    pub(crate) fn restrict_self(self) -> io::Result<()> {
        // SAFETY: the ruleset fd is open; the syscall only confines the caller.
        let restricted = unsafe {
            site!(
                Silent::LandlockRestrict,
                libc::syscall(
                    libc::SYS_landlock_restrict_self,
                    self.0.as_raw_fd(),
                    0 as c_uint,
                )
            )
        };
        if restricted == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

impl AsFd for Ruleset {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
