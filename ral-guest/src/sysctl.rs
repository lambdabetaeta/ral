//! Kernel settings the guest jail depends on, applied before any engine runs.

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
pub(crate) const PLAN: [Sysctl; 2] = [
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
];
