//! Read grants and resolve them against the shell's environment.

mod decode;
mod spawn;

pub(crate) use decode::decode_capability_map;
pub use decode::{read_grant, read_profile};
pub use spawn::{ProfileResolver, SpawnGrant};

use crate::authority::grant::freeze::GrantResolver;
use crate::authority::grant::value::Grant;
use crate::authority::policy::Resolved;
use crate::error::Error;
use crate::shell::runtime::Shell;

impl Shell {
    /// The environment overlay, logical cwd, session scratch and read authority
    /// used by grant resolution.
    pub fn grant_resolver(&self) -> GrantResolver {
        let env = self.dynamic_env.env_overrides().clone();
        GrantResolver::at(env, self.dynamic_env.cwd().clone())
            .with_scratch(self.scratch())
            .reading(self.dynamic_env.grants.read_region(self.baseline()))
    }

    /// Resolve a grant against this shell's environment.
    ///
    /// # Errors
    /// As [`Grant::resolve`].
    pub fn resolve_grant(&self, grant: &Grant, err_prefix: &str) -> Result<Grant<Resolved>, Error> {
        grant.resolve(err_prefix, &self.grant_resolver())
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use crate::authority::grant::freeze::PathBase;
    use crate::path::{CwdPath, fold_dots};

    #[test]
    fn a_shells_grant_resolver_uses_the_scratch_its_front_end_set() {
        let scratch = std::env::temp_dir().join("a-shells-scratch");
        let mut shell = crate::test_helper::core_shell();
        shell.set_scratch(scratch.to_str().unwrap());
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

    /// What a `.git` names is read as far as the grants in force let ral read,
    /// and where a denied one leads is not told.
    #[cfg(unix)]
    #[test]
    fn a_nested_gitdir_reads_only_what_the_grants_around_it_do() {
        use crate::authority::grant::value::{FsTable, Grant};
        use crate::test_helper::{Tree, absolute, layer, real};
        let tmp = tempfile::tempdir().unwrap();
        let tree = Tree::lay(tmp.path(), ["/work/", "/linked/", "/store/", "/bare/"]);
        let [work, linked, store] = ["/work", "/linked", "/store"].map(|p| tree.path(p));
        std::fs::write(work.join(".git"), "gitdir: ../store\n").unwrap();
        let back = work.join(".git");
        std::fs::write(store.join("gitdir"), back.to_str().unwrap()).unwrap();
        std::os::unix::fs::symlink("../bare", linked.join(".git")).unwrap();
        for (cwd, read, deny, refusal) in [
            (&work, tree.root(), None, None),
            (&work, tree.root(), Some(".git"), Some("cannot be read")),
            (&work, &work, None, Some("cannot be read")),
            (&linked, tree.root(), None, Some("bare")),
            (&linked, tree.root(), Some(".git"), Some("cannot be read")),
        ] {
            let around = Grant {
                fs: Some(FsTable {
                    read: vec![absolute(read)],
                    deny: deny
                        .map(|name| absolute(cwd.join(name)))
                        .into_iter()
                        .collect(),
                    ..FsTable::default()
                }),
                ..Grant::default()
            };
            let mut shell = crate::test_helper::core_shell();
            shell.seed_cwd(CwdPath::new(cwd.clone()).unwrap());
            let found = shell.with_layer(layer(around), |shell| {
                shell
                    .grant_resolver()
                    .resolve_path(&PathBase::Gitdir.path("."))
            });
            match (found, refusal) {
                (Ok(place), None) => {
                    let place = place.unwrap();
                    assert_eq!(real(place.as_str()), real(&store));
                }
                (Err(why), Some(told)) => {
                    let why = why.describe();
                    assert!(why.contains(told), "{told}: {why}");
                    let leads = why.contains("bare") || why.contains("store");
                    assert_eq!(leads, told == "bare", "{why}");
                }
                (found, _) => panic!("{refusal:?}: {found:?}"),
            }
        }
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
