//! A spawn grant is resolved in the receiving shell's environment.

use crate::authority::grant::freeze::GrantResolver;
use crate::authority::grant::value::Grant;
use crate::authority::policy::Layer;
use crate::data::datum::Datum;
use crate::error::Error;
use crate::protocol::RecordedGrants;
use crate::shell::runtime::Shell;

/// The grant that a host means by the name of a profile.
pub type NamedProfile = fn(&str) -> Result<Grant, Error>;

/// A spawn's grant, as it crosses to a child that has not yet resolved it.
#[derive(Debug, Clone, PartialEq, Eq, Datum)]
pub enum SpawnGrant {
    /// The neutral layer, preserving inherited authority.
    Inherit,
    /// A named profile supplied by the host.
    Profile(String),
    Restrict(Box<Grant>),
}

impl SpawnGrant {
    /// Resolve the layer the child will push.
    ///
    /// # Errors
    /// A refusal from `named_profile` or [`Grant::resolve`].
    pub fn resolve(
        &self,
        named_profile: NamedProfile,
        resolver: &GrantResolver,
    ) -> Result<Layer, Error> {
        match self {
            Self::Inherit => Ok(Layer::root()),
            Self::Profile(name) => {
                named_profile(name)?.resolve(&format!("profile {name}"), &resolver.for_host()?)
            }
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
        named_profile: NamedProfile,
    ) -> Result<(), Error> {
        let layer = self.resolve(named_profile, &shell.grant_resolver())?;
        shell.narrow(layer)
    }
}

impl Shell {
    /// What a child born here under `grant` would be given.
    ///
    /// # Errors
    /// As [`SpawnGrant::resolve`].
    pub fn grants_under(
        &mut self,
        grant: &SpawnGrant,
        named_profile: NamedProfile,
    ) -> Result<RecordedGrants, Error> {
        let layer = grant.resolve(named_profile, &self.grant_resolver())?;
        Ok(self.with_layer(layer, |shell| RecordedGrants::seal(shell.recorded_grants())))
    }
}

// Unix-only: a resolved `cwd` uses `\` separators on Windows.
// Unix-only: a resolved `cwd` uses `\` separators on Windows.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::authority::grant::freeze::PathBase;
    use crate::authority::grant::value::{Item, Side, listed};
    use crate::authority::policy::{FsAllow, FsOp};

    fn tight_only(profile: &str) -> Result<Grant, Error> {
        if profile == "tight" {
            Ok(offline())
        } else {
            Err(Error::new(crate::fact::Reason::raised(
                std::num::NonZeroU8::MIN,
                profile,
            )))
        }
    }

    fn offline() -> Grant {
        let deny = Side {
            net: Some(vec![Item::Any]),
            ..Side::default()
        };
        Grant {
            deny,
            ..Grant::default()
        }
    }

    /// A restriction is resolved where it arrives; a profile by the host.
    #[test]
    fn a_spawn_grant_resolves_in_the_receiving_shell() {
        let cwd = crate::path::CwdPath::new("/work/proj".into()).unwrap();
        let resolver = GrantResolver::at(crate::environ::EnvVars::new(), cwd);
        let resolve = |grant: SpawnGrant| grant.resolve(tight_only, &resolver);
        let here = Grant {
            allow: Side {
                read: listed([PathBase::Cwd.path(".")]),
                ..Side::default()
            },
            ..Grant::default()
        };
        let layer = resolve(SpawnGrant::Restrict(Box::new(here))).unwrap();
        let read = layer.files.allows(FsOp::Read);
        assert_eq!(
            read.filter_map(FsAllow::stated)
                .map(|at| at.written.as_str())
                .collect::<Vec<_>>(),
            ["/work/proj"]
        );
        assert_eq!(
            resolve(SpawnGrant::Profile("tight".into())).unwrap(),
            crate::test_helper::layer(offline())
        );
        assert!(resolve(SpawnGrant::Profile("loose".into())).is_err());
        assert_eq!(resolve(SpawnGrant::Inherit).unwrap(), Layer::root());
    }
}
