//! The live shell's boundary over the directory-tree walk.

use super::{Break, Settled, Shell, invalid};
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
        let (root, spelled) = self.context.resolver().resolve_named(named);
        if self
            .locate_existing::<Reading>(&root, LeafMode::NoFollow)?
            .is_none()
        {
            return Ok(None);
        }
        let region = self.context.grants.read_region(self.baseline());
        Ok(Some(AdmittedWalk {
            entries: walk(&root).readable_by(region).entries(self.scope.clone()),
            spelled,
            who,
        }))
    }
}

impl Shell {
    /// [`Self::admitted_walk`], where nothing at `named` is an error rather
    /// than no walk.
    ///
    /// # Errors
    /// [`Self::admitted_walk`]'s, and `NotFound` naming `named`.
    pub fn walk_beneath<F: Filter>(
        &mut self,
        named: &str,
        who: &'static str,
        walk: impl FnOnce(&LexicalPath) -> Walk<F>,
    ) -> Settled<AdmittedWalk<F>> {
        self.admitted_walk(named, who, walk)?.ok_or_else(|| {
            let subject = IoSubject::Path(quote_native(OsStr::new(named)));
            let absent = io::ErrorKind::NotFound.into();
            Error::io(IoOperation::Walk, subject, &absent)
                .with_context(who)
                .into()
        })
    }
}

impl<F: Filter> AdmittedWalk<F> {
    /// The next entry the walk read.  A walk answers for all it reaches or
    /// fails; an entry removed since its directory was listed is absent.
    ///
    /// # Errors
    /// The scope's cancellation, as a non-catchable stop; any other entry the
    /// walk could not read.
    #[allow(
        clippy::should_implement_trait,
        reason = "a stop is an error that ends the walk, not an item"
    )]
    pub fn next(&mut self) -> Settled<Option<WalkEntry>> {
        for entry in self.entries.by_ref() {
            let entry = entry.map_err(Break::from)?;
            let beneath = entry.depth() > 0;
            match entry.found.unread() {
                None => return Ok(Some(entry)),
                Some(e) if beneath && e.kind() == io::ErrorKind::NotFound => {}
                Some(e) => {
                    let subject = IoSubject::Path(quote_native(entry.shown.as_path().as_os_str()));
                    let narrow = beneath.then(|| {
                        format!(
                            "`{}` leaves nothing out: make this readable, or ask for less",
                            self.who
                        )
                    });
                    let error = Error::io(IoOperation::Walk, subject, e).with_context(self.who);
                    return Err(error.with_hints(narrow).into());
                }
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
            .map_err(|e| invalid(self.who, InvalidCause::Path((&e).into())))?)
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::path::{CwdPath, shown};
    use crate::process::{CancelCause, RootCause};
    use crate::shell::runtime::{Escape, Stop};

    fn walk(shell: &mut Shell, named: &str) -> AdmittedWalk {
        shell
            .admitted_walk(named, "walk", Walk::all)
            .unwrap()
            .expect("the root is there")
    }

    #[test]
    fn an_admitted_walk_that_is_cancelled_aborts() {
        let mut shell = crate::test_helper::core_shell();
        let owner = shell.cancel_handle();
        owner.cancel(RootCause::Cancelled);
        let mut walk = walk(&mut shell, ".");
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
        let mut shell = crate::test_helper::core_shell();
        let mut walk = walk(&mut shell, &shown(dir.path()));
        assert_eq!(walk.next().unwrap().unwrap().depth(), 0);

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
    fn an_absent_root_is_no_walk() {
        let dir = tempfile::tempdir().unwrap();
        let mut shell = crate::test_helper::core_shell();
        let missing = shown(dir.path().join("missing"));
        assert!(
            shell
                .admitted_walk(&missing, "walk", Walk::all)
                .unwrap()
                .is_none()
        );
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
            let mut shell = Shell::root(
                crate::test_helper::core_runtime().into(),
                CwdPath::new(cwd).unwrap(),
            );
            let absolute = shown(shell.resolve("file").as_path());
            for (named, expected) in [
                ("file", "file"),
                ("./file", "file"),
                ("../file", "../file"),
                ("./../file", "../file"),
                (".", "."),
                ("./", "."),
                (absolute.as_str(), absolute.as_str()),
            ] {
                let mut walk = walk(&mut shell, named);
                let entry = walk.next().unwrap().unwrap();
                assert_eq!(walk.name(&entry).unwrap(), expected, "{named}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_root_the_walk_cannot_enter_is_an_error() {
        use std::os::unix::fs::PermissionsExt;
        if rustix::process::geteuid().is_root() {
            crate::errln!("skipped: running as root");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let closed = dir.path().join("closed");
        std::fs::create_dir(&closed).unwrap();
        std::fs::set_permissions(&closed, PermissionsExt::from_mode(0o000)).unwrap();
        let mut shell = crate::test_helper::core_shell();
        let failed = walk(&mut shell, &shown(&closed)).next();
        std::fs::set_permissions(&closed, PermissionsExt::from_mode(0o700)).unwrap();
        let Err(Break::Error(error)) = failed else {
            panic!("an unenterable root is an error")
        };
        assert_eq!(error.context(), Some("walk"));
    }

    #[cfg(unix)]
    #[test]
    fn an_unnameable_entry_raises_a_contextual_error() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("file"), "").unwrap();
        let mut shell = crate::test_helper::core_shell();
        let mut walk = walk(&mut shell, &shown(dir.path()));
        assert_eq!(walk.next().unwrap().unwrap().depth(), 0);
        let mut entry = walk.next().unwrap().unwrap();
        // APFS cannot store this name; naming an entry performs no I/O.
        entry.shown =
            LexicalPath::absolute(&dir.path().join(OsStr::from_bytes(b"bad-\xff"))).unwrap();
        let Break::Error(error) = walk.name(&entry).expect_err("no string can hold the name")
        else {
            panic!("an unnameable entry is an error, not a stop");
        };
        assert!(
            matches!(error.reason, crate::fact::Reason::Invalid(f) if f.operation == "walk" && matches!(&f.cause,
            InvalidCause::Path(crate::fact::PathFailure::NotUnicode(crate::fact::PathFailureNotUnicode { shown })) if shown == &crate::text::quote_native(entry.shown.as_path().as_os_str())))
        );
    }
}
