//! The POSIX bridge: `ral` invoked by the name `ral-sh`.
//!
//! A login shell must serve `$SHELL -c <POSIX string>` (sshd, `sudo -s`, vim
//! `:!`, `ProxyCommand`) as well as interactive sessions, and nothing in argv
//! tells the two apart from `ral -c <ral source>`. The one bit that survives
//! `/etc/shells` and `exec` is argv\[0\], so `ral-sh` is a symlink to `ral`
//! and this module, the only reader of that name, routes by it.
//!
//! **Dispatch** (first match wins), over the arguments after argv\[0\]:
//! 1. a single-dash letter cluster containing `c`, or any argument that is
//!    neither such a cluster nor `--login` (a positional, `--`, `-`, an opaque
//!    `--long`) → `/bin/sh`;
//! 2. a cluster containing `l` or `i`, or `--login` → ral;
//! 3. no arguments, stdin and stdout both terminals → ral;
//! 4. otherwise → `/bin/sh`.
//!
//! So `-lc …`, `-l script.sh`, `-s` and `script` reach `/bin/sh`, while `-l`,
//! `-i`, `-il`, `--login` and a bare tty login reach ral.
//!
//! **Security.** `refuse_setuid` runs first. The bridge resolves nothing
//! through the environment: `/bin/sh` is a literal path, with no `$PATH`
//! lookup, no `current_exe` and no sibling search, and the ral branch does not
//! exec at all, since the process simply continues as `ral`. argv is forwarded
//! as `OsString`, unvalidated, before `text_args` could refuse it; the
//! environment is forwarded untouched. A leading dash on argv\[0\] becomes
//! `-sh`, so `/bin/sh` sources its login profile; ral sees the dash itself.
//! argv\[0\] is caller-controlled, and that gains nothing: the caller could run
//! `/bin/sh` or ral directly.
//!
//! **Registration:**
//! ```sh
//! sudo sh -c 'echo /usr/local/bin/ral-sh >> /etc/shells'
//! chsh -s /usr/local/bin/ral-sh
//! ```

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
    match decide(
        &args,
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
    ) {
        Target::Ral => None,
        Target::PosixSh => Some(exec_posix_sh(login, &args)),
    }
}

/// Pure so the (tty x args) matrix is unit-testable without a terminal.
fn decide(args: &[OsString], stdin_tty: bool, stdout_tty: bool) -> Target {
    let mut interactive = false;
    for arg in args {
        match short_flag_cluster(arg) {
            Some(cluster) if cluster.contains(&b'c') => return Target::PosixSh,
            Some(cluster) => interactive |= cluster.contains(&b'l') || cluster.contains(&b'i'),
            None if arg == "--login" => interactive = true,
            None => return Target::PosixSh,
        }
    }
    if interactive || (args.is_empty() && stdin_tty && stdout_tty) {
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
        for (args, stdin_tty, stdout_tty, target) in [
            ("", true, true, Ral),
            ("", false, true, PosixSh),
            ("", true, false, PosixSh),
            ("-l", false, false, Ral),
            ("-i", true, true, Ral),
            ("-il", false, false, Ral),
            ("--login", false, false, Ral),
            ("-c cmd", true, true, PosixSh),
            ("-lc cmd", true, true, PosixSh),
            // A positional is a script, whatever flags precede it.
            ("script.sh", true, true, PosixSh),
            ("-l script.sh", true, true, PosixSh),
            ("--login script.sh", true, true, PosixSh),
            // Anything else is `sh`'s to read.
            ("-s", true, true, PosixSh),
            ("-", true, true, PosixSh),
            ("--", true, true, PosixSh),
            ("-l --posix", false, false, PosixSh),
        ] {
            let argv: Vec<_> = args.split_whitespace().map(Into::into).collect();
            let decided: Target = super::decide(&argv, stdin_tty, stdout_tty);
            assert_eq!(decided, target, "{args:?}, {stdin_tty}, {stdout_tty}");
        }
    }
}
