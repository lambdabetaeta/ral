//! Working-directory changes apply to the shell, not its host process.

use super::Shell;
use crate::fact::{InvalidCause, IoOperation};
use crate::path::{CwdPath, Dir, Reading};
use crate::shell::runtime::Error;
use std::path::Path;

impl Shell {
    /// The shell's logical working directory.
    pub fn cwd(&self) -> &Path {
        self.dynamic_env.cwd().as_path()
    }

    /// Set the shell's working directory without changing the process cwd.
    pub fn seed_cwd(&mut self, cwd: CwdPath) {
        self.dynamic_env.cwd = cwd;
    }

    /// Enter a lexical cwd scope without requiring `chdir` authority.
    pub(crate) fn enter_cwd(&mut self, dir: CwdPath) -> CwdPath {
        std::mem::replace(&mut self.dynamic_env.cwd, dir)
    }

    /// Put back a cell [`Self::enter_cwd`] saved, undoing every `cd` since.
    pub(crate) fn restore_cwd(&mut self, saved: CwdPath) {
        self.dynamic_env.cwd = saved;
    }

    /// Move the cwd to the directory `target` names, resolved as every path
    /// builtin resolves (see [`Self::resolve`]): the cwd is where the walk of
    /// it lands.
    ///
    /// # Errors
    /// If the grant refuses the target (or it names a reserved device), the
    /// resolved target cannot be walked, is not a directory, or is no working
    /// directory ([`CwdPath`]).
    pub(crate) fn apply_chdir(&mut self, target: &str) -> Result<(), Error> {
        let resolved = self.resolve(target);
        let dir = self.locate_for::<Reading, Dir>(IoOperation::Chdir, &resolved)?;
        let cwd = CwdPath::new(dir.real().as_path().to_path_buf())
            .map_err(|e| Error::invalid("cd", InvalidCause::Path((&e).into())))?;
        self.dynamic_env.cwd = cwd;
        Ok(())
    }

    /// Resolve `path` against the effective cwd, minting a
    /// [`crate::path::LexicalPath`] that the fs guards consume directly; a
    /// caller that opens the file takes `.into_inner()` / `.as_path()`.
    pub fn resolve(&self, path: &str) -> crate::path::LexicalPath {
        self.dynamic_env.resolver().resolve(path)
    }

    /// [`Self::resolve`] for a path the host already holds, taken as it is:
    /// see [`crate::path::Resolver::anchor`].
    pub fn anchor(&self, path: &std::path::Path) -> crate::path::LexicalPath {
        self.dynamic_env.resolver().anchor(path)
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::grant::value::{Grant, Side, listed};
    use crate::fact::{IoSubject, Observed, Reason, Resource};
    use crate::path::shown;
    use crate::shell::runtime::CapturePolicy;
    use crate::test_helper::{absolute, core_shell, layer, real};

    #[test]
    fn a_failed_chdir_names_its_path_and_does_not_move() {
        let mut shell = core_shell();
        let before = shell.cwd().to_path_buf();
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("file");
        std::fs::write(&file, b"not a directory").unwrap();
        for path in [file, tmp.path().join("absent")] {
            let asked = shown(&path);
            let error = shell.apply_chdir(&asked).unwrap_err();
            let Reason::Io(failure) = &error.reason else {
                panic!("an I/O refusal, got {error}")
            };
            let subject = IoSubject::Path(crate::text::quote_native(asked.as_ref()));
            assert_eq!(
                (failure.operation, &failure.subject),
                (IoOperation::Chdir, &subject)
            );
            assert_eq!(shell.cwd(), before);
        }
    }

    /// `cd a/b` is `cd a; cd b`: `..` after a file or an absent name is no
    /// directory, and after a link is the parent of its target.
    #[test]
    fn a_chdir_walks_its_dots_as_the_kernel_does() {
        let mut shell = core_shell();
        let before = shell.cwd().to_path_buf();
        let tmp = tempfile::tempdir().unwrap();
        let root = real(tmp.path()).as_path().to_path_buf();
        std::fs::write(root.join("file"), b"").unwrap();
        for path in ["file/..", "absent/.."] {
            shell.apply_chdir(&shown(root.join(path))).unwrap_err();
            assert_eq!(shell.cwd(), before, "{path}");
        }
        #[cfg(unix)]
        {
            std::fs::create_dir_all(root.join("real/deep/x")).unwrap();
            std::os::unix::fs::symlink("real/deep/x", root.join("ln")).unwrap();
            shell.apply_chdir(&shown(root.join("ln/.."))).unwrap();
            assert_eq!(shell.cwd(), root.join("real/deep"));
        }
    }

    /// Denied, or allowed by nothing, a directory is neither entered nor left
    /// unrecorded; one reached through a link is not disclosed.
    #[test]
    fn a_refused_chdir_records_a_check_and_does_not_move() {
        let tmp = tempfile::tempdir().unwrap();
        let root = real(tmp.path()).as_path().to_path_buf();
        let [allowed, denied, outside] =
            ["allowed", "denied", "outside"].map(|name| root.join(name));
        for dir in [&allowed, &denied.join("undisclosed"), &outside] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let policy = layer(Grant {
            allow: Side {
                read: listed([absolute(&allowed), absolute(&denied)]),
                ..Side::default()
            },
            deny: Side {
                read: listed([absolute(&denied)]),
                ..Side::default()
            },
        });
        #[allow(unused_mut, reason = "a link is made on Unix alone")]
        let mut refusals = vec![(shown(&denied), false), (shown(&outside), true)];
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(denied.join("undisclosed"), allowed.join("link")).unwrap();
            refusals.push(("link".into(), false));
        }
        core_shell().with_layer(policy, |shell| {
            shell.apply_chdir(&shown(&allowed)).unwrap();
            for (path, missing) in refusals {
                let scope = shell.local.audit.open(CapturePolicy::Off);
                let error = shell.apply_chdir(&path).unwrap_err();
                let trail = shell.local.audit.close(scope);
                assert!(
                    matches!(&error.reason, Reason::Denied(d) if d.missing_allowance() == missing),
                    "{error}"
                );
                assert_eq!(shell.cwd(), allowed);
                let [seen] = &trail[..] else {
                    panic!("one check for {path}: {trail:?}")
                };
                let Observed::Check(check) = &seen.what else {
                    panic!("a check, got {seen:?}")
                };
                assert_eq!(
                    (check.resource, &*check.fields["op"]),
                    (Resource::Fs, "read")
                );
                assert!(
                    !format!("{error} {check:?}").contains("undisclosed"),
                    "{error}"
                );
            }
        });
    }
}
