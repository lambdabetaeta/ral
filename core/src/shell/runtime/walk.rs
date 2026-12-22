//! The live shell's boundary over the directory-tree walk.

use super::{Break, Settled, Shell};
use crate::error::Error;
use crate::fact::{InvalidCause, IoOperation, IoSubject};
use crate::path::tree::{Entries, Filter, Walk, WalkEntry};
use crate::path::{LeafMode, LexicalPath, Reading};
use crate::text::quote_native;
use std::ffi::OsStr;
use std::io;

/// A walk judged by the shell's live grant, named as its caller asked.
pub struct AdmittedWalk<F: Filter = ()> {
    entries: Entries<F>,
    /// The root's spelling, where it reads against the whole cwd.
    spelled: Option<String>,
    who: &'static str,
}

impl Shell {
    /// The walk `walk` makes beneath the path `named`, judged by the live
    /// grant; `None` where nothing is at `named`.  Entries are named under
    /// `named`'s spelling where that is cwd-relative, else absolutely; `who`
    /// heads a failure.
    ///
    /// # Errors
    /// The grant's refusal of `named`, there or not.
    pub fn admitted_walk<F: Filter>(
        &mut self,
        named: &str,
        who: &'static str,
        walk: impl FnOnce(&LexicalPath) -> Walk<F>,
    ) -> Settled<Option<AdmittedWalk<F>>> {
        let (root, spelled) = self.dynamic_env.resolver().resolve_named(named);
        if self
            .locate_existing::<Reading>(&root, LeafMode::NoFollow)?
            .is_none()
        {
            return Ok(None);
        }
        let region = self.dynamic_env.grants.read_region(self.baseline());
        Ok(Some(AdmittedWalk {
            entries: walk(&root).entries(region, self.scope.clone()),
            spelled,
            who,
        }))
    }
}

impl<F: Filter> AdmittedWalk<F> {
    /// The next entry, or an error for one the walk could not read.  The walk
    /// continues past it; the caller decides whether to fail.  An entry
    /// removed after its directory was listed is skipped.
    ///
    /// # Errors
    /// The scope's cancellation, as a non-catchable stop; a root the walk
    /// could not read.
    #[allow(
        clippy::should_implement_trait,
        reason = "a stop is an error that ends the walk, not an item"
    )]
    pub fn next(&mut self) -> Settled<Option<Result<WalkEntry, Error>>> {
        for entry in self.entries.by_ref() {
            let entry = entry.map_err(Break::from)?;
            let Some(e) = entry.found.unread() else {
                return Ok(Some(Ok(entry)));
            };
            let named = entry.name(self.spelled.as_deref()).map_or_else(
                |_| quote_native(entry.shown.as_path().as_os_str()),
                |name| quote_native(OsStr::new(&name)),
            );
            let unread =
                || Error::io(IoOperation::Walk, IoSubject::Path(named), e).with_context(self.who);
            match entry.depth() {
                0 => return Err(unread().into()),
                _ if e.kind() == io::ErrorKind::NotFound => {}
                _ => return Ok(Some(Err(unread()))),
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
            .name(self.spelled.as_deref())
            .map_err(|e| Error::invalid(self.who, InvalidCause::Path((&e).into())))?)
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::path::{CwdPath, shown};
    use crate::process::{CancelCause, RootCause};
    use crate::shell::runtime::{Escape, Stop};
    use crate::test_helper::core_shell;

    fn walk(shell: &mut Shell, named: &str) -> Option<AdmittedWalk> {
        shell.admitted_walk(named, "walk", Walk::all).unwrap()
    }

    /// The walk's next entry, which it read.
    fn read(walk: &mut AdmittedWalk) -> WalkEntry {
        walk.next().unwrap().expect("an entry").expect("read")
    }

    #[test]
    fn a_cancelled_walk_stops_before_its_next_entry() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("file"), "").unwrap();
        for entries in [0, 1] {
            let mut shell = core_shell();
            let mut walk = walk(&mut shell, &shown(dir.path())).unwrap();
            for _ in 0..entries {
                read(&mut walk);
            }
            let owner = shell.cancel_handle();
            owner.cancel(RootCause::Cancelled);
            assert!(matches!(
                walk.next(),
                Err(Break::Escape(Escape::Stopped(Stop { cause: CancelCause::Cancelled, owner: Some(id), .. })))
                    if id == owner.id()
            ));
            assert!(walk.next().unwrap().is_none());
        }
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
            let mut shell = core_shell();
            shell.seed_cwd(CwdPath::new(cwd).unwrap());
            let absolute = shown(shell.resolve("file").as_path());
            for (named, expected) in [
                ("file", "file"),
                ("./file", "file"),
                ("../file", "../file"),
                ("./../file", "../file"),
                ("./", "."),
                (absolute.as_str(), absolute.as_str()),
            ] {
                let mut walk = walk(&mut shell, named).unwrap();
                let entry = read(&mut walk);
                assert_eq!(walk.name(&entry).unwrap(), expected, "{named}");
            }
            assert!(walk(&mut shell, "absent").is_none());
        }
    }

    /// An entry that cannot be entered is an error in its place, after which
    /// the walk goes on; a root that cannot is the walk's own.
    #[cfg(unix)]
    #[test]
    fn what_a_walk_cannot_enter_is_an_error() {
        use std::os::unix::fs::PermissionsExt;
        if rustix::process::geteuid().is_root() {
            crate::errln!("skipped: running as root");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let closed = dir.path().join("closed");
        std::fs::create_dir(&closed).unwrap();
        std::fs::write(dir.path().join("open"), "").unwrap();
        std::fs::set_permissions(&closed, PermissionsExt::from_mode(0o000)).unwrap();
        let mut shell = core_shell();
        let root = walk(&mut shell, &shown(&closed)).unwrap().next();
        let mut walk = walk(&mut shell, &shown(dir.path())).unwrap();
        let (_, entry, open) = (read(&mut walk), walk.next(), read(&mut walk));
        std::fs::set_permissions(&closed, PermissionsExt::from_mode(0o700)).unwrap();
        let (Err(Break::Error(root)), Ok(Some(Err(entry)))) = (root, entry) else {
            panic!("both are errors")
        };
        for error in [root, entry] {
            assert_eq!(error.context(), Some("walk"));
            assert!(error.to_string().contains("closed"), "{error}");
        }
        assert_eq!(walk.name(&open).unwrap(), shown(dir.path().join("open")));
        assert!(walk.next().unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn an_entry_no_string_can_name_is_an_error() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let mut shell = core_shell();
        let mut walk = walk(&mut shell, &shown(dir.path())).unwrap();
        let mut entry = read(&mut walk);
        // APFS cannot store this name; naming an entry performs no I/O.
        let bad = dir.path().join(std::ffi::OsStr::from_bytes(b"bad-\xff"));
        entry.shown = LexicalPath::absolute(&bad).unwrap();
        let Break::Error(error) = walk.name(&entry).unwrap_err() else {
            panic!("an unnameable entry is no stop")
        };
        let shown = crate::text::quote_native(bad.as_os_str());
        let why = InvalidCause::Path(crate::fact::PathFailure::NotUnicode(shown));
        assert_eq!(error.reason, Error::invalid("walk", why).reason);
    }
}
