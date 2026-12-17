//! The loading half of exarch's capability composition: `ral_core`'s profile
//! loader under the flag that named the file, and the cwd-relative path helper
//! `super::for_invocation` calls around it.

use ral_core::authority::grant::freeze::FreezeCtx;
use ral_core::authority::policy::{Fragment, GrantLayer};
use ral_core::error::Error;
use ral_core::fact::{
    EscapedLoad, ExarchFailure, HostFailure, PolicyFailure, PolicyFailureEscapedLoad, Reason,
};
use ral_core::shell::load::LoadError;
use ral_core::shell::runtime::{Break, Escape, Mooring, Shell};
use std::path::{Path, PathBuf};

use ral_core::environ::EnvVars;
use ral_core::path;

/// Read a capabilities profile from `path` as a resolved [`GrantLayer`].
///
/// Sigils freeze against `ctx` here, so a bad `xdg:` fails at the profile that
/// names it even where a later `meet` would have discarded the grant, and an
/// `exit` inside the profile flattens into an error: a profile is
/// configuration, not control flow.
pub(super) fn load_capabilities_ral(
    mooring: &Mooring,
    shell: &mut Shell,
    path: &Path,
    flag: &str,
    ctx: &FreezeCtx,
) -> Result<GrantLayer, LoadError> {
    load(flag, || {
        ral_core::shell::load::profile::load_capabilities_from_path(mooring, shell, path, ctx)
    })
}

/// [`load_capabilities_ral`] for an extension file, which only
/// [`GrantLayer::extend`] may consume.
pub(super) fn load_fragment_ral(
    mooring: &Mooring,
    shell: &mut Shell,
    path: &Path,
    flag: &str,
    ctx: &FreezeCtx,
) -> Result<Fragment, LoadError> {
    load(flag, || {
        ral_core::shell::load::profile::load_fragment_from_path(mooring, shell, path, ctx)
    })
}

/// `read`'s failure under `flag`: its words already name the file.
pub(super) fn load<T>(
    flag: &str,
    read: impl FnOnce() -> Result<T, LoadError>,
) -> Result<T, LoadError> {
    read().map_err(|e| match e {
        LoadError::Run(Break::Escape(escape)) => {
            LoadError::from(Error::new(Reason::Host(Box::new(HostFailure::Exarch(
                ExarchFailure::Policy(PolicyFailure::EscapedLoad(PolicyFailureEscapedLoad {
                    flag: flag.into(),
                    cause: match escape {
                        Escape::Exit(code) => EscapedLoad::Exit(code),
                        Escape::Stopped(stop) => EscapedLoad::Stopped(stop.cause),
                    },
                })),
            )))))
        }
        other => other.with_context(flag),
    })
}

/// Anchor `p`, a path the host was handed on the command line, at `cwd`
/// unless it is already absolute: see [`path::Resolver::anchor`].
pub(super) fn absolute_in(cwd: &path::CwdPath, p: &Path) -> PathBuf {
    path::Resolver::at(&EnvVars::new(), cwd)
        .anchor(p)
        .into_inner()
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use ral_core::fact::StateFailure;
    use ral_core::source::SourceOrigin;

    #[test]
    fn load_keeps_an_existing_reason_and_report_facts() {
        let error = Error::new(Reason::State(Box::new(StateFailure::NoDesk)))
            .with_hint("situational first")
            .with_hint("situational second");
        let reason = error.reason.clone();
        let LoadError::Run(Break::Error(got)) =
            load::<()>("--restrict", || Err(error.into())).unwrap_err()
        else {
            panic!("expected runtime error");
        };
        assert_eq!(got.reason, reason);
        assert_eq!(got.context(), Some("--restrict"));
        assert_eq!(
            got.hints().iter().map(AsRef::as_ref).collect::<Vec<&str>>(),
            ["situational first", "situational second"]
        );
    }

    #[test]
    fn policy_source_failure_keeps_its_compile_report_through_plain() {
        let mut shell = ral_core::test_helper::core_shell();
        let ctx = FreezeCtx::at(EnvVars::new(), ral_core::test_helper::process_cwd());
        let origin = SourceOrigin::named("<broken-policy>");
        for (source, code) in [("let = ", "P0001"), ("return [net: 1]", "T0010")] {
            let error = load("--restrict", || {
                ral_core::shell::load::profile::load_capabilities_from_str(
                    &Mooring::adrift(),
                    &mut shell,
                    source,
                    &origin,
                    &ctx,
                )
            })
            .unwrap_err();
            assert!(
                matches!(
                    &error,
                    LoadError::Compile { context: Some(ctx), .. }
                        if ctx == "--restrict: capability file <broken-policy>"
                ),
                "{error:?}"
            );
            let plain = error.plain();
            assert!(
                plain.starts_with("--restrict: capability file <broken-policy>: "),
                "{plain}"
            );
            assert!(plain.contains(code), "{plain}");
            assert!(!plain.contains('\x1b'), "{plain:?}");
        }
    }
}
