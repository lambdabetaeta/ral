//! What a sandbox is made of, read from the command line's files and recorded by value.

use crate::failure::{EscapedLoad, ExarchFailure, PolicyFailure};
use crate::library;
use ral_core::authority::grant::value::{Grant, Side, listed};
use ral_core::data::datum::Datum;
use ral_core::environ::EnvVars;
use ral_core::error::Error;
use ral_core::fact::Reason;
use ral_core::path::{self, CwdPath};
use ral_core::process::Scope;
use ral_core::shell::load::{LoadError, profile::load_capabilities_from_path};
use ral_core::shell::runtime::{Break, Escape, Mooring};
use std::path::{Path, PathBuf};

/// What was typed of an exarchate's sandbox; the config files say the rest. The files are kept by
/// value, since an agent may have changed them when the sandbox is made again.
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
    /// Where it let an agent write earlier, as far as that is known: a link there may be the
    /// agent's.
    pub before: Vec<PathBuf>,
}

impl CapabilityFile {
    /// Each of `files`, which `flag` names from the folder `here`. A grant is told to
    /// the model, so its file sees the common variables alone.
    ///
    /// # Errors
    /// One that cannot be read, states no grant, or was still running at `stop`.
    pub fn all(
        files: &[PathBuf],
        flag: &str,
        here: &CwdPath,
        stop: &Scope,
    ) -> Result<Vec<Self>, LoadError> {
        let read = |path: &PathBuf| {
            let path = path::Resolver::at(&EnvVars::new(), here)
                .anchor(path)
                .into_inner();
            let mut shell = library::reader(here)
                .map_err(|e| e.with_context("the capability loader cannot start"))?;
            shell.hold_to(stop.clone())?;
            let common = Grant {
                allow: Side {
                    env: listed([]),
                    ..Side::default()
                },
                ..Grant::default()
            };
            shell.push_session_capabilities(common.resolve(flag, &shell.grant_resolver())?);
            let grant = load(flag, || {
                load_capabilities_from_path(&Mooring::adrift(), &mut shell, &path)
            })?;
            // The file itself is registered before what it uses.
            let uses = shell.sources().files().skip(1).map(Path::to_path_buf);
            let uses = uses.collect();
            Ok(Self {
                path,
                uses,
                grant,
                before: Vec::new(),
            })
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
    use ral_core::process::until_a_signal;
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
    fn a_capability_file_reads_no_variable_that_only_it_would_show() {
        ral_core::isolated!(
            a_capability_file_reads_no_variable_that_only_it_would_show,
            || {
                const NAME: &str = "EXARCH_TEST_HELD";
                // SAFETY: the only test of its process, before any engine starts.
                unsafe { std::env::set_var(NAME, "hunter2") };
                let dir = tempfile::tempdir().unwrap();
                let file = dir.path().join("more.ral");
                let source = format!("return [allow: [env: [!{{env}}[{NAME}]]]]");
                std::fs::write(&file, source).unwrap();
                let here = ral_core::test_helper::process_cwd();
                let refused =
                    CapabilityFile::all(&[file], "--extend", &here, &until_a_signal()).unwrap_err();
                let told = refused.plain();
                assert!(told.contains(NAME) && !told.contains("hunter2"), "{told}");
            }
        );
    }

    #[test]
    fn a_capability_file_has_the_prelude_and_ends_when_its_start_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("more.ral");
        let here = ral_core::test_helper::process_cwd();
        let stop = ral_core::process::SessionScope::default();
        let read = |source: &str| {
            std::fs::write(&file, source).unwrap();
            CapabilityFile::all(std::slice::from_ref(&file), "--restrict", &here, &stop)
        };
        let mapped = "return [allow: [read: !{map { |name| return `cwd $name } [src]}]]";
        let files = read(mapped).unwrap_or_else(|why| panic!("{}", why.plain()));
        assert!(files[0].grant.allow.read.is_some() && files[0].uses.is_empty());
        let stops = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            stops.cancel(ral_core::process::RootCause::Cancelled);
        });
        let why = read("let f = { |x| f $x }\nf 1\nreturn [allow: [read: []]]").unwrap_err();
        assert!(why.plain().contains("stopped"), "{}", why.plain());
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
