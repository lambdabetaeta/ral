//! Capability composition for exarch.
//!
//! ```text
//!   ceiling = base ◁ extend?
//!   stack   = [ceiling, restrict₁, restrict₂, ..., deny(restricts)?, deny(credentials)?, self?]
//! ```
//!
//! One optional extension shapes the ceiling, in its own layer; every other
//! composition is the [`GrantStack`] itself — each `--restrict` file, and
//! each deny carve-out, is pushed as its own layer rather than folded ahead
//! of time, so the stack's own per-check fold is the one meet that ever
//! runs.  Composition is explicit — nothing is auto-loaded.

mod base;
mod load;

use base::resolve_base;
pub(crate) use base::spawn_bases;
pub use base::{Base, base_value, parse_base};
use load::{absolute_in, load_capabilities_ral, load_fragment_ral};
use ral_core::authority::grant::freeze::{FreezeCtx, Place, host_absolute};
use ral_core::authority::grant::value::{Axes, ExecTable, FsTable, GrantValue, Target};
use ral_core::authority::policy::{GrantLayer, GrantStack, ShellVerb};
use ral_core::environ::EnvVars;
use ral_core::error::Error;
use ral_core::fact::{
    ExarchFailure, HostFailure, InvalidCause, InvalidFailure, PolicyFailure, Reason,
};
use ral_core::io::terminal::TerminalState;
use ral_core::path::CwdPath;
use ral_core::shell::grant::{decode_fragment, decode_grant};
use std::path::{Path, PathBuf};

/// Compose a session's effective [`GrantStack`], with the restrict files'
/// absolute paths.
///
/// `base_name` selects a bake-in profile from `base`.  Every profile freezes
/// against the session's `HOME`, working directory and `scratch` (the spelling
/// of the directory the host made for the session before any policy froze) as
/// it loads, so the extension and every layer push run on already-resolved
/// bundles.  Wherever
/// some layer's `fs` restricts, each restrict file's own path joins a deny
/// layer, putting the bytes that shape the agent's permissions beyond its
/// reach; the extend file does not, since extending authority is a
/// trust-source concern rather than a containment one.  On the same
/// footing the stack denies
/// [`provider::credential_files`](crate::provider::credential_files) in
/// its own layer.  Last, wherever some layer's exec restricts, a layer
/// excludes exarch's own binary from exec, so the agent cannot start exarch.
/// `own` supplies the binary's boot-pinned path when exec is restricted.
/// A session whose fs and exec are unrestricted gets no exclusion, so
/// `dangerous` is ambient authority and needs no OS sandbox.
///
/// # Errors
/// Unknown `base_name`, a profile that fails to load, or an exarch binary
/// that cannot be named.
pub fn for_invocation(
    cwd: &CwdPath,
    scratch: &str,
    base_name: &str,
    extension: Option<&Path>,
    restrict_files: &[PathBuf],
    own: Option<&Path>,
) -> Result<Invocation, Error> {
    let ctx = FreezeCtx::at(EnvVars::new(), cwd.clone()).with_scratch(Some(scratch));
    let credentials = crate::provider::credential_files();
    compose(
        &ctx,
        base_name,
        extension,
        restrict_files,
        &credentials,
        own,
    )
}

/// [`for_invocation`] against `ctx`, carving out `credentials`.
fn compose(
    ctx: &FreezeCtx,
    base_name: &str,
    extension: Option<&Path>,
    restrict_files: &[PathBuf],
    credentials: &[PathBuf],
    own: Option<&Path>,
) -> Result<Invocation, Error> {
    let cwd = ctx.cwd();
    // The loader evaluates ral source, so it needs a Shell.  This one is
    // scaffolding: the caller builds the session's real shell separately, from
    // the frozen GrantStack returned here.
    let mut load_shell = ral_core::HostSurface::default()
        .shell(TerminalState::default(), cwd.clone())
        .map_err(|e| e.with_context("the capability loader cannot start"))?;

    let mut ceiling: GrantLayer = resolve_base(parse_base(base_name)?, ctx)?;
    if let Some(path) = extension {
        let abs = absolute_in(cwd, path);
        ceiling = ceiling.extend(load_fragment_ral(
            &ral_core::shell::runtime::Mooring::adrift(),
            &mut load_shell,
            &abs,
            "--extend",
            ctx,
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
            ctx,
        )?);
    }

    let stack = secure_host_stack_with(stack, &restricts, ctx, credentials, own)?;

    Ok(Invocation { stack, restricts })
}

/// Seal a host-side [`GrantStack`] with restrict-file, credential, and own-binary
/// exclusions wherever filesystem or exec is restricted.
///
/// # Errors
/// Fails if any restrict, credential, or binary path cannot be frozen or excluded.
pub fn secure_host_stack(
    stack: GrantStack,
    restricts: &[PathBuf],
    ctx: &FreezeCtx,
) -> Result<GrantStack, Error> {
    let credentials = crate::provider::credential_files();
    let own = ral_core::authority::sandbox::pinned_arg0()
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_exe().ok());
    secure_host_stack_with(stack, restricts, ctx, &credentials, own.as_deref())
}

fn secure_host_stack_with(
    mut stack: GrantStack,
    restricts: &[PathBuf],
    ctx: &FreezeCtx,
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
            stack.push(deny_layer(restricts, ctx)?);
        }
        stack.push(deny_layer(credentials, ctx)?);
    }

    // On the same footing: exec unrestricted asked not to be confined, and an
    // exec exclusion would confine every launch, which on Linux needs bwrap.
    // A child a `dangerous` parent narrows thus runs exarch, regaining only the
    // parent's own authority.
    if !stack.exec_is_top() {
        stack.push(self_layer(own, ctx)?);
    }

    Ok(stack)
}

/// Build a host-side [`GrantStack`] and initial working directory for a set of
/// shared workspace folders under `base`.
///
/// # Errors
/// Fails if `cwd` is invalid, a profile or folder path fails to freeze, or
/// sealing the stack fails.
pub fn for_workspace(
    base: Base,
    folders: &[(PathBuf, bool)],
    scratch: &crate::app::Scratch,
) -> Result<(GrantStack, CwdPath), Error> {
    let writable = |read_only: bool| !read_only && !base.confines_writes();
    let chosen_cwd = if base.confines_writes() {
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
    let ctx = FreezeCtx::at(EnvVars::new(), cwd.clone()).with_scratch(Some(scratch.spelling()));

    let mut ceiling = resolve_base(base, &ctx)?;
    if !matches!(base, Base::Dangerous) {
        let mut fs_read = Vec::new();
        let mut fs_write = Vec::new();
        let mut exec_allow = Vec::new();
        for (folder, read_only) in folders {
            let place = Place::from(&host_absolute(folder)?);
            fs_read.push(place.clone());
            if writable(*read_only) {
                fs_write.push(place.clone());
                if matches!(base, Base::Reasonable | Base::Minimal | Base::Confined) {
                    exec_allow.push(Target::Dir(place));
                }
            }
        }
        if !fs_read.is_empty() || !fs_write.is_empty() || !exec_allow.is_empty() {
            let fragment = decode_fragment(
                GrantValue::from(Axes {
                    fs: Some(FsTable {
                        read: fs_read,
                        write: fs_write,
                        ..FsTable::default()
                    }),
                    exec: (!exec_allow.is_empty()).then_some(ExecTable {
                        allow: exec_allow,
                        ..ExecTable::default()
                    }),
                    ..Axes::default()
                })
                .as_ref(),
                "workspace",
                &ctx,
            )?;
            ceiling = ceiling.extend(fragment);
        }
    }

    let mut stack = GrantStack::default();
    stack.push(ceiling);
    // Withhold `Detach` so host folder withdrawal accounts for every child process.
    if !matches!(base, Base::Dangerous) {
        let shell_layer = decode_grant(
            GrantValue::from(Axes {
                shell: Some([ShellVerb::Chdir].into()),
                ..Axes::default()
            })
            .as_ref(),
            "workspace",
            &ctx,
        )?;
        stack.push(shell_layer);
    }

    let stack = secure_host_stack(stack, &[], &ctx)?;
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

/// Resolve a bake-in base for a spawned child — the layer a caller pushes onto
/// the parent's stack, and the narrower every spawn grant naming a base
/// resolves through.
///
/// Frozen against the child's working directory and scratch, which `ctx`
/// carries. The stack is the meet, so a spawn narrowing a child only ever adds
/// a layer; naming a base looser than the parent changes nothing once folded.
///
/// # Errors
/// Unknown `base_name`.
pub fn base_layer(base_name: &str, ctx: &FreezeCtx) -> Result<GrantLayer, Error> {
    let anchor = FreezeCtx::at(EnvVars::new(), ctx.cwd().clone());
    resolve_base(parse_base(base_name)?, &anchor.with_scratch(ctx.scratch()))
}

/// A deny layer carving `paths` out of an otherwise-unrestricted fs policy.
/// A constructor, not a mutator, since composition is the stack: each caller
/// pushes the layer this returns.
///
/// Each path's walk holds the object it names, which the in-process check and
/// the OS sandbox profiles each judge, expanded to the firmlink variants.
/// A path [`host_absolute`] refuses fails the layer whole: a deny that named
/// nothing would fail open.
fn deny_layer(paths: &[PathBuf], ctx: &FreezeCtx) -> Result<GrantLayer, Error> {
    let deny = paths
        .iter()
        .map(|p| host_absolute(p).map(|held| Place::from(&held)))
        .collect::<Result<_, _>>()?;
    let fs = FsTable {
        deny,
        ..FsTable::default()
    };
    carve_out(
        Axes {
            fs: Some(fs),
            ..Axes::default()
        },
        ctx,
    )
}

/// Exclude the boot-pinned binary `own` from exec. Called only when exec is
/// restricted; refuses if `own` is `None`. An fs exclusion would refuse every
/// bundled tool.
fn self_layer(own: Option<&Path>, ctx: &FreezeCtx) -> Result<GrantLayer, Error> {
    let exe = own.ok_or_else(|| {
        Error::new(Reason::Host(Box::new(HostFailure::Exarch(
            ExarchFailure::Policy(PolicyFailure::OwnBinaryUnpinned),
        ))))
    })?;
    let exec = ExecTable {
        deny: vec![Target::File(Place::from(&host_absolute(exe)?))],
        ..ExecTable::default()
    };
    carve_out(
        Axes {
            exec: Some(exec),
            ..Axes::default()
        },
        ctx,
    )
}

/// `t ⊕ excluded`: every request less what `excluded` denies, read as an
/// extension of the top, as `--extend` reads a fragment.
fn carve_out(excluded: Axes, ctx: &FreezeCtx) -> Result<GrantLayer, Error> {
    let fragment = decode_fragment(GrantValue::from(excluded).as_ref(), "exarch", ctx)?;
    Ok(GrantLayer::root().extend(fragment))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    #[cfg(unix)]
    use ral_core::authority::grant::freeze::Anchor;
    use ral_core::authority::grant::value::LayerValue;
    use ral_core::authority::policy::Net;
    use ral_core::data::FOValue;
    #[cfg(unix)]
    use ral_core::data::datum::untag;

    /// The scratch spelling every test here freezes `scratch` places against:
    /// no test makes anything in it.
    fn scratch() -> String {
        std::env::temp_dir()
            .join("a-session-scratch")
            .to_string_lossy()
            .into_owned()
    }

    /// A spawned child's anchor at `cwd`, over [`scratch`].
    fn ctx_at(cwd: &Path) -> FreezeCtx {
        let cwd = ral_core::path::CwdPath::new(cwd.to_path_buf()).expect("an absolute cwd");
        FreezeCtx::at(EnvVars::new(), cwd).with_scratch(Some(scratch()))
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

    /// A carve-out the decoder refuses is refused in its words, hint and all.
    #[cfg(unix)]
    #[test]
    fn a_refused_carve_out_is_refused_in_the_decoders_words() {
        let ctx = ctx_at(&std::env::temp_dir());
        let why = deny_layer(&[PathBuf::from("/")], &ctx).unwrap_err();
        let Reason::Invalid(failure) = &why.reason else {
            panic!("invalid grant")
        };
        assert!(matches!(
            failure.cause,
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
        let err = for_invocation(
            &CwdPath::new(std::env::temp_dir()).expect("temporary cwd"),
            &scratch(),
            "reasonable",
            None,
            &[],
            None,
        )
        .unwrap_err();
        assert_eq!(
            err.reason,
            Reason::Host(Box::new(HostFailure::Exarch(ExarchFailure::Policy(
                PolicyFailure::OwnBinaryUnpinned
            ))))
        );
    }

    #[test]
    fn a_spawn_base_narrower_returns_the_original_typed_policy_refusal() {
        let ctx = ctx_at(&std::env::temp_dir());
        let direct = base_layer("unknown-base", &ctx).unwrap_err();
        let narrowed = ral_core::SpawnGrant::Base("unknown-base".into())
            .layer(base_layer, &ctx)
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
        let layers: Vec<&GrantLayer> = stack.layers().collect();
        let (own_layer, rest) = layers.split_last().expect("a self layer");
        for layer in rest {
            let denies = layer.axes().exec.map(|exec| exec.deny);
            assert!(denies.is_none_or(|d| d.is_empty()), "{layer:?}");
        }
        let data = |axes: Axes| FOValue::from(GrantValue::from(axes));
        let excluded = Axes {
            exec: Some(ExecTable {
                deny: vec![Target::File(Place::from(&host_absolute(&own).unwrap()))],
                ..ExecTable::default()
            }),
            ..Axes::default()
        };
        assert_eq!(
            own_layer.value(),
            LayerValue {
                grant: data(Axes::default()),
                fragment: Some(data(excluded)),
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
        let ctx = ctx_at(&std::env::temp_dir());
        let confined = base_layer("confined", &ctx).unwrap();
        assert_eq!(
            confined.axes().net,
            Some(Net::Offline),
            "confined layer has net off"
        );
        let minimal = base_layer("minimal", &ctx).unwrap();

        let mut stack = GrantStack::root();
        stack.push(confined);
        stack.push(minimal);
        assert!(
            stack.net().is_some(),
            "naming a looser base must not turn the network back on"
        );
        assert!(
            stack.gpu().is_some(),
            "naming a looser base must not hand back the GPU"
        );
    }

    /// The bare names `profile` allows or denies.
    #[cfg(unix)]
    fn names(profile: &str) -> Vec<String> {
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
    fn pinnable(mut layer: LayerValue) -> LayerValue {
        const FIXTURE: &str = "/fixture/";
        let fixed = |target: &FOValue| match untag(target) {
            Some(("dir", Some(place))) => match untag(place) {
                Some(("absolute", Some(path))) => {
                    path.as_str().is_none_or(|p| p.starts_with(FIXTURE))
                }
                _ => true,
            },
            _ => true,
        };
        let FOValue::Map { entries } = &mut layer.grant else {
            return layer;
        };
        for (_, exec) in entries.iter_mut().filter(|(key, _)| key == "exec") {
            let FOValue::Map { entries } = exec else {
                continue;
            };
            for (_, list) in entries.iter_mut().filter(|(key, _)| key == "allow") {
                if let FOValue::List { items } = list {
                    items.retain(fixed);
                }
            }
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
        let xdg = Anchor::all().filter_map(|anchor| match anchor {
            Anchor::Xdg(kind) => Some((kind.env_var(), "")),
            _ => None,
        });
        let env = [("HOME", "/fixture/home"), ("PATH", path)]
            .into_iter()
            .chain(xdg);
        let cwd = CwdPath::new(PathBuf::from("/fixture/work")).expect("an absolute cwd");
        let ctx = FreezeCtx::at(EnvVars::from_pairs(env).unwrap(), cwd)
            .with_scratch(Some("/fixture/scratch"));
        let credential = PathBuf::from("/fixture/home/.local/state/exarch/credentials.json");
        let own = Path::new("/fixture/bin/exarch");
        let Invocation { stack, .. } =
            compose(&ctx, "reasonable", None, &[], &[credential], Some(own)).unwrap();
        let grants = Grants::of(&stack);
        crate::prompt::pin_grant_section(
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/src/policy/golden/default-boot-grant.md"
            )),
            &Grants {
                layers: grants.layers.into_iter().map(pinnable).collect(),
                withholds_gpu: true,
            },
        );
    }

    #[test]
    fn for_workspace_covers_folder_modes_and_all_six_bases() {
        use crate::app::{EXARCH, Scratch};
        use ral_core::authority::policy::{Flag, FsOp};
        use strum::VariantArray as _;

        let scratch = Scratch::for_test(EXARCH, "for-workspace").unwrap();
        let ro_root = scratch.test_sibling("ro").unwrap();
        let rw_root = scratch.test_sibling("rw").unwrap();
        let ro = ro_root.path().to_path_buf();
        let rw = rw_root.path().to_path_buf();
        let runtime = ral_core::test_helper::core_runtime();

        // 0 folders picks scratch as cwd and withholds Detach on confined bases.
        let (stack, empty_cwd) = for_workspace(Base::Reasonable, &[], &scratch).unwrap();
        assert_eq!(empty_cwd.as_path(), scratch.path());
        assert!(!stack.permits(Flag::Shell(ShellVerb::Detach)));
        assert!(stack.permits(Flag::Shell(ShellVerb::Chdir)));

        // Mixed folders pick first writable as cwd; read-only forbids write.
        let (stack, mixed_cwd) = for_workspace(
            Base::Reasonable,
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

        // Read-only base forces read-only even when folder flag says writable.
        let (ro_stack, ro_cwd) =
            for_workspace(Base::ReadOnly, &[(rw.clone(), false)], &scratch).unwrap();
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

        // All six bases resolve cleanly; only Dangerous remains ambient.
        for &base in Base::VARIANTS {
            let (s, _) = for_workspace(base, &[(rw.clone(), false)], &scratch).unwrap();
            if matches!(base, Base::Dangerous) {
                assert!(!s.is_restrictive());
                assert!(s.permits(Flag::Shell(ShellVerb::Detach)));
            } else {
                assert!(s.is_restrictive());
                assert!(!s.permits(Flag::Shell(ShellVerb::Detach)));
                assert!(s.permits(Flag::Shell(ShellVerb::Chdir)));
                assert!(!s.fs_is_top());
                assert!(!s.exec_is_top());
            }
            if matches!(base, Base::Confined) {
                assert_eq!(s.net(), Some(Net::Offline));
            }
        }
    }
}
