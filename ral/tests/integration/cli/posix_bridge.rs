//! The `ral` binary under the name `ral-sh`: the arguments reach `/bin/sh` or
//! ral as `bridge.rs` decides, with a real argv0 and a real exec.

#![cfg(unix)]

use crate::common::{output, ral_command};
use std::os::unix::process::CommandExt as _;

#[test]
fn a_command_string_reaches_posix_sh_and_a_session_reaches_ral() {
    // No profile that a login shell sources may write to the stdout asserted on.
    let home = tempfile::tempdir().unwrap();
    for (argv0, args, stdin, stdout) in [
        ("ral-sh", &["-c", r#"echo "$0""#][..], "", "/bin/sh\n"),
        // The dash survives the exec, so a login `/bin/sh` reads its profile.
        ("-ral-sh", &["-c", r#"echo "$0""#], "", "-sh\n"),
        ("ral-sh", &[], "echo $((1+1))\n", "2\n"),
        ("ral-sh", &["-l"], "echo $[2 + 2]\n", "4\n"),
        ("ral", &["-c", "echo $[2 + 2]"], "", "4\n"),
    ] {
        let out = output(
            ral_command()
                .arg0(argv0)
                .args(args)
                .env("HOME", home.path()),
            stdin,
        );
        assert_eq!(
            (out.status, out.stdout.as_str()),
            (0, stdout),
            "{argv0} {args:?}: {out:?}"
        );
    }
}
