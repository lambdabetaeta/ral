//! The POSIX bridge: `ral` invoked by the name `ral-sh` (SPEC §26).
//!
//! Nothing in argv tells `$SHELL -c <POSIX string>` from `ral -c <ral source>`,
//! and argv\[0\] alone survives `/etc/shells` and `exec`, so this module, the
//! only reader of that name, routes by it. It resolves nothing through the
//! environment: `/bin/sh` is a literal path, and the ral branch is no exec.

use ral_core::errln;
use std::ffi::{OsStr, OsString};
use std::io::IsTerminal as _;
use std::os::unix::process::CommandExt as _;
use std::process::{Command, ExitCode};

use crate::site::{Silent, site};

const NAME: &str = "ral-sh";

#[derive(Debug, PartialEq, Eq)]
enum Target {
    Ral,
    PosixSh,
}

/// `Some(code)` only when this process was the bridge and its exec of
/// `/bin/sh` failed; `None` means carry on as `ral`, whether because the
/// process was never the bridge or because the bridge chose ral.
pub(crate) fn serve() -> Option<ExitCode> {
    let mut argv = std::env::args_os();
    let argv0 = argv.next()?;
    let name = ral_core::path::basename(ral_core::path::utf8(argv0.as_ref()).ok()?);
    let (login, name) = match name.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, name),
    };
    if name != NAME {
        return None;
    }
    let args: Vec<OsString> = argv.collect();
    let on_terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    match decide(&args, on_terminal) {
        Target::Ral => None,
        Target::PosixSh => Some(exec_posix_sh(login, &args)),
    }
}

/// Pure, so that the matrix is testable without a terminal.
fn decide(args: &[OsString], on_terminal: bool) -> Target {
    let mut session = args.is_empty() && on_terminal;
    for arg in args {
        match short_flag_cluster(arg) {
            Some(letters) if !letters.contains(&b'c') => {
                session |= letters.iter().any(|letter| b"il".contains(letter));
            }
            None if arg == "--login" => session = true,
            _ => return Target::PosixSh,
        }
    }
    if session {
        Target::Ral
    } else {
        Target::PosixSh
    }
}

/// The letters of a single-dash cluster (`-l`, `-lc`), or `None` for `--long`
/// options, bare `-`, and anything non-ASCII or non-letter.
fn short_flag_cluster(arg: &OsStr) -> Option<&[u8]> {
    let rest = arg.as_encoded_bytes().strip_prefix(b"-")?;
    (!rest.is_empty() && rest.iter().all(u8::is_ascii_alphabetic)).then_some(rest)
}

fn exec_posix_sh(login: bool, args: &[OsString]) -> ExitCode {
    let mut cmd = site!(Silent::RespawnPosixSh, Command::new("/bin/sh"));
    if login {
        cmd.arg0("-sh");
    }
    cmd.args(args);
    let err = site!(Silent::RespawnPosixSh, &mut cmd => exec());
    errln!("ral: cannot replace this process with /bin/sh: {err}");
    ExitCode::from(if err.kind() == std::io::ErrorKind::NotFound {
        127
    } else {
        126
    })
}

#[cfg(test)]
mod tests {
    use super::Target::{self, PosixSh, Ral};

    #[test]
    fn dispatch_matrix() {
        for (args, on_terminal, target) in [
            ("", true, Ral),
            ("", false, PosixSh),
            ("-l", false, Ral),
            ("-i", true, Ral),
            ("-il", false, Ral),
            ("--login", false, Ral),
            ("-c cmd", true, PosixSh),
            ("-lc cmd", true, PosixSh),
            // A positional is a script, whatever flags precede it.
            ("script.sh", true, PosixSh),
            ("-l script.sh", true, PosixSh),
            ("--login script.sh", true, PosixSh),
            // Anything else is `sh`'s to read.
            ("-s", true, PosixSh),
            ("-", true, PosixSh),
            ("--", true, PosixSh),
            ("-l --posix", false, PosixSh),
        ] {
            let argv: Vec<_> = args.split_whitespace().map(Into::into).collect();
            let decided: Target = super::decide(&argv, on_terminal);
            assert_eq!(decided, target, "{args:?}, {on_terminal}");
        }
    }
}
