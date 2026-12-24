//! Kernel settings and capabilities the guest jail needs before any engine runs.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Sysctl {
    pub(crate) path: &'static str,
    pub(crate) value: &'static str,
}

impl Sysctl {
    /// Failure is fatal: the jail would run commands without the isolation it promises.
    pub(crate) fn apply(&self) -> Result<(), String> {
        std::fs::write(self.path, self.value)
            .map_err(|err| format!("could not set {} to {}: {err}", self.path, self.value))
    }
}

/// A missing control is a hard boot failure: the kernel lacks what the jail relies on.
pub(crate) const PLAN: [Sysctl; 7] = [
    // No command gains capabilities inside a user namespace of its own.
    Sysctl {
        path: "/proc/sys/user/max_user_namespaces",
        value: "0",
    },
    // Commands share one uid; no process may attach to another or open its memory.
    // Irrevocable until the guest powers off.
    Sysctl {
        path: "/proc/sys/kernel/yama/ptrace_scope",
        value: "3",
    },
    // The engine installs packages as root, and their scripts share `/tmp` with
    // commands: root follows no link and opens no file planted there.
    Sysctl {
        path: "/proc/sys/fs/protected_symlinks",
        value: "1",
    },
    Sysctl {
        path: "/proc/sys/fs/protected_hardlinks",
        value: "1",
    },
    Sysctl {
        path: "/proc/sys/fs/protected_regular",
        value: "2",
    },
    Sysctl {
        path: "/proc/sys/fs/protected_fifos",
        value: "2",
    },
    // Assembly has loaded what the guest needs. A package may bring modules for
    // this very kernel, which a command could have loaded by asking for a socket.
    // Irrevocable until the guest powers off.
    Sysctl {
        path: "/proc/sys/kernel/modules_disabled",
        value: "1",
    },
];

pub(crate) fn landlock_scopes() -> Result<(), String> {
    const REQUIRED_ABI: libc::c_long = 6;
    const LANDLOCK_CREATE_RULESET_VERSION: libc::c_uint = 1;

    // SAFETY: the version query takes a null attribute and a zero size.
    let abi = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<libc::c_void>(),
            0usize,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    };
    if abi >= REQUIRED_ABI {
        return Ok(());
    }
    let found = if abi < 0 {
        let error = std::io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::ENOSYS) => format!("the kernel has no Landlock syscall ({error})"),
            Some(libc::EOPNOTSUPP) => format!("Landlock is disabled in the kernel ({error})"),
            _ => format!("the Landlock ABI probe failed: {error}"),
        }
    } else {
        format!("the kernel reports Landlock ABI {abi}")
    };
    Err(format!(
        "{found}; every guest command's jail enters a Landlock ABI {REQUIRED_ABI} scope to keep \
         one command from signalling another"
    ))
}
