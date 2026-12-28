//! What a sandbox is made of, read from the command line's files and recorded by value.

use crate::failure::{EscapedLoad, ExarchFailure, PolicyFailure};
use ral_core::authority::grant::value::Grant;
use ral_core::data::datum::Datum;
use ral_core::environ::EnvVars;
use ral_core::error::Error;
use ral_core::fact::Reason;
use ral_core::io::terminal::TerminalState;
use ral_core::path::{self, CwdPath};
use ral_core::shell::load::{LoadError, profile::load_capabilities_from_path};
use ral_core::shell::runtime::{Break, Escape, Mooring};
use std::path::{Path, PathBuf};

/// What an exarchate's sandbox is made of. The files are kept by value, since an agent may
/// have changed them when the sandbox is made again.
#[derive(Clone, Debug, PartialEq, Eq, Datum)]
pub struct Sandbox {
    /// The folder that its grants call `cwd`.
    pub cwd: CwdPath,
    /// The name of a built-in profile.
    pub base: String,
    pub extend: Option<Box<CapabilityFile>>,
    pub restrict: Vec<CapabilityFile>,
}

#[cfg(test)]
impl Sandbox {
    /// The profile `base` alone, in this process's folder.
    pub(crate) fn for_test(base: &str) -> Self {
        Self {
            cwd: ral_core::test_helper::process_cwd(),
            base: base.into(),
            extend: None,
            restrict: vec![],
        }
    }
}

/// A capability file, as it was read.
#[derive(Clone, Debug, PartialEq, Eq, Datum)]
pub struct CapabilityFile {
    pub path: PathBuf,
    /// The files that it `use`s.
    pub uses: Vec<PathBuf>,
    pub grant: Grant,
}

impl CapabilityFile {
    /// Each of `files`, which `flag` names from the folder `here`.
    ///
    /// # Errors
    /// One that cannot be read, or states no grant.
    pub fn all(files: &[PathBuf], flag: &str, here: &CwdPath) -> Result<Vec<Self>, LoadError> {
        let read = |path: &PathBuf| {
            let path = path::Resolver::at(&EnvVars::new(), here)
                .anchor(path)
                .into_inner();
            let mut shell = ral_core::Builtins::default()
                .shell(TerminalState::default(), here.clone())
                .map_err(|e| e.with_context("the capability loader cannot start"))?;
            let grant = load(flag, || {
                load_capabilities_from_path(&Mooring::adrift(), &mut shell, &path)
            })?;
            // The file itself is registered before what it uses.
            let uses = shell.sources().files().skip(1).map(Path::to_path_buf);
            let uses = uses.collect();
            Ok(Self { path, uses, grant })
        };
        files.iter().map(read).collect()
    }

    /// What names it in errors.
    pub(super) fn named(&self, flag: &str) -> String {
        format!("{flag}: capability file {}", path::shown(&self.path))
    }
}

/// `read`'s failure under `flag`: its words already name the file.
pub(super) fn load<T>(
    flag: &str,
    read: impl FnOnce() -> Result<T, LoadError>,
) -> Result<T, LoadError> {
    read().map_err(|e| match e {
        LoadError::Run(Break::Escape(escape)) => LoadError::from(Error::new(Reason::host(
            &ExarchFailure::Policy(PolicyFailure::EscapedLoad {
                flag: flag.into(),
                cause: match escape {
                    Escape::Exit(code) => EscapedLoad::Exit(code),
                    Escape::Stopped(stop) => EscapedLoad::Stopped(stop.cause),
                },
            }),
        ))),
        other => other.with_context(flag),
    })
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use ral_core::fact::StateFailure;
    use ral_core::source::SourceOrigin;

    #[test]
    fn load_keeps_an_existing_reason_and_report_facts() {
        let error = Error::new(Reason::State(Box::new(StateFailure::NoEnquiryHandler)))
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
        let origin = SourceOrigin::named("<broken-policy>");
        for (source, code) in [("let = ", "P0001"), ("return [deny: [net: 1]]", "T0010")] {
            let error = load("--restrict", || {
                ral_core::shell::load::profile::load_capabilities_from_str(
                    &Mooring::adrift(),
                    &mut shell,
                    source,
                    &origin,
                )
            })
            .unwrap_err();
            assert!(
                matches!(
                    &error,
                    LoadError::Compile { context: Some(resolver), .. }
                        if resolver == "--restrict: capability file <broken-policy>"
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
