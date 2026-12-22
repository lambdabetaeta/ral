//! A spawn grant is resolved in the receiving shell's environment.

use crate::authority::grant::freeze::GrantResolver;
use crate::authority::grant::value::Grant;
use crate::authority::policy::Resolved;
use crate::error::Error;
use crate::shell::runtime::Shell;
use crate::variant;

/// Resolve a named host profile in the receiving shell's environment.
pub type ProfileResolver = fn(&str, &GrantResolver) -> Result<Grant<Resolved>, Error>;

/// A spawn's grant, as it crosses to a child that has not yet resolved it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnGrant {
    /// The neutral layer, preserving inherited authority.
    Inherit,
    /// A named profile supplied by the host.
    Profile(String),
    Restrict(Grant),
}

variant!(SpawnGrant {
    Inherit: "inherit",
    Profile(String): "profile",
    Restrict(Grant): "restrict",
});

impl SpawnGrant {
    /// Resolve the layer the child will push.
    ///
    /// # Errors
    /// A refusal from `resolve_profile` or [`Grant::resolve`].
    pub fn resolve(
        &self,
        resolve_profile: ProfileResolver,
        resolver: &GrantResolver,
    ) -> Result<Grant<Resolved>, Error> {
        match self {
            Self::Inherit => Ok(Grant::<Resolved>::root()),
            Self::Profile(name) => resolve_profile(name, resolver),
            Self::Restrict(grant) => grant.resolve("grant", resolver),
        }
    }

    /// Resolve and push a layer in `shell`.
    ///
    /// # Errors
    /// As [`Self::resolve`].
    pub(crate) fn push_onto(
        &self,
        shell: &mut Shell,
        resolve_profile: ProfileResolver,
    ) -> Result<(), Error> {
        let layer = self.resolve(resolve_profile, &shell.grant_resolver())?;
        shell.push_session_capabilities(layer);
        Ok(())
    }
}

// Unix-only: a resolved `cwd` uses `\` separators on Windows.
// Unix-only: a resolved `cwd` uses `\` separators on Windows.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::authority::grant::freeze::PathBase;
    use crate::authority::grant::value::FsTable;
    use crate::authority::policy::{FsOp, Net};

    fn tight_only(profile: &str, _: &GrantResolver) -> Result<Grant<Resolved>, Error> {
        if profile == "tight" {
            Ok(offline())
        } else {
            Err(Error::new(crate::fact::Reason::raised(profile)))
        }
    }

    fn offline() -> Grant<Resolved> {
        Grant::<Resolved> {
            net: Some(Net::Offline),
            ..Grant::<Resolved>::root()
        }
    }

    /// A restriction is resolved where it arrives; a profile by the host.
    #[test]
    fn a_spawn_grant_resolves_in_the_receiving_shell() {
        let cwd = crate::path::CwdPath::new("/work/proj".into()).unwrap();
        let resolver = GrantResolver::at(crate::environ::EnvVars::new(), cwd);
        let resolve = |grant: SpawnGrant| grant.resolve(tight_only, &resolver);
        let here = Grant {
            fs: Some(FsTable {
                read: vec![PathBase::Cwd.path(".")],
                ..FsTable::default()
            }),
            ..Grant::default()
        };
        let layer = resolve(SpawnGrant::Restrict(here)).unwrap();
        let read = layer.fs().expect("an fs policy").allows(FsOp::Read);
        assert_eq!(
            read.map(|at| at.written.as_str()).collect::<Vec<_>>(),
            ["/work/proj"]
        );
        assert_eq!(
            resolve(SpawnGrant::Profile("tight".into())).unwrap(),
            offline()
        );
        assert!(resolve(SpawnGrant::Profile("loose".into())).is_err());
        assert_eq!(
            resolve(SpawnGrant::Inherit).unwrap(),
            Grant::<Resolved>::root()
        );
    }
}
