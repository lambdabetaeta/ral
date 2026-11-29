//! The live shell's boundary over the directory-tree walk.

use super::invalid;
use super::{Break, Settled, Shell};
use crate::fact::InvalidCause;
use crate::path::LexicalPath;
use crate::path::tree::{Entries, Found, Walk, WalkEntry};

/// A walk judged by the shell's live grant, named as its caller asked.
pub struct AdmittedWalk {
    entries: Entries,
    /// The root, and its spelling, where that is cwd-relative.
    relative: Option<(LexicalPath, String)>,
    who: &'static str,
}

impl Shell {
    /// Judge `walk` by the live grant.  A root `named` cwd-relative gives
    /// entry names under that spelling; other roots give absolute ones.
    /// `who` heads a name that no ral string can hold.
    pub fn admitted_walk(&self, walk: Walk, who: &'static str, named: &str) -> AdmittedWalk {
        let relative = self
            .context
            .resolver()
            .cwd_relative(named)
            .map(|spelled| (walk.root().clone(), spelled));
        let region = self.context.grants.read_region(self.baseline());
        AdmittedWalk {
            entries: walk.readable_by(region).entries(self.scope.clone()),
            relative,
            who,
        }
    }
}

impl AdmittedWalk {
    /// The next entry seen; entries the walk could not see are skipped.
    ///
    /// # Errors
    /// The scope's cancellation, as a non-catchable stop.
    #[allow(
        clippy::should_implement_trait,
        reason = "a stop is an error that ends the walk, not an item"
    )]
    pub fn next(&mut self) -> Settled<Option<WalkEntry>> {
        for entry in self.entries.by_ref() {
            let entry = entry.map_err(Break::from)?;
            if !matches!(entry.found, Found::Unseen(_)) {
                return Ok(Some(entry));
            }
        }
        Ok(None)
    }

    /// `entry`'s name in the shape the root was named.
    ///
    /// # Errors
    /// A name no ral string can hold, headed by what the walk was for.
    pub fn name(&self, entry: &WalkEntry) -> Settled<String> {
        Ok(entry
            .name(
                self.relative
                    .as_ref()
                    .map(|(root, spelled)| (root, spelled.as_str())),
            )
            .map_err(|e| invalid(self.who, InvalidCause::Path((&e).into())))?)
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::path::{CwdPath, LexicalPath, utf8};
    use crate::process::{CancelCause, RootCause};
    use crate::shell::runtime::{Escape, Stop};

    #[test]
    fn an_admitted_walk_that_is_cancelled_aborts() {
        let shell = crate::test_helper::core_shell();
        let owner = shell.cancel_handle();
        owner.cancel(RootCause::Cancelled);
        let root = shell.anchor(&shell.cwd());
        let mut walk = shell.admitted_walk(Walk::respecting_ignores(&root), "walk", ".");
        let stop = walk.next().expect_err("a cancelled scope aborts the walk");
        assert!(matches!(
            stop,
            Break::Escape(Escape::Stopped(Stop {
                cause: CancelCause::Cancelled,
                owner: Some(id),
                at: None,
            })) if id == owner.id()
        ));
        assert!(walk.next().unwrap().is_none());
    }

    #[test]
    fn cancellation_between_entries_keeps_its_owner() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("file"), "").unwrap();
        let shell = crate::test_helper::core_shell();
        let root = LexicalPath::absolute(dir.path()).unwrap();
        let mut walk = shell.admitted_walk(Walk::all(&root), "walk", utf8(dir.path()).unwrap());
        assert_eq!(walk.next().unwrap().unwrap().depth, 0);

        let owner = shell.cancel_handle();
        owner.cancel(RootCause::Cancelled);
        assert!(matches!(
            walk.next(),
            Err(Break::Escape(Escape::Stopped(Stop {
                cause: CancelCause::Cancelled,
                owner: Some(id),
                at: None,
            }))) if id == owner.id()
        ));
        assert!(walk.next().unwrap().is_none());
    }

    #[test]
    fn an_unseen_root_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let shell = crate::test_helper::core_shell();
        let root = LexicalPath::absolute(&dir.path().join("missing")).unwrap();
        let mut walk = shell.admitted_walk(Walk::all(&root), "walk", utf8(root.as_path()).unwrap());
        assert!(walk.next().unwrap().is_none());
    }

    #[test]
    fn relative_and_absolute_roots_keep_their_name_shape() {
        let dir = tempfile::tempdir().unwrap();
        let child = dir.path().join("child");
        std::fs::create_dir(&child).unwrap();
        for root in [dir.path(), child.as_path()] {
            std::fs::write(root.join("file"), "").unwrap();
        }
        for cwd in [child.clone(), std::fs::canonicalize(&child).unwrap()] {
            let shell = Shell::root(
                crate::test_helper::core_runtime().into(),
                CwdPath::new(cwd).unwrap(),
            );
            let root = shell.resolve("file");
            let absolute = crate::path::shown(root.as_path());
            for (named, expected) in [
                ("file", "file"),
                ("./file", "file"),
                ("../file", "../file"),
                ("./../file", "../file"),
                (absolute.as_str(), absolute.as_str()),
            ] {
                let root = shell.resolve(named);
                let mut walk = shell.admitted_walk(Walk::all(&root), "walk", named);
                let entry = walk.next().unwrap().unwrap();
                assert_eq!(walk.name(&entry).unwrap(), expected, "{named}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_unnameable_entry_raises_a_contextual_error() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("file"), "").unwrap();
        let shell = crate::test_helper::core_shell();
        let root = LexicalPath::absolute(dir.path()).unwrap();
        let mut walk = shell.admitted_walk(Walk::all(&root), "glob", utf8(dir.path()).unwrap());
        assert_eq!(walk.next().unwrap().unwrap().depth, 0);
        let mut entry = walk.next().unwrap().unwrap();
        // APFS cannot store this name; naming an entry performs no I/O.
        entry.shown =
            LexicalPath::absolute(&dir.path().join(OsStr::from_bytes(b"bad-\xff"))).unwrap();
        let Break::Error(error) = walk.name(&entry).expect_err("no string can hold the name")
        else {
            panic!("an unnameable entry is an error, not a stop");
        };
        assert!(
            matches!(error.reason, crate::fact::Reason::Invalid(f) if f.operation == "glob" && matches!(&f.cause,
            InvalidCause::Path(crate::fact::PathFailure::NotUnicode(crate::fact::PathFailureNotUnicode { shown })) if shown == &crate::text::quote_native(entry.shown.as_path().as_os_str())))
        );
    }
}
