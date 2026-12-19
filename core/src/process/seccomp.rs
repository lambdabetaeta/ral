//! Compiled seccomp filters for pre-exec setup and bwrap.

use std::io;

/// BPF programs in installation order. The kernel retains the highest-priority
/// action from the installed filters.
pub(crate) struct Programs(Vec<seccompiler::BpfProgram>);

impl Programs {
    pub(crate) fn new(programs: Vec<seccompiler::BpfProgram>) -> Self {
        Self(programs)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = seccompiler::BpfProgramRef<'_>> {
        self.0.iter().map(Vec::as_slice)
    }

    /// Installs without allocating or locking, including after fork.
    pub(crate) fn install(&self) -> io::Result<()> {
        self.iter().try_for_each(|program| {
            seccompiler::apply_filter(program).map_err(|error| match error {
                seccompiler::Error::Prctl(error) | seccompiler::Error::Seccomp(error) => error,
                _ => io::Error::from_raw_os_error(libc::EINVAL),
            })
        })
    }
}
