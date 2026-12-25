//! The version `ral` and `exarch` print, for their build scripts.

use std::process::Command;

/// Stamps `RAL_VERSION`: the workspace's version, with `+<hash>` in a git
/// checkout; a release tarball's version is already exact.
pub fn stamp() {
    // Git's own paths: in a linked worktree `../.git` is no directory, and a path that
    // is not there has cargo run this at every build.
    for path in ["HEAD", "refs/heads"] {
        if let Some(path) = git(&["rev-parse", "--git-path", path]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    let suffix = git(&["rev-parse", "--short", "HEAD"]).map_or_default(|hash| format!("+{hash}"));
    println!(
        "cargo:rustc-env=RAL_VERSION={}{suffix}",
        env!("CARGO_PKG_VERSION")
    );
}

/// What git says, if there is a git and it says anything.
fn git(args: &[&str]) -> Option<String> {
    let said = Command::new("git").args(args).output().ok()?.stdout;
    let said = String::from_utf8(said).ok()?.trim().to_owned();
    (!said.is_empty()).then_some(said)
}
