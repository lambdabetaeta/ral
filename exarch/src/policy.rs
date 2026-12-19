//! Capability composition for exarch.
//!
//! ```text
//!   ceiling = profile ◁ extend?
//!   stack   = [ceiling, restrict₁, restrict₂, ..., deny(restricts)?, deny(credentials)?, self?]
//! ```
//!
//! The optional extension widens the ceiling. Restrictions and exclusions are separate layers.

mod load;
mod profile;

use crate::failure::{ExarchFailure, PolicyFailure};
use load::{absolute_in, load_capabilities_ral, load_extension_ral};
use profile::resolve;
pub(crate) use profile::spawn_profiles;
pub use profile::{Profile, parse_profile, profile_grant};
use ral_core::authority::grant::freeze::{GrantResolver, WrittenPath, host_absolute};
use ral_core::authority::grant::value::{ExecTable, FsTable, Grant, Target};
use ral_core::authority::policy::{GrantStack, Resolved, ShellVerb};
use ral_core::environ::EnvVars;
use ral_core::error::Error;
use ral_core::fact::{InvalidCause, InvalidFailure, Reason};
use ral_core::io::terminal::TerminalState;
use ral_core::path::CwdPath;
use ral_core::shell::load::LoadError;
use std::path::{Path, PathBuf};

/// Compose a session's effective [`GrantStack`], with the restrict files'
/// absolute paths.
///
/// Grants resolve against the session's home, working directory and scratch directory.
/// A filesystem restriction excludes restrict files and credentials; an exec restriction
/// excludes the boot-pinned binary at `own`.
///
/// # Errors
/// Unknown `profile_name`, a profile that fails to load, or an exarch binary
/// that cannot be named.
pub fn for_invocation(
    cwd: &CwdPath,
    scratch: &str,
    profile_name: &str,
    extension: Option<&Path>,
    restrict_files: &[PathBuf],
    own: Option<&Path>,
) -> Result<Invocation, LoadError> {
    let resolver = GrantResolver::at(EnvVars::new(), cwd.clone()).with_scratch(Some(scratch));
    let credentials = crate::provider::credential_files();
    compose(
        &resolver,
        profile_name,
        extension,
        restrict_files,
        &credentials,
        own,
    )
}

/// [`for_invocation`] against `resolver`, carving out `credentials`.
fn compose(
    resolver: &GrantResolver,
    profile_name: &str,
    extension: Option<&Path>,
    restrict_files: &[PathBuf],
    credentials: &[PathBuf],
    own: Option<&Path>,
) -> Result<Invocation, LoadError> {
    let cwd = resolver.cwd();
    let mut load_shell = ral_core::HostSurface::default()
        .shell(TerminalState::default(), cwd.clone())
        .map_err(|e| e.with_context("the capability loader cannot start"))?;

    let mut ceiling: Grant<Resolved> = resolve(parse_profile(profile_name)?, resolver)?;
    if let Some(path) = extension {
        let abs = absolute_in(cwd, path);
        ceiling = ceiling.extend(load_extension_ral(
            &ral_core::shell::runtime::Mooring::adrift(),
            &mut load_shell,
            &abs,
            "--extend",
            resolver,
        )?);
    }

    let mut stack = GrantStack::default();
    stack.push(ceiling);

    let restricts: Vec<PathBuf> = restrict_files.iter().map(|p| absolute_in(cwd, p)).collect();
    for path in &restricts {
        stack.push(load_capabilities_ral(
            &ral_core::shell::runtime::Mooring::adrift(),
            &mut load_shell,
            path,
            "--restrict",
            resolver,
        )?);
    }

    let stack = secure_host_stack_with(stack, &restricts, resolver, credentials, own)?;

    Ok(Invocation { stack, restricts })
}

/// Seal a host-side [`GrantStack`] with restrict-file, credential, and own-binary
/// exclusions wherever filesystem or exec is restricted.
///
/// # Errors
/// Fails if any restrict, credential, or binary path cannot be resolved or excluded.
pub fn secure_host_stack(
    stack: GrantStack,
    restricts: &[PathBuf],
    resolver: &GrantResolver,
) -> Result<GrantStack, Error> {
    let credentials = crate::provider::credential_files();
    let own = ral_core::authority::sandbox::pinned_arg0()
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_exe().ok());
    secure_host_stack_with(stack, restricts, resolver, &credentials, own.as_deref())
}

fn secure_host_stack_with(
    mut stack: GrantStack,
    restricts: &[PathBuf],
    resolver: &GrantResolver,
    credentials: &[PathBuf],
    own: Option<&Path>,
) -> Result<GrantStack, Error> {
    // Our own credentials and the restrict files are the authority a grant is
    // *made of*, never something it hands out, so they are carved out in their
    // own layer, where no profile can forget them and no `--extend` can widen
    // them back.  Only where some layer's fs restricts: an unrestricted
    // session asked not to be confined, and a layer holding these exclusions
    // would confine its fs (on Windows, to "every path less some", which
    // refuses every launch).  An fs-silent restrict file is thus editable by
    // the agent, as an `--extend` file is.
    if !stack.fs_is_top() {
        if !restricts.is_empty() {
            stack.push(deny_layer(restricts, resolver)?);
        }
        stack.push(deny_layer(credentials, resolver)?);
    }

    // On the same footing: exec unrestricted asked not to be confined, and an
    // exec exclusion would confine every launch, which on Linux needs bwrap.
    // A child a `dangerous` parent narrows thus runs exarch, regaining only the
    // parent's own authority.
    if !stack.exec_is_top() {
        stack.push(self_layer(own, resolver)?);
    }

    Ok(stack)
}

/// Build a host-side [`GrantStack`] and initial working directory for a set of
/// shared workspace folders under `profile`.
///
/// # Errors
/// Fails if `cwd` is invalid, a profile or folder path fails to resolve, or
/// sealing the stack fails.
pub fn for_workspace(
    profile: Profile,
    folders: &[(PathBuf, bool)],
    scratch: &crate::app::Scratch,
) -> Result<(GrantStack, CwdPath), Error> {
    let writable = |read_only: bool| !read_only && !profile.confines_writes();
    let chosen_cwd = if profile.confines_writes() {
        folders.first().map(|(path, _)| path)
    } else {
        folders
            .iter()
            .find_map(|(path, read_only)| writable(*read_only).then_some(path))
    }
    .map_or_else(|| scratch.path().to_path_buf(), PathBuf::clone);
    let cwd = CwdPath::new(chosen_cwd).map_err(|e| {
        Error::new(Reason::Invalid(Box::new(InvalidFailure::new(
            "workspace".to_string(),
            InvalidCause::Path((&e).into()),
        ))))
    })?;
    let resolver =
        GrantResolver::at(EnvVars::new(), cwd.clone()).with_scratch(Some(scratch.spelling()));

    let mut ceiling = resolve(profile, &resolver)?;
    if !matches!(profile, Profile::Dangerous) {
        let mut fs_read = Vec::new();
        let mut fs_write = Vec::new();
        let mut exec_allow = Vec::new();
        for (folder, read_only) in folders {
            let place = WrittenPath::from(&host_absolute(folder)?);
            fs_read.push(place.clone());
            if writable(*read_only) {
                fs_write.push(place.clone());
                if matches!(
                    profile,
                    Profile::Reasonable | Profile::Minimal | Profile::Confined
                ) {
                    exec_allow.push(Target::Dir(place));
                }
            }
        }
        if !fs_read.is_empty() || !fs_write.is_empty() || !exec_allow.is_empty() {
            let extension = Grant {
                fs: Some(FsTable {
                    read: fs_read,
                    write: fs_write,
                    ..FsTable::default()
                }),
                exec: (!exec_allow.is_empty()).then_some(ExecTable {
                    allow: exec_allow,
                    ..ExecTable::default()
                }),
                ..Grant::default()
            }
            .resolve_extension("workspace", &resolver)?;
            ceiling = ceiling.extend(extension);
        }
    }

    let mut stack = GrantStack::default();
    stack.push(ceiling);
    // Withhold `Detach` so host folder withdrawal accounts for every child process.
    if !matches!(profile, Profile::Dangerous) {
        let shell_layer = Grant {
            shell: Some([ShellVerb::Chdir].into()),
            ..Grant::default()
        }
        .resolve("workspace", &resolver)?;
        stack.push(shell_layer);
    }

    let stack = secure_host_stack(stack, &[], &resolver)?;
    Ok((stack, cwd))
}

/// A session's composed authority, with the pieces its callers need by name.
#[derive(Debug)]
pub struct Invocation {
    /// The whole meet, the self layer, if any, last.
    pub stack: GrantStack,
    /// Absolute paths of the `--restrict` files.
    pub restricts: Vec<PathBuf>,
}

/// Resolve a built-in profile against the child's working and scratch directories.
///
/// # Errors
/// The profile is unknown or its grant cannot be resolved.
pub fn resolve_profile(
    profile_name: &str,
    resolver: &GrantResolver,
) -> Result<Grant<Resolved>, Error> {
    let anchor = GrantResolver::at(EnvVars::new(), resolver.cwd().clone());
    resolve(
        parse_profile(profile_name)?,
        &anchor.with_scratch(resolver.scratch()),
    )
}

/// Deny every path in `paths`; fail the layer if any path cannot be resolved.
fn deny_layer(paths: &[PathBuf], resolver: &GrantResolver) -> Result<Grant<Resolved>, Error> {
    let deny = paths
        .iter()
        .map(|p| host_absolute(p).map(|held| WrittenPath::from(&held)))
        .collect::<Result<_, _>>()?;
    let fs = FsTable {
        deny,
        ..FsTable::default()
    };
    carve_out(
        &Grant {
            fs: Some(fs),
            ..Grant::default()
        },
        resolver,
    )
}

/// Exclude the boot-pinned binary `own` from exec. Called only when exec is
/// restricted; refuses if `own` is `None`. An fs exclusion would refuse every
/// bundled tool.
fn self_layer(own: Option<&Path>, resolver: &GrantResolver) -> Result<Grant<Resolved>, Error> {
    let exe = own.ok_or_else(|| {
        Error::new(Reason::host(&ExarchFailure::Policy(
            PolicyFailure::OwnBinaryUnpinned,
        )))
    })?;
    let exec = ExecTable {
        deny: vec![Target::File(WrittenPath::from(&host_absolute(exe)?))],
        ..ExecTable::default()
    };
    carve_out(
        &Grant {
            exec: Some(exec),
            ..Grant::default()
        },
        resolver,
    )
}

/// `t ⊕ excluded`: every request except those denied by `excluded`.
fn carve_out(excluded: &Grant, resolver: &GrantResolver) -> Result<Grant<Resolved>, Error> {
    Ok(Grant::<Resolved>::root().extend(excluded.resolve_extension("exarch", resolver)?))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    #[cfg(unix)]
    use ral_core::authority::grant::freeze::PathBase;
    use ral_core::authority::grant::value::ExtendedGrant;
    use ral_core::authority::policy::Net;

    /// The scratch spelling every test here resolves `scratch` places against:
    /// no test makes anything in it.
    fn scratch() -> String {
        std::env::temp_dir()
            .join("a-session-scratch")
            .to_string_lossy()
            .into_owned()
    }

    /// A spawned child's anchor at `cwd`, over [`scratch`].
    fn resolver_at(cwd: &Path) -> GrantResolver {
        let cwd = ral_core::path::CwdPath::new(cwd.to_path_buf()).expect("an absolute cwd");
        GrantResolver::at(EnvVars::new(), cwd).with_scratch(Some(scratch()))
    }

    /// The restrict file lies under the `cwd` it opens to writes, so only its
    /// own deny can refuse the write.
    #[test]
    fn an_fs_restricting_restrict_file_denies_writes_to_itself() {
        let dir = tempfile::tempdir().expect("fixture directory");
        let restrict = dir.path().join("restrict.ral");
        std::fs::write(&restrict, "return [fs: [write: [`cwd .]]]\n").expect("restrict profile");
        let Invocation { stack, .. } = for_invocation(
            &CwdPath::new(dir.path().to_path_buf()).expect("fixture cwd"),
            &scratch(),
            "dangerous",
            None,
            std::slice::from_ref(&restrict),
            None,
        )
        .unwrap();
        let runtime = ral_core::test_helper::core_runtime();
        let write = |path: &std::path::Path| {
            stack.admits_fs(
                runtime.baseline(),
                ral_core::authority::policy::FsOp::Write,
                &ral_core::test_helper::trace(path),
            )
        };
        assert!(write(&dir.path().join("sibling")), "the cwd stays writable");
        assert!(!write(&restrict));
    }

    /// `dangerous` restricts no axis, so no exclusion is pushed and no launch
    /// needs an OS sandbox: a host without bwrap still runs commands.
    #[test]
    fn a_dangerous_session_restricts_nothing() {
        let Invocation { stack, .. } = for_invocation(
            &CwdPath::new(std::env::temp_dir()).expect("temporary cwd"),
            &scratch(),
            "dangerous",
            None,
            &[],
            None,
        )
        .unwrap();
        assert!(!stack.is_restrictive(), "{stack:?}");
    }

    /// A carve-out the resolve refuses is refused in its words, hint and all.
    #[cfg(unix)]
    #[test]
    fn a_carve_out_preserves_the_resolution_error() {
        let resolver = resolver_at(&std::env::temp_dir());
        let why = deny_layer(&[PathBuf::from("/")], &resolver).unwrap_err();
        let Reason::Invalid(failure) = &why.reason else {
            panic!("invalid grant")
        };
        assert!(matches!(
            failure.detail.cause,
            ral_core::fact::InvalidCause::Grant(ral_core::fact::GrantFailure::RootExclusion(_))
        ));
        assert_eq!(why.hints(), []);
        assert!(
            why.reason
                .advice()
                .iter()
                .any(|hint| hint.starts_with("To withhold every path"))
        );
    }

    #[test]
    fn an_unpinned_reasonable_session_refuses_to_compose() {
        let LoadError::Run(ral_core::Break::Error(err)) = for_invocation(
            &CwdPath::new(std::env::temp_dir()).expect("temporary cwd"),
            &scratch(),
            "reasonable",
            None,
            &[],
            None,
        )
        .unwrap_err() else {
            panic!("expected runtime policy error");
        };
        assert_eq!(
            err.reason,
            Reason::host(&ExarchFailure::Policy(PolicyFailure::OwnBinaryUnpinned))
        );
    }

    #[test]
    fn a_spawn_profile_narrower_returns_the_original_typed_policy_refusal() {
        let resolver = resolver_at(&std::env::temp_dir());
        let direct = resolve_profile("unknown-profile", &resolver).unwrap_err();
        let narrowed = ral_core::SpawnGrant::Profile("unknown-profile".into())
            .resolve(resolve_profile, &resolver)
            .unwrap_err();
        assert_eq!(narrowed.reason, direct.reason);
        assert_eq!(narrowed.context(), direct.context());
        assert_eq!(narrowed.hints(), direct.hints());
    }

    #[test]
    fn the_self_layer_excludes_only_the_supplied_binary() {
        let dir = tempfile::tempdir().expect("fixture directory");
        let own = dir.path().join("exarch");
        let sibling = dir.path().join("sibling");
        let restrict = dir.path().join("restrict.ral");
        std::fs::write(&own, "fixture").expect("fixture binary");
        std::fs::write(&sibling, "sibling").expect("sibling binary");
        std::fs::write(&restrict, "return [exec: [allow: [`dir `cwd .]]]\n")
            .expect("restrict profile");

        let Invocation { stack, .. } = for_invocation(
            &CwdPath::new(dir.path().to_path_buf()).expect("fixture cwd"),
            &scratch(),
            "dangerous",
            None,
            &[restrict],
            Some(&own),
        )
        .expect("the supplied binary can be excluded");
        let layers: Vec<&Grant<Resolved>> = stack.layers().collect();
        let (own_layer, rest) = layers.split_last().expect("a self layer");
        for layer in rest {
            let ExtendedGrant { grant, extension } = layer.written();
            assert!(
                [Some(grant), extension]
                    .into_iter()
                    .flatten()
                    .filter_map(|grant| grant.exec)
                    .all(|exec| exec.deny.is_empty()),
                "{layer:?}"
            );
        }
        let excluded = Grant {
            exec: Some(ExecTable {
                deny: vec![Target::File(WrittenPath::from(
                    &host_absolute(&own).unwrap(),
                ))],
                ..ExecTable::default()
            }),
            ..Grant::default()
        };
        assert_eq!(
            own_layer.written(),
            ExtendedGrant {
                grant: Grant::default(),
                extension: Some(excluded),
            },
            "every program, less the supplied binary"
        );

        let mut shell = ral_core::test_helper::core_shell();
        for layer in stack.layers() {
            shell.push_session_capabilities(layer.clone());
        }
        ral_core::test_access::check_file(&mut shell, &ral_core::path::shown(&own))
            .expect_err("the supplied binary is excluded");
        ral_core::test_access::check_file(&mut shell, &ral_core::path::shown(&sibling))
            .expect("the sibling remains admitted");
    }

    /// The stack ANDs the verdicts, so a `confined` layer (network off) under
    /// the looser `minimal` layer (network on) stays offline whichever order
    /// they were pushed.
    #[test]
    fn narrow_cannot_escalate_a_restricted_parent() {
        let resolver = resolver_at(&std::env::temp_dir());
        let confined = resolve_profile("confined", &resolver).unwrap();
        assert_eq!(
            confined.written().grant.net,
            Some(Net::Offline),
            "confined layer has net off"
        );
        let minimal = resolve_profile("minimal", &resolver).unwrap();

        let mut stack = GrantStack::root();
        stack.push(confined);
        stack.push(minimal);
        assert!(
            stack.net().is_some(),
            "naming a looser profile must not turn the network back on"
        );
        assert!(
            stack.gpu().is_some(),
            "naming a looser profile must not hand back the GPU"
        );
    }

    /// The bare names `profile` allows or denies.
    #[cfg(unix)]
    fn names(profile: &str) -> Vec<String> {
        use ral_core::data::FOValue;

        let mut shell = ral_core::test_helper::core_shell();
        let value = ral_core::shell::load::evaluate_closed(
            &ral_core::shell::runtime::Mooring::adrift(),
            &mut shell,
            profile,
            &ral_core::source::SourceOrigin::named("<test:names>"),
            None,
        )
        .expect("the profile evaluates");
        let value = FOValue::try_from(&value).expect("a profile is data");
        let exec = value.field("exec").expect("the profile restricts exec");
        let targets = ["allow", "deny"]
            .into_iter()
            .filter_map(|key| exec.field(key));
        let targets = targets.flat_map(|list| list.as_list().unwrap_or_default());
        targets
            .filter_map(|target| match ral_core::data::datum::untag(target) {
                Some(("name", Some(name))) => name.as_str().map(str::to_owned),
                _ => None,
            })
            .collect()
    }

    /// `layer` without the exec allowances that name a host directory outside
    /// the fixture, which no golden can pin.
    #[cfg(unix)]
    fn pinnable(mut layer: ExtendedGrant) -> ExtendedGrant {
        const FIXTURE: &str = "/fixture/";
        let fixed = |target: &Target| match target {
            Target::Dir(place) if place.base == PathBase::Absolute => {
                place.payload.starts_with(FIXTURE)
            }
            _ => true,
        };
        if let Some(exec) = &mut layer.grant.exec {
            exec.allow.retain(fixed);
        }
        layer
    }

    /// What the agent reads of exarch's default boot grant, pinned, on a host
    /// all fixture: cwd, scratch, home and the credential under `/fixture`,
    /// the `PATH` a stub of every name `reasonable` names.  A selector or a
    /// literal tool root names the test host's own directories, which no
    /// golden can pin: those are left out.
    #[cfg(unix)]
    #[test]
    fn the_default_boot_grant_reads_as_pinned() {
        use ral_core::protocol::probe::Grants;
        use std::os::unix::fs::PermissionsExt;
        let bin = tempfile::tempdir().expect("a stub bin");
        for name in names(include_str!("../data/reasonable.exarch.ral")) {
            let stub = bin.path().join(name);
            std::fs::write(&stub, "").expect("a stub");
            std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = ral_core::path::utf8(bin.path()).expect("a Unicode tempdir");
        // An empty `XDG_*_HOME` is no override: the default under `HOME`.
        let xdg = PathBase::all().filter_map(|anchor| match anchor {
            PathBase::Xdg(kind) => Some((kind.env_var(), "")),
            _ => None,
        });
        let env = [("HOME", "/fixture/home"), ("PATH", path)]
            .into_iter()
            .chain(xdg);
        let cwd = CwdPath::new(PathBuf::from("/fixture/work")).expect("an absolute cwd");
        let resolver = GrantResolver::at(EnvVars::from_pairs(env).unwrap(), cwd)
            .with_scratch(Some("/fixture/scratch"));
        let credential = PathBuf::from("/fixture/home/.local/state/exarch/credentials.json");
        let own = Path::new("/fixture/bin/exarch");
        let Invocation { stack, .. } =
            compose(&resolver, "reasonable", None, &[], &[credential], Some(own)).unwrap();
        let grants = Grants::of(&stack);
        crate::prompt::pin_grant_section(
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/src/policy/golden/default-boot-grant.md"
            )),
            &Grants {
                layers: grants.layers.into_iter().map(pinnable).collect(),
                gpu_unheld: false,
                exec_spawn_only: false,
            },
        );
    }

    #[test]
    fn for_workspace_covers_folder_modes_and_all_six_profiles() {
        use crate::app::{EXARCH, Scratch};
        use ral_core::authority::policy::{Flag, FsOp};
        use strum::VariantArray as _;

        let scratch = Scratch::for_test(EXARCH, "for-workspace").unwrap();
        let ro_root = scratch.test_sibling("ro").unwrap();
        let rw_root = scratch.test_sibling("rw").unwrap();
        let ro = ro_root.path().to_path_buf();
        let rw = rw_root.path().to_path_buf();
        let runtime = ral_core::test_helper::core_runtime();

        // 0 folders picks scratch as cwd and withholds Detach on confined profiles.
        let (stack, empty_cwd) = for_workspace(Profile::Reasonable, &[], &scratch).unwrap();
        assert_eq!(empty_cwd.as_path(), scratch.path());
        assert!(!stack.permits(Flag::Shell(ShellVerb::Detach)));
        assert!(stack.permits(Flag::Shell(ShellVerb::Chdir)));

        // Mixed folders pick first writable as cwd; read-only forbids write.
        let (stack, mixed_cwd) = for_workspace(
            Profile::Reasonable,
            &[(ro.clone(), true), (rw.clone(), false)],
            &scratch,
        )
        .unwrap();
        assert_eq!(mixed_cwd.as_path(), rw.as_path());
        let admits = |op, path: &Path| {
            stack.admits_fs(runtime.baseline(), op, &ral_core::test_helper::trace(path))
        };
        assert!(admits(FsOp::Read, &ro.join("a")));
        assert!(!admits(FsOp::Write, &ro.join("a")));
        assert!(admits(FsOp::Read, &rw.join("b")));
        assert!(admits(FsOp::Write, &rw.join("b")));

        // Read-only profile forces read-only even when folder flag says writable.
        let (ro_stack, ro_cwd) =
            for_workspace(Profile::ReadOnly, &[(rw.clone(), false)], &scratch).unwrap();
        assert_eq!(ro_cwd.as_path(), rw.as_path());
        assert!(ro_stack.admits_fs(
            runtime.baseline(),
            FsOp::Read,
            &ral_core::test_helper::trace(rw.join("c")),
        ));
        assert!(!ro_stack.admits_fs(
            runtime.baseline(),
            FsOp::Write,
            &ral_core::test_helper::trace(rw.join("c")),
        ));

        // All six profiles resolve cleanly; only Dangerous remains ambient.
        for &profile in Profile::VARIANTS {
            let (s, _) = for_workspace(profile, &[(rw.clone(), false)], &scratch).unwrap();
            if matches!(profile, Profile::Dangerous) {
                assert!(!s.is_restrictive());
                assert!(s.permits(Flag::Shell(ShellVerb::Detach)));
            } else {
                assert!(s.is_restrictive());
                assert!(!s.permits(Flag::Shell(ShellVerb::Detach)));
                assert!(s.permits(Flag::Shell(ShellVerb::Chdir)));
                assert!(!s.fs_is_top());
                assert!(!s.exec_is_top());
            }
            if matches!(profile, Profile::Confined) {
                assert_eq!(s.net(), Some(Net::Offline));
            }
        }
    }
}
