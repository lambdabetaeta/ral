//! Readings of the engine's own filesystem: read-only metadata walks a host
//! asks for at a run boundary — operator diagnostics and completion, not
//! model I/O.  A listing shown to the user is a read, so each directory is
//! judged for reading under the live grant.
//!
//! A path arrives as the engine's own spelling and is anchored at its cwd as
//! it stands: no sigil expands.

use crate::authority::policy::ReadRegion;
use crate::path::tree::Walk;
use crate::path::{Dir, Kind, LeafMode, LexicalPath, Reading, walk_dir};
use crate::protocol::probe::PathEntry;
use crate::shell::runtime::Shell;
use std::path::PathBuf;

/// `spelling` at the engine's cwd.
fn anchored(shell: &Shell, spelling: &str) -> LexicalPath {
    shell.anchor(&PathBuf::from(spelling))
}

/// `dir` held and judged for reading, with the region that judges what is
/// beneath it; `None` where it cannot be entered or read.
fn open(shell: &Shell, dir: &str) -> Option<(ReadRegion, Dir<Reading>)> {
    let entered = walk_dir(&anchored(shell, dir)).ok()?;
    let judged = (shell.context.grants)
        .judge::<Reading, _>(shell.baseline(), entered)
        .ok()?;
    Some((shell.context.grants.read_region(shell.baseline()), judged))
}

/// `dir`'s entries with a UTF-8 name; none, if it cannot be read. `exec`
/// follows a symlink, as `PATH` lookup does.
pub(super) fn entries(shell: &Shell, dir: &str) -> Vec<PathEntry> {
    let Some((region, dir)) = open(shell, dir) else {
        return Vec::new();
    };
    let Ok(listing) = dir.read_dir() else {
        return Vec::new();
    };
    listing
        .filter_map(|entry| {
            let seen = entry.seen().ok()?;
            // Shown is read: an entry the region withholds is not listed.
            if !region.admits(&entry) {
                return None;
            }
            let exec = (dir.locate(entry.name(), LeafMode::Follow).ok())
                .and_then(|found| region.judge(found).ok())
                .is_some_and(|found| found.is_executable());
            Some(PathEntry {
                dir: seen.stat.kind == Kind::Dir,
                exec,
                name: entry.name().as_os_str().to_owned().into_string().ok()?,
            })
        })
        .collect()
}

/// Total bytes of every regular file under `root`, links not followed (a
/// target may leave the tree), judged for reading under the live grant;
/// what it withholds or cannot be read counts zero.
pub(super) fn bytes(shell: &Shell, root: &str) -> u64 {
    Walk::all(&anchored(shell, root))
        .readable_by(shell.context.grants.read_region(shell.baseline()))
        .bytes()
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::policy::{Capabilities, FsPolicy};
    use crate::path::FrozenPath;
    use crate::test_helper::{core_shell, layer};

    fn names(shell: &Shell, dir: &str) -> Vec<String> {
        let mut names: Vec<_> = entries(shell, dir).into_iter().map(|e| e.name).collect();
        names.sort();
        names
    }

    #[test]
    fn a_withheld_entry_is_neither_listed_nor_counted() {
        let tmp = tempfile::tempdir().unwrap();
        let t = std::fs::canonicalize(tmp.path()).unwrap();
        std::fs::create_dir(t.join("sub")).unwrap();
        for (file, len) in [
            ("ok", 3),
            ("secret", 5),
            ("sub/deep", 7),
            ("sub/hidden", 11),
        ] {
            std::fs::write(t.join(file), vec![b'x'; len]).unwrap();
        }
        let spelled = |p: &std::path::Path| FrozenPath::from_surface(crate::path::utf8(p).unwrap());
        let dir = crate::path::utf8(&t).unwrap();
        let layer = layer(Capabilities {
            fs: Some(FsPolicy {
                read_prefixes: vec![spelled(&t)],
                deny_paths: vec![spelled(&t.join("secret")), spelled(&t.join("sub/hidden"))],
                ..FsPolicy::default()
            }),
            ..Capabilities::default()
        });
        let mut shell = core_shell();
        shell.with_layer(layer, |sh| {
            assert_eq!(names(sh, dir), ["ok", "sub"]);
            assert_eq!(bytes(sh, dir), 3 + 7);
        });
        assert_eq!(names(&shell, dir), ["ok", "secret", "sub"]);
        assert_eq!(bytes(&shell, dir), 26);
    }
}
