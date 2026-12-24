//! Load a capability profile — a `.ral` script ending in `grant`'s options
//! written out, nested tables included (SPEC §21.5).
//!
//! Profiles are evaluated closed and resolved before they enter the grant stack.

use std::path::Path;

use super::LoadError;
use crate::authority::grant::freeze::GrantResolver;
use crate::authority::policy::{Extension, Grant, GrantStack, Resolved};
use crate::data::FOValue;
use crate::fact::{InvalidCause, IoOperation, IoSubject};
use crate::path::Reading;
use crate::shell::grant::read_profile;
use crate::shell::runtime::{Error, Mooring, Shell};
use crate::source::{SourceFile, SourceOrigin};
use crate::text::quote_native;

/// Evaluate `source` and decode its terminal value into a resolved
/// [`Grant<Resolved>`], walking paths against `resolver`.
///
/// `origin` names the file in errors and anchors its imports; embedded
/// profiles have a virtual origin (`<built-in:NAME>`).
///
/// # Errors
/// A compile, runtime, or decode failure, named with `origin`; an escape
/// (`exit`, a stopped child) passes through untouched.
pub fn load_capabilities_from_str(
    mooring: &Mooring,
    shell: &mut Shell,
    source: &str,
    origin: &SourceOrigin,
    resolver: &GrantResolver,
) -> Result<Grant<Resolved>, LoadError> {
    let options = crate::typecheck::table::declared(crate::typecheck::Form::Grant);
    let prefix = format!("capability file {origin}");
    let value = super::evaluate_closed(mooring, shell, source, origin, Some(options))
        .map_err(|e| e.with_context(&prefix))?;
    let data = FOValue::try_from(&value).map_err(|opaque| {
        Error::invalid("grant", InvalidCause::NonData(opaque)).with_context(&prefix)
    })?;
    Ok(read_profile(&data, &prefix)?.resolve(&prefix, resolver)?)
}

/// Load a profile relative to the shell cwd. Read through the handle that supplies
/// the source identity, so import cycles are detected across alternate spellings.
///
/// # Errors
/// Its real path is not UTF-8, the grant refuses the file, it cannot be read,
/// or any failure of [`load_capabilities_from_str`].
pub fn load_capabilities_from_path(
    mooring: &Mooring,
    shell: &mut Shell,
    path: &Path,
    resolver: &GrantResolver,
) -> Result<Grant<Resolved>, LoadError> {
    let rp = shell.anchor(path);
    let located = (shell.locate::<Reading>(&rp))
        .map_err(|b| LoadError::from(b).with_context("capability file"))?;
    let file = SourceFile::new(located.real().as_path().to_path_buf()).map_err(|e| {
        Error::invalid("load-capabilities", InvalidCause::Path((&e).into()))
            .with_context("capability file")
    })?;
    let reader = located.read().map_err(|e| {
        Error::io(
            IoOperation::Open,
            IoSubject::Path(quote_native(rp.as_path().as_os_str())),
            &e,
        )
        .with_context("capability file")
    })?;
    let source = std::io::read_to_string(reader).map_err(|e| {
        Error::io(
            IoOperation::Read,
            IoSubject::Path(quote_native(rp.as_path().as_os_str())),
            &e,
        )
        .with_context("capability file")
    })?;
    let source = crate::source::normalize_source_text(source);
    load_capabilities_from_str(mooring, shell, &source, &SourceOrigin::File(file), resolver)
}

/// [`load_capabilities_from_str`] for an extension file: what the source states
/// is an [`Extension`], in which an omitted axis states nothing.
///
/// # Errors
/// As [`load_capabilities_from_str`].
pub fn load_extension_from_str(
    mooring: &Mooring,
    shell: &mut Shell,
    source: &str,
    origin: &SourceOrigin,
    resolver: &GrantResolver,
) -> Result<Extension, LoadError> {
    load_capabilities_from_str(mooring, shell, source, origin, resolver).map(Extension::of)
}

/// [`load_capabilities_from_path`] for an extension file.
///
/// # Errors
/// As [`load_capabilities_from_path`].
pub fn load_extension_from_path(
    mooring: &Mooring,
    shell: &mut Shell,
    path: &Path,
    resolver: &GrantResolver,
) -> Result<Extension, LoadError> {
    load_capabilities_from_path(mooring, shell, path, resolver).map(Extension::of)
}

/// Load each profile in `paths` and push them as permanent, session-wide
/// peers: none restricts how another loads or what it means.
///
/// A front-end passes its command-line paths already anchored at the
/// invocation cwd: by the time they load, the startup files have run and may
/// have moved the shell's cwd, against which a relative path would anchor.
///
/// Every profile resolves against the shell's environment and cwd at entry.
///
/// # Errors
/// The first profile that fails to load or decode; an escape raised while a
/// profile evaluates propagates.
pub fn apply_session_profiles(
    mooring: &Mooring,
    shell: &mut Shell,
    paths: &[std::path::PathBuf],
) -> Result<(), LoadError> {
    if paths.is_empty() {
        return Ok(());
    }
    let resolver = shell.grant_resolver();
    let layers = (paths.iter())
        .map(|path| load_capabilities_from_path(mooring, shell, path, &resolver))
        .collect::<Result<_, _>>()?;
    let mut peers = GrantStack::default();
    peers.push_peers(layers);
    shell.push_session_stack(peers);
    Ok(())
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::policy::{ExecAllow, FsOp};
    use crate::environ::EnvVars;

    fn shell() -> Shell {
        crate::test_helper::core_shell()
    }

    fn resolver() -> GrantResolver {
        let home = crate::test_helper::Tree::nowhere().at("/h");
        GrantResolver::at(
            EnvVars::from_pairs([("HOME", home)]).unwrap(),
            crate::test_helper::process_cwd(),
        )
    }

    #[test]
    fn loads_minimal_exec_only_profile() {
        let mut shell = shell();
        let layer = load_capabilities_from_str(
            &Mooring::adrift(),
            &mut shell,
            "return [exec: [allow: [`name ls]]]",
            &SourceOrigin::named("<test:minimal>"),
            &resolver(),
        )
        .unwrap();
        let exec = layer.exec().expect("exec dimension present");
        assert!(
            exec.0.allows().any(|a| matches!(
                a,
                ExecAllow::Tool(name) | ExecAllow::File { found_as: Some(name), .. } if name == "ls"
            )),
            "{exec:?}"
        );
        assert!(exec.0.denies().next().is_none(), "{exec:?}");
        // `None` is no opinion, so an unmentioned dimension inherits the caller.
        let grant = layer.written().grant;
        assert!(
            grant.fs.is_none()
                && grant.net.is_none()
                && grant.gpu.is_none()
                && grant.editor.is_none()
                && grant.shell.is_none()
        );
    }

    #[test]
    fn a_profile_leaves_no_cwd_or_worker_behind() {
        let mut shell = shell();
        let before = shell.cwd().to_path_buf();
        load_capabilities_from_str(
            &Mooring::adrift(),
            &mut shell,
            "cd ..\nlet _worker = spawn { return () }\nreturn ()",
            &SourceOrigin::named("<test:wanders>"),
            &resolver(),
        )
        .unwrap();
        assert_eq!(shell.cwd(), before);
        assert!(shell.workers().is_empty());
    }

    #[test]
    fn a_profile_reads_none_of_the_programs_input() {
        let mut shell = shell();
        let input = crate::io::SourceReader::from_bytes(b"the program's".to_vec()).unwrap();
        shell.io.stdin = crate::io::Source::Reader(input);
        load_capabilities_from_str(
            &Mooring::adrift(),
            &mut shell,
            "let read = !{from-string}\nif $[$read != ''] { fail [status: 1, message: $read] }\nreturn ()",
            &SourceOrigin::named("<test:reads>"),
            &resolver(),
        )
        .unwrap();
    }

    #[test]
    fn an_extension_can_exclude_from_an_unrestricted_axis() {
        let mut shell = shell();
        let mut load = |source: &str| {
            load_extension_from_str(
                &Mooring::adrift(),
                &mut shell,
                source,
                &SourceOrigin::named("<test:extension>"),
                &resolver(),
            )
            .unwrap()
        };
        let positive = Grant::<Resolved>::root().extend(load("return [exec: [allow: [`name ls]]]"));
        assert!(!positive.is_restrictive(), "{positive:?}");
        let excluding = Grant::<Resolved>::root().extend(load("return [exec: [deny: [`name rm]]]"));
        assert!(excluding.is_restrictive(), "{excluding:?}");
        assert!(
            excluding
                .exec()
                .is_some_and(|e| e.0.allows().any(|a| matches!(a, ExecAllow::Any)))
        );
    }

    fn load_compile_report(source: &str, label: &str) -> String {
        let mut shell = shell();
        let origin = SourceOrigin::named(label);
        let err = load_capabilities_from_str(
            &Mooring::adrift(),
            &mut shell,
            source,
            &origin,
            &resolver(),
        )
        .unwrap_err();
        match err {
            LoadError::Compile { rejection, .. } => rejection.render(),
            other @ LoadError::Run(_) => panic!("unexpected: {other:?}"),
        }
    }

    /// A profile that returns a record is held to `grant`'s declared table as
    /// the form itself is, so the typo never reaches the walker.
    #[test]
    fn unknown_top_level_key_is_refused_before_the_file_runs() {
        let msg = load_compile_report("return [fss: [read: [`absolute /tmp]]]", "<test:typo>");
        assert!(msg.contains("'fss'"), "{msg}");
    }

    /// `()` is a profile with nothing to set: the lattice top.
    #[test]
    fn a_profile_returning_unit_is_the_empty_profile() {
        let mut shell = shell();
        let layer = load_capabilities_from_str(
            &Mooring::adrift(),
            &mut shell,
            "return ()",
            &SourceOrigin::named("<test:unit>"),
            &resolver(),
        )
        .unwrap();
        assert_eq!(layer, Grant::<Resolved>::root());
    }

    #[test]
    fn a_profile_with_nothing_in_it_is_refused_by_name() {
        for source in ["", "# nothing yet\n"] {
            let error = load_capabilities_from_str(
                &Mooring::adrift(),
                &mut shell(),
                source,
                &SourceOrigin::named("<test:empty>"),
                &resolver(),
            )
            .unwrap_err();
            let plain = error.plain();
            for part in ["<test:empty>", "T0077", "restricts nothing", "return ()"] {
                assert!(plain.contains(part), "{plain}");
            }
        }
    }

    /// A capability file under a denied name is refused by the shell's fs check,
    /// absent or not; elsewhere its absence is said.
    #[test]
    fn a_denied_absent_capability_file_is_refused_not_reported_absent() {
        use crate::authority::grant::value::{FsTable, Grant};
        use crate::test_helper::absolute;

        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        std::fs::create_dir(root.join("secret")).unwrap();
        let denying = crate::test_helper::layer(Grant {
            fs: Some(FsTable {
                read: vec![absolute(&root)],
                deny: vec![absolute(root.join("secret"))],
                ..FsTable::default()
            }),
            ..Grant::default()
        });
        let load = |shell: &mut Shell, name: &str| {
            let path = root.join(name);
            match load_capabilities_from_path(&Mooring::adrift(), shell, &path, &resolver()) {
                Err(LoadError::Run(crate::shell::runtime::Break::Error(e))) => e.describe(),
                other => panic!("{name} must not load, got {other:?}"),
            }
        };
        shell().with_layer(denying, |shell| {
            for name in ["secret/p.ral", "secret/gone/p.ral"] {
                let message = load(shell, name);
                assert!(message.contains("denied by grant"), "{name}: {message}");
            }
            let message = load(shell, "gone/p.ral");
            assert!(message.ends_with("no such file or directory"), "{message}");
        });
    }

    #[test]
    fn session_profiles_resolve_home_against_the_shell_home() {
        let home = tempfile::tempdir().unwrap();
        let profile_dir = tempfile::tempdir().unwrap();
        let profile_path = profile_dir.path().join("profile.ral");
        std::fs::write(&profile_path, "return [fs: [read: [`home data]]]").unwrap();

        let mut shell = shell();
        shell
            .dynamic_env
            .set_env_var("HOME", home.path().to_string_lossy().into_owned())
            .unwrap();
        apply_session_profiles(&Mooring::adrift(), &mut shell, &[profile_path]).unwrap();

        let expected = home.path().join("data");
        let pushed = shell.dynamic_env.grants.layers().last().unwrap();
        let fs = pushed.fs().expect("fs dimension present");
        assert!(
            fs.allows(FsOp::Read)
                .any(|gp| Path::new(gp.written.as_str()) == expected)
        );
    }
}
