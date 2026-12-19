//! The host's environment and identity sites: see `lint/site.rs`.

use crate::site::Site;

/// Host reads and startup operations that emit no observations.
#[derive(Clone, Copy)]
pub(super) enum Silent {
    /// An environment variable as text, from the host process without overlays.
    HostVar,
    /// An environment variable in its native OS representation.
    HostVarOs,
    /// The host process environment in its native OS representation.
    HostVars,
    /// The host temp directory from its environment or the OS default.
    HostTemp,
    /// Account home from the user database, a fallback for ral's own layout.
    AccountHome,
    /// The host process's working directory.
    HostCwd,
    /// The canonical ral binary that `/bin/sh -l` runs to report its environment.
    #[cfg(unix)]
    ReporterPath,
    /// The login helper's command.
    #[cfg(unix)]
    LoginCommand,
    /// Spawn the login helper before any session or thread exists.
    #[cfg(unix)]
    LoginSpawn,
}

impl Site for Silent {}
