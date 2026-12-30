//! Read grants and resolve them against the shell's environment.

mod decode;
mod spawn;

pub(crate) use decode::decode_capability_map;
pub use decode::{read_grant, read_profile};
pub use spawn::{NamedProfile, SpawnGrant};

use crate::authority::grant::freeze::GrantResolver;
use crate::authority::grant::value::Grant;
use crate::authority::policy::Layer;
use crate::error::Error;
use crate::shell::runtime::Shell;

impl Shell {
    /// The environment overlay, logical cwd, session scratch and the authority of
    /// the grants in force, used by grant resolution.
    pub fn grant_resolver(&self) -> GrantResolver {
        let env = self.dynamic_env.env_overrides().clone();
        GrantResolver::at(env, self.dynamic_env.cwd().clone())
            .with_scratch(self.scratch())
            .reading(self.dynamic_env.grants.read_region(self.baseline()))
            .within(&self.dynamic_env.grants, self.session.ceiling_len)
            .with_rewritable(self.session.written_before.clone())
    }

    /// The resolver for what the host states, such as a named profile.
    ///
    /// # Errors
    /// A working folder whose walk fails.
    pub fn host_resolver(&self) -> Result<GrantResolver, Error> {
        self.grant_resolver().for_host()
    }

    /// Resolve a grant against this shell's environment.
    ///
    /// # Errors
    /// As [`Grant::resolve`].
    pub fn resolve_grant(&self, grant: &Grant, err_prefix: &str) -> Result<Layer, Error> {
        grant.resolve(err_prefix, &self.grant_resolver())
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use crate::authority::grant::freeze::PathBase;
    #[cfg(unix)]
    use crate::authority::grant::freeze::{GrantResolver, WrittenPath};
    #[cfg(unix)]
    use crate::authority::grant::value::{Grant, Side, listed};
    #[cfg(unix)]
    use crate::authority::policy::{FsAllow, FsOp};
    #[cfg(unix)]
    use crate::environ::EnvVars;
    #[cfg(unix)]
    use crate::path::Excluded;
    #[cfg(unix)]
    use crate::path::XdgKind;
    use crate::path::{CwdPath, fold_dots};
    #[cfg(unix)]
    use crate::shell::{
        grant::{NamedProfile, SpawnGrant},
        runtime::Shell,
    };
    #[cfg(unix)]
    use crate::test_helper::{Tree, absolute, layer, real};

    #[test]
    fn a_shells_grant_resolver_uses_the_scratch_its_front_end_set() {
        let scratch = std::env::temp_dir().join("a-shells-scratch");
        let mut shell = crate::test_helper::core_shell();
        shell.set_scratch(scratch.to_str().unwrap()).unwrap();
        let path = shell
            .grant_resolver()
            .resolve_path(&PathBase::Scratch.path("."))
            .unwrap()
            .unwrap();
        assert_eq!(path.as_str(), fold_dots(&scratch).to_string_lossy());
        let bare = crate::test_helper::core_shell();
        let err = bare
            .grant_resolver()
            .resolve_path(&PathBase::Scratch.path("."))
            .unwrap_err();
        assert!(err.describe().contains("no scratch directory"), "{err:?}");
    }

    /// What a `.git` names is read as far as the grants in force let ral read. Where they
    /// do not, an allowance names nothing, and an exclusion is refused, not telling where
    /// it leads.
    #[cfg(unix)]
    #[test]
    fn a_nested_gitdir_reads_only_what_the_grants_around_it_do() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = Tree::lay(tmp.path(), ["/work/", "/linked/", "/store/", "/bare/"]);
        let [work, linked, store] = ["/work", "/linked", "/store"].map(|p| tree.path(p));
        std::fs::write(work.join(".git"), "gitdir: ../store\n").unwrap();
        std::fs::write(store.join("config"), "[core]\nworktree = ../work\n").unwrap();
        std::os::unix::fs::symlink("../bare", linked.join(".git")).unwrap();
        for (cwd, read, deny, refusal) in [
            (&work, tree.root(), None, None),
            (&work, tree.root(), Some(".git"), Some("cannot be read")),
            (&work, &work, None, Some("cannot be read")),
            (&linked, tree.root(), None, Some("bare")),
            (&linked, tree.root(), Some(".git"), Some("cannot be read")),
        ] {
            let around = Grant {
                allow: Side {
                    read: listed([absolute(read)]),
                    ..Side::default()
                },
                deny: Side {
                    read: listed(deny.map(|name| absolute(cwd.join(name)))),
                    ..Side::default()
                },
            };
            let mut shell = crate::test_helper::core_shell();
            shell.seed_cwd(CwdPath::new(cwd.clone()).unwrap());
            let git = PathBase::Gitdir.path(".");
            let denying = Grant {
                deny: Side {
                    read: listed([git.clone()]),
                    ..Side::default()
                },
                ..Grant::default()
            };
            let (allowed, denied, moored) = shell.with_layer(layer(around), |shell| {
                let at = shell.grant_resolver();
                let denied = at.walked::<Excluded>(&git);
                (at.resolve_path(&git), denied, denying.moored(&at))
            });
            assert_eq!(moored.is_err(), refusal.is_some());
            let Some(told) = refusal else {
                let place = allowed.unwrap().unwrap();
                assert_eq!(real(place.as_str()), real(&store));
                continue;
            };
            assert_eq!(allowed.ok(), (told != "bare").then_some(None));
            let why = denied.err().unwrap().describe();
            assert!(why.contains(told), "{told}: {why}");
            let leads = why.contains("bare") || why.contains("store");
            assert_eq!(leads, told == "bare", "{why}");
        }
    }

    /// A shell at `/work`, where the link `notes` leads to `/work/aside`.
    #[cfg(unix)]
    fn linked() -> (tempfile::TempDir, Tree, Shell) {
        let tmp = tempfile::tempdir().unwrap();
        let tree = Tree::lay(tmp.path(), ["/work/sub/", "/work/aside/", "/other/"]);
        std::os::unix::fs::symlink("../aside", tree.path("/work/sub/notes")).unwrap();
        std::os::unix::fs::symlink("aside", tree.path("/work/link")).unwrap();
        let mut shell = crate::test_helper::core_shell();
        shell.seed_cwd(CwdPath::new(tree.path("/work/sub")).unwrap());
        (tmp, tree, shell)
    }

    /// A grant that reads `read` and writes `write`.
    #[cfg(unix)]
    fn files(read: &[WrittenPath], write: &[WrittenPath]) -> Grant {
        Grant {
            allow: Side {
                read: listed(read.to_vec()),
                write: listed(write.to_vec()),
                ..Side::default()
            },
            ..Grant::default()
        }
    }

    /// `grant` is refused in `shell`, written there or as what a child is born under.
    #[cfg(unix)]
    fn refused(shell: &mut Shell, grant: &Grant) -> bool {
        let named: NamedProfile = |name| Ok(files(&[PathBase::Cwd.path(name)], &[]));
        let restrict = SpawnGrant::Restrict(Box::new(grant.clone()));
        let refused = shell.resolve_grant(grant, "grant").err();
        if let Some(why) = &refused {
            let why = why.describe();
            assert!(why.contains("a confined program could change"), "{why}");
        }
        assert_eq!(
            shell.grants_under(&restrict, named).is_err(),
            refused.is_some()
        );
        // The folder is never trusted by a profile; elsewhere it is led as a grant is.
        let notes = SpawnGrant::Profile("notes".into());
        assert!(shell.grants_under(&notes, named).is_err());
        let beside = files(&[PathBase::Cwd.path("../link")], &[]);
        let profile = SpawnGrant::Profile("../link".into());
        assert_eq!(
            shell.grants_under(&profile, named).is_err(),
            shell.resolve_grant(&beside, "grant").is_err()
        );
        refused.is_some()
    }

    /// Where nothing above lets the link be written, or everything may be written, it is followed.
    #[cfg(unix)]
    #[test]
    fn a_nested_grant_is_led_by_what_those_above_let_be_written() {
        let (_tmp, tree, mut shell) = linked();
        let notes = PathBase::Cwd.path("notes");
        let at = |place: &str| absolute(real(tree.path(place)).to_string());
        let inner = files(std::slice::from_ref(&notes), &[]);
        assert!(!refused(&mut shell, &inner));
        for (outer, led) in [("/work", true), ("/other", false)] {
            let outer = layer(files(&[], &[at(outer)]));
            shell.with_layer(outer, |shell| assert_eq!(refused(shell, &inner), led));
        }
        let everywhere = layer(files(&[], &[PathBase::Absolute.path("/")]));
        shell.with_layer(everywhere, |shell| assert!(!refused(shell, &inner)));
        shell.with_layer(layer(files(&[], &[at("/work")])), |shell| {
            // Its own programs write a part of that, which excuses no path to the rest.
            assert!(refused(
                shell,
                &files(std::slice::from_ref(&notes), &[PathBase::Cwd.path(".")])
            ));
            let named = files(&[notes.clone(), at("/work/aside")], &[]);
            assert!(shell.resolve_grant(&named, "grant").is_ok());
            // A grant between takes nothing back: programs above it have run.
            shell.with_layer(layer(files(&[at("/")], &[])), |shell| {
                assert!(refused(shell, &inner));
            });
        });
    }

    /// As exarch says of the folder that it works in, which a move elsewhere neither forgets nor
    /// changes.
    #[cfg(unix)]
    #[test]
    fn no_link_is_followed_where_an_earlier_run_may_have_written() {
        let (_tmp, tree, mut shell) = linked();
        shell.set_written_before().unwrap();
        let inner = files(&[PathBase::Cwd.path("notes")], &[]);
        assert!(refused(&mut shell, &inner));
        let there = files(&[absolute(tree.path("/work/sub/notes"))], &[]);
        shell.seed_cwd(CwdPath::new(tree.path("/work")).unwrap());
        assert!(shell.resolve_grant(&there, "grant").is_err());
        let here = files(&[PathBase::Cwd.path("link")], &[]);
        assert!(shell.resolve_grant(&here, "grant").is_ok());
    }

    /// What is printed is denied to a nested grant though the scratch is reached by a link that
    /// the grant above it lets be written.
    #[cfg(unix)]
    #[test]
    fn a_link_on_the_way_to_the_scratch_refuses_no_grant() {
        let (_tmp, tree, mut shell) = linked();
        shell
            .set_scratch(tree.path("/work/sub/notes/scratch").to_str().unwrap())
            .unwrap();
        let above = layer(files(
            &[],
            &[absolute(real(tree.path("/work")).to_string())],
        ));
        shell.with_layer(above, |shell| {
            shell.narrow(layer(files(&[], &[]))).unwrap();
            shell
                .dynamic_env
                .grants
                .remove(shell.dynamic_env.grants.len() - 1);
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_profile_reads_the_machine_and_a_restriction_the_shell() {
        let named: NamedProfile = |_| Ok(files(&[PathBase::Xdg(XdgKind::Cache).path(".")], &[]));
        let mut shell = crate::test_helper::core_shell();
        let machine = GrantResolver::at(EnvVars::new(), shell.grant_resolver().cwd().clone())
            .resolve_path(&PathBase::Xdg(XdgKind::Cache).path("."))
            .unwrap()
            .unwrap();
        let moved = format!("{}/a-shells-cache", std::env::var("HOME").unwrap());
        shell.set_env_var("XDG_CACHE_HOME", &moved).unwrap();
        let reads = |grant: SpawnGrant| {
            let layer = grant.resolve(named, &shell.grant_resolver()).unwrap();
            let read = layer.files.allows(FsOp::Read).filter_map(FsAllow::stated);
            read.map(|at| at.written.as_str().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            reads(SpawnGrant::Profile("cache".into())),
            [machine.as_str()]
        );
        let here = named("cache").unwrap();
        assert_eq!(reads(SpawnGrant::Restrict(Box::new(here))), [moved]);
    }

    #[test]
    fn a_shells_grant_resolver_snapshots_its_overlay_and_logical_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let home = root.join("home");
        let cwd = root.join("cwd");
        let mut shell = crate::test_helper::core_shell();
        shell.set_env_var("HOME", home.to_str().unwrap()).unwrap();
        shell.seed_cwd(CwdPath::new(cwd.clone()).unwrap());
        let resolver = shell.grant_resolver();
        shell.set_env_var("HOME", root.to_str().unwrap()).unwrap();
        shell.seed_cwd(CwdPath::new(root.to_path_buf()).unwrap());
        for (written, expected) in [
            (PathBase::Home.path("."), home),
            (PathBase::Cwd.path("."), cwd),
        ] {
            let path = resolver.resolve_path(&written).unwrap().unwrap();
            assert_eq!(path.as_str(), fold_dots(&expected).to_string_lossy());
        }
    }
}
