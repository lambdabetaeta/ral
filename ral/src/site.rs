// The typed-site vocabulary, shared by every crate: see `lint/site.rs`.
include!("../../lint/site.rs");

/// Sites that raise no card.
#[derive(Clone, Copy)]
pub(crate) enum Silent {
    /// The `/bin/sh` that the login-shell bridge hands a POSIX command string
    /// to, built and exec'd in place of this process.  Infrastructure
    /// plumbing, not a model's exec image, so it raises no exec card.
    #[cfg(unix)]
    RespawnPosixSh,
    /// The script the user named as a command-line argument, read to run it.
    /// It raises no card: no model named it, and the user's own argument is
    /// nothing a grant judges.
    CliArgument,
}

impl Site for Silent {}
