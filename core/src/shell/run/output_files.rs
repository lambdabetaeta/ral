//! What a run printed beyond what its reader shows, kept as files in a folder of
//! the session's scratch, which go with it.
//!
//! They are made as `temp-file` makes its own: under the session's grants, and
//! at a name that nobody had. They may hold whatever the session can read, so
//! [`Shell::narrow`] puts them out of reach of all that reads less.

use crate::authority::grant::freeze::PathBase;
use crate::authority::grant::value::{Grant, Side, listed};
use crate::authority::policy::{Extension, FsOp, GrantStack, Layer};
use crate::error::Error;
use crate::path::{Dir, EntryName, LeafMode, Located, Visibility, Writing, utf8, walk};
use crate::shell::runtime::Shell;
use std::io::Write as _;

const FOLDER: &str = "output";

impl Shell {
    /// Keep `bytes` in a fresh file, and name it; `None` where that cannot be.
    pub(super) fn keep(&self, bytes: &[u8]) -> Option<String> {
        let target = self.kept()?.absent(EntryName::fresh("").ok()?);
        let target = self.writable(target)?;
        let name = utf8(target.real().as_path()).ok()?.to_owned();
        let mut file = target.stage_vacant(Visibility::Private).ok()?;
        file.file().write_all(bytes).ok()?;
        file.install_vacant().ok()?;
        Some(name)
    }

    /// Narrow this session by `layer`, and what its runs printed goes with the
    /// files that the layer takes away.
    ///
    /// # Errors
    /// As [`Self::less_kept`].
    pub(crate) fn narrow(&mut self, layer: Layer) -> Result<(), Error> {
        let layer = if layer.files.is_any() {
            layer
        } else {
            layer.extend(self.less_kept()?)
        };
        self.push_session_capabilities(layer);
        Ok(())
    }

    /// Narrow a resumed session by what narrowed it before, perhaps over another
    /// scratch.
    ///
    /// # Errors
    /// As [`Self::less_kept`].
    pub(crate) fn narrow_again(&mut self, recorded: GrantStack) -> Result<(), Error> {
        let (folder, less) = (self.kept(), self.less_kept()?);
        let confines = !recorded.fs_is_top();
        self.meet_session_capabilities(recorded);
        if confines && folder.is_none_or(|dir| self.admits_fs(FsOp::Read, dir.trace())) {
            self.push_session_capabilities(Layer::root().extend(less));
        }
        Ok(())
    }

    /// The exclusion of what this session's runs printed.
    ///
    /// # Errors
    /// The folder cannot be denied: its place cannot be resolved.
    fn less_kept(&self) -> Result<Extension, Error> {
        // A deny masks from a program only what is there when it starts.
        let _ = self.kept();
        let folder = self.scratch().map(|_| PathBase::Scratch.path(FOLDER));
        Grant {
            deny: Side {
                read: listed(folder),
                ..Side::default()
            },
            ..Grant::default()
        }
        .resolve_extension("grant", &self.grant_resolver())
        .map_err(|error| {
            error.with_hint(
                "what this session printed is kept in its scratch, out of reach of any \
                 narrower grant; that folder cannot be denied here, so nothing ran under the \
                 grant. The scratch must be an absolute path that can be reached",
            )
        })
    }

    /// The folder, made if there is none. A link is neither it nor the scratch.
    fn kept(&self) -> Option<Dir> {
        let scratch = walk(&self.resolve(self.scratch()?), LeafMode::NoFollow).ok()?;
        let scratch = self.writable(scratch)?.into_dir().ok()?;
        let name = EntryName::parse(FOLDER.as_ref()).ok()?;
        // Another agent may be the one that makes it.
        let _ = (self.writable(scratch.absent(name.clone()))?).create_dir(Visibility::Private);
        scratch.open_dir(&name).ok()
    }

    fn writable(&self, located: Located) -> Option<Located<Writing>> {
        let grants = &self.dynamic_env.grants;
        grants.judge::<Writing, _>(self.baseline(), located).ok()
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::utf8;
    use crate::authority::grant::freeze::PathBase;
    use crate::authority::grant::value::{AnyWord, Grant, Side, listed};
    use crate::path::Reading;
    use crate::shell::grant::SpawnGrant;
    use crate::shell::runtime::Shell;
    use crate::test_helper::core_shell;
    use std::path::Path;
    use std::sync::Arc;

    fn scratched() -> (tempfile::TempDir, Shell) {
        let scratch = tempfile::tempdir().unwrap();
        let mut shell = core_shell();
        shell.set_scratch(scratch.path().to_str().unwrap());
        (scratch, shell)
    }

    fn entries(dir: &Path) -> usize {
        std::fs::read_dir(dir).unwrap().count()
    }

    #[test]
    fn what_is_kept_is_whole_and_alone_in_the_scratch() {
        let (scratch, shell) = scratched();
        let file = shell.keep(b"all of it").expect("the scratch is writable");
        assert_eq!(std::fs::read(&file).unwrap(), b"all of it");
        assert_eq!(entries(&scratch.path().join(super::FOLDER)), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn nothing_is_kept_where_the_grant_does_not_let_the_session_write() {
        let (scratch, mut shell) = scratched();
        let nothing = crate::authority::policy::Layer::default();
        let kept = shell.with_layer(nothing, |shell| shell.keep(b"text"));
        assert_eq!((kept, entries(scratch.path())), (None, 0));
    }

    /// Whatever narrows a session: what it printed is as secret as all it may read.
    #[test]
    fn whoever_reads_less_reads_nothing_that_was_kept_and_keeps_nothing() {
        let (scratch, mut shell) = scratched();
        let file = shell.keep(b"text").expect("the scratch is writable");
        let looks = |shell: &mut Shell| {
            let read = shell.locate::<Reading>(&shell.resolve(&file)).is_ok();
            (read, shell.keep(b"text").is_some())
        };
        assert_eq!(looks(&mut shell), (true, true));
        let here = PathBase::Absolute.path(utf8(scratch.path()).unwrap());
        let files = Grant {
            allow: Side {
                read: listed([here.clone()]),
                write: listed([here]),
                ..Side::default()
            },
            ..Grant::default()
        };
        let offline = Grant {
            deny: Side {
                net: Some(vec![AnyWord::Any]),
                ..Side::default()
            },
            ..Grant::default()
        };
        for (grant, reaches) in [(files, false), (offline, true)] {
            let image = shell.marshal(&SpawnGrant::Restrict(Box::new(grant.clone())));
            let runtime = Arc::clone(&shell.session.runtime);
            let mut child =
                Shell::child_of(runtime, &image, |_, _| unreachable!("no profile")).unwrap();
            assert_eq!(looks(&mut child), (reaches, reaches), "a spawn");
            let layer = shell.resolve_grant(&grant, "test").unwrap();
            let at = shell.dynamic_env.grants.len();
            shell.narrow(layer).unwrap();
            assert_eq!(looks(&mut shell), (reaches, reaches), "a block");
            shell.dynamic_env.grants.remove(at);
        }
    }

    /// Were it narrowed all the same, it could read what it is to be kept from.
    #[test]
    fn a_session_whose_scratch_cannot_be_denied_is_not_narrowed() {
        let mut shell = core_shell();
        shell.set_scratch("not/absolute");
        let before = shell.dynamic_env.grants.len();
        let nothing = crate::authority::policy::Layer::default();
        let error = shell.narrow(nothing).unwrap_err();
        assert!(
            format!("{error:?}").contains("nothing ran under"),
            "{error:?}"
        );
        assert_eq!(shell.dynamic_env.grants.len(), before);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_place_of_the_scratch_leads_nowhere() {
        let (scratch, mut shell) = scratched();
        let [elsewhere, link] = ["elsewhere", "link"].map(|name| scratch.path().join(name));
        std::fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
        shell.set_scratch(link.to_str().unwrap());
        assert_eq!((shell.keep(b"text"), entries(&elsewhere)), (None, 0));
    }
}
