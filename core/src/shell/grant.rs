//! Read grants and resolve them against the shell's environment.

mod decode;
mod spawn;

pub(crate) use decode::decode_capability_map;
pub use decode::{read_grant, read_profile};
pub use spawn::{ProfileResolver, SpawnGrant};

use crate::authority::grant::freeze::GrantResolver;
use crate::authority::grant::value::Grant;
use crate::authority::policy::Resolved;
use crate::environ::EnvVars;
use crate::error::Error;
use crate::shell::runtime::Shell;

impl Shell {
    /// The environment overlay, logical cwd and session scratch used by grant resolution.
    pub(crate) fn grant_resolver(&self) -> GrantResolver {
        self.grant_resolver_with_env(self.dynamic_env.env_overrides().clone())
    }

    fn grant_resolver_with_env(&self, env: EnvVars) -> GrantResolver {
        GrantResolver::at(env, self.dynamic_env.cwd().clone()).with_scratch(self.scratch())
    }

    /// Resolve a grant against this shell's environment.
    ///
    /// # Errors
    /// As [`Grant::resolve`].
    pub fn resolve_grant(&self, grant: &Grant, err_prefix: &str) -> Result<Grant<Resolved>, Error> {
        grant.resolve(err_prefix, &self.grant_resolver())
    }

    /// Resolve using `env` as the overlay without installing it. Host fallback,
    /// cwd and scratch are unchanged.
    ///
    /// # Errors
    /// As [`Grant::resolve`].
    pub fn resolve_grant_with_env(
        &self,
        grant: &Grant,
        err_prefix: &str,
        env: EnvVars,
    ) -> Result<Grant<Resolved>, Error> {
        grant.resolve(err_prefix, &self.grant_resolver_with_env(env))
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
