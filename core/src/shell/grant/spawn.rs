//! How a spawn's grant reaches a child that has not yet resolved it.
//!
//! A restriction crosses unfrozen: a `cwd` place in a grant names the cwd of
//! the shell that grant governs, the child's and never the spawn site's, so
//! the freeze belongs where the child's cwd is.  Hence a [`Grant`] here
//! and not a [`Grant<Resolved>`], whose spellings are resolved by construction.

use crate::authority::grant::freeze::FreezeCtx;
use crate::authority::grant::value::Grant;
use crate::authority::policy::Resolved;
use crate::error::Error;
use crate::shell::runtime::Shell;
use crate::variant;

/// A base tag and the anchor to freeze it against (the child's cwd and
/// scratch), in; one [`Grant<Resolved>`] out.
///
/// Pushed onto the spawned shell's stack rather than folded against what it
/// already carries: the stack itself is the meet, so the child's own ceiling
/// only needs to be resolved, not composed here. Evaluated where the host's
/// own capability vocabulary lives, since core carries no base-tag lexicon. A
/// field of [`crate::engine::EngineInstaller`] rather than a registered hook:
/// an installer is chosen at `Attach`, before a parent is read, so the policy
/// can be demanded of every host that dresses an engine
/// instead of left in a slot one of them might forget to fill.
pub type GrantNarrower = fn(&str, &FreezeCtx) -> Result<Grant<Resolved>, Error>;

/// A spawn's grant, as it crosses to a child that has not yet resolved it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnGrant {
    /// The parent's authority verbatim: ⊤, a layer that says nothing.
    Inherit,
    /// A bake-in base, by name; core has no lexicon for it, so the host's
    /// narrower resolves it.
    Base(String),
    /// A restriction, unfrozen: frozen against the child's own cwd, never the
    /// spawn site's.
    Restrict(Grant),
}

variant!(SpawnGrant {
    Inherit: "inherit",
    Base(String): "base",
    Restrict(Grant): "restrict",
});

impl SpawnGrant {
    /// The one layer a spawn pushes, frozen against `ctx`.
    ///
    /// # Errors
    /// Whatever `narrow` refuses a base with, or the freeze's refusal of a
    /// restriction.
    pub fn layer(&self, narrow: GrantNarrower, ctx: &FreezeCtx) -> Result<Grant<Resolved>, Error> {
        match self {
            Self::Inherit => Ok(Grant::<Resolved>::root()),
            Self::Base(name) => narrow(name, ctx),
            Self::Restrict(grant) => grant.freeze("grant", ctx),
        }
    }

    /// Push this grant's layer onto `shell`, frozen against the shell's own
    /// anchor.
    ///
    /// # Errors
    /// Whatever [`Self::layer`] refuses.
    pub(crate) fn narrow_onto(
        &self,
        shell: &mut Shell,
        narrow: GrantNarrower,
    ) -> Result<(), Error> {
        let layer = self.layer(narrow, &shell.freeze_ctx())?;
        shell.push_session_capabilities(layer);
        Ok(())
    }
}

// Unix-only: a frozen `cwd` reads with `\` separators on Windows.
#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::grant::freeze::Anchor;
    use crate::authority::grant::value::FsTable;
    use crate::authority::policy::FsOp;
    use crate::environ::EnvVars;
    use crate::fact::{Reason, TestCause};

    /// A narrower no test here may reach: only [`SpawnGrant::Base`] consults
    /// one, and these cases are the other two arms.
    fn unreachable_narrower(_grant: &str, _ctx: &FreezeCtx) -> Result<Grant<Resolved>, Error> {
        panic!("only a Base grant consults the narrower")
    }

    fn cwd(cwd: &str) -> FreezeCtx {
        FreezeCtx::at(
            EnvVars::new(),
            crate::path::CwdPath::new(cwd.into()).expect("a fixture cwd is absolute"),
        )
    }

    #[test]
    fn a_restriction_freezes_against_the_cwd_it_is_given() {
        let grant = Grant {
            fs: Some(FsTable {
                read: vec![Anchor::Cwd.place(".")],
                ..FsTable::default()
            }),
            ..Grant::default()
        };
        let layer = SpawnGrant::Restrict(grant)
            .layer(unreachable_narrower, &cwd("/work/proj"))
            .expect("a well-formed restriction");
        let fs = layer.fs().expect("an fs policy");
        let read: Vec<_> = fs
            .allows(FsOp::Read)
            .map(|gp| gp.written.as_str())
            .collect();
        assert_eq!(
            read,
            vec!["/work/proj"],
            "`cwd .` must name the cwd the layer is frozen against, not the process's"
        );
    }

    fn offline() -> Grant<Resolved> {
        Grant::<Resolved> {
            net: Some(crate::authority::policy::Net::Offline),
            ..Grant::<Resolved>::root()
        }
    }

    /// Only the name `tight` resolves, so the result is the narrower's own.
    fn tight_only(base: &str, _ctx: &FreezeCtx) -> Result<Grant<Resolved>, Error> {
        if base == "tight" {
            Ok(offline())
        } else {
            Err(Error::new(Reason::host(&TestCause::Plain(format!(
                "unknown policy base '{base}'; expected 'tight'"
            ))))
            .with_context("policy base")
            .with_hint("check the selected project policy"))
        }
    }

    #[test]
    fn a_base_is_resolved_by_the_narrower_it_is_given() {
        let ctx = cwd("/work/proj");
        let layer = SpawnGrant::Base("tight".into())
            .layer(tight_only, &ctx)
            .expect("the narrower resolves `tight`");
        assert_eq!(layer, offline());
        assert!(layer.is_restrictive());
        let refusal = SpawnGrant::Base("loose".into())
            .layer(tight_only, &ctx)
            .expect_err("the narrower refuses `loose`");
        let original = tight_only("loose", &ctx).unwrap_err();
        assert_eq!(refusal.reason, original.reason);
        assert_eq!(refusal.context(), Some("policy base"));
        assert_eq!(refusal.hints(), original.hints());
    }
}
