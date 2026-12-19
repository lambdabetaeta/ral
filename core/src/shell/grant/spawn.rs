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
    /// The parent's authority verbatim: ⊤, a layer that says nothing.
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
#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::grant::freeze::PathBase;
    use crate::authority::grant::value::FsTable;
    use crate::authority::policy::FsOp;
    use crate::environ::EnvVars;
    use crate::fact::{Reason, TestCause};

    fn unexpected_profile(_: &str, _: &GrantResolver) -> Result<Grant<Resolved>, Error> {
        panic!("resolving a restriction must not look up a profile")
    }

    fn resolver_at(cwd: &str) -> GrantResolver {
        GrantResolver::at(
            EnvVars::new(),
            crate::path::CwdPath::new(cwd.into()).expect("a fixture cwd is absolute"),
        )
    }

    #[test]
    fn a_restriction_resolves_against_the_cwd_it_is_given() {
        let grant = Grant {
            fs: Some(FsTable {
                read: vec![PathBase::Cwd.path(".")],
                ..FsTable::default()
            }),
            ..Grant::default()
        };
        let layer = SpawnGrant::Restrict(grant)
            .resolve(unexpected_profile, &resolver_at("/work/proj"))
            .expect("a well-formed restriction");
        let fs = layer.fs().expect("an fs policy");
        let read: Vec<_> = fs
            .allows(FsOp::Read)
            .map(|gp| gp.written.as_str())
            .collect();
        assert_eq!(
            read,
            vec!["/work/proj"],
            "`cwd .` must name the receiving shell's cwd"
        );
    }

    fn offline() -> Grant<Resolved> {
        Grant::<Resolved> {
            net: Some(crate::authority::policy::Net::Offline),
            ..Grant::<Resolved>::root()
        }
    }

    fn tight_only(profile: &str, _: &GrantResolver) -> Result<Grant<Resolved>, Error> {
        if profile == "tight" {
            Ok(offline())
        } else {
            Err(Error::new(Reason::host(&TestCause::Plain(format!(
                "unknown profile '{profile}'; expected 'tight'"
            ))))
            .with_context("profile")
            .with_hint("check the selected project policy"))
        }
    }

    #[test]
    fn a_named_profile_uses_the_hosts_resolver() {
        let resolver = resolver_at("/work/proj");
        let layer = SpawnGrant::Profile("tight".into())
            .resolve(tight_only, &resolver)
            .expect("the host resolves `tight`");
        assert_eq!(layer, offline());
        assert!(layer.is_restrictive());
        let refusal = SpawnGrant::Profile("loose".into())
            .resolve(tight_only, &resolver)
            .expect_err("the host refuses `loose`");
        let original = tight_only("loose", &resolver).unwrap_err();
        assert_eq!(refusal.reason, original.reason);
        assert_eq!(refusal.context(), Some("profile"));
        assert_eq!(refusal.hints(), original.hints());
    }
}
