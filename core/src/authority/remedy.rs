//! Grant changes suggested after a refusal.

/// No allowance reopens an exclusion.
pub(crate) fn remove_the_exclusion() -> &'static str {
    "an allowance cannot override an exclusion; remove the exclusion from the policy that \
     imposes it"
}

/// The file list a fix adds to.
#[derive(Clone, Copy)]
pub(crate) enum FsList {
    #[cfg(unix)]
    Read,
    #[cfg(windows)]
    Either,
}

/// Let the grant's `allow` name `what` in `list`.
pub(crate) fn add_to_fs(what: &str, list: FsList) -> String {
    let list = match list {
        #[cfg(unix)]
        FsList::Read => "`allow: [read: …]`",
        #[cfg(windows)]
        FsList::Either => "`allow: [read: …]` or `allow: [write: …]`",
    };
    format!("add {what} to the grant's {list}")
}

/// Let the grant's `allow: [run: …]` name the program, in any key's form.
#[cfg(unix)]
pub(crate) fn add_to_exec() -> &'static str {
    "add it to the grant's `allow: [run: …]`: `` `name git `` for a command name, \
     `` `absolute /path/to/it `` for a file, or `` `dir `absolute /path `` for its directory"
}
