//! What the host hands `ral` that is not UTF-8.

#![cfg(unix)]

use crate::common::ral_bin;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::process::CommandExt as _;
use std::process::Command;

#[test]
fn a_non_utf8_argv0_is_no_panic() {
    let out = Command::new(ral_bin())
        .arg0(OsStr::from_bytes(b"\xff"))
        .args(["-c", "echo ok"])
        .output()
        .unwrap();
    assert_eq!(
        (out.status.code(), &out.stdout[..]),
        (Some(0), &b"ok\n"[..]),
        "{out:?}"
    );
}
