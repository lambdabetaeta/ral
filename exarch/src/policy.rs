//! Capability composition for exarch.
//!
//! ```text
//!   ceiling = profile ◁ extend?
//!   stack   = [ceiling, {restrict₁, restrict₂, ...}, deny(files)?, deny(credentials)?, self?]
//! ```
//!
//! The optional extension widens the ceiling. Restrictions are peers under it, in no order;
//! exclusions are separate layers.

mod load;
mod profile;

use crate::failure::{ExarchFailure, PolicyFailure};
use crate::provider::credentials_dir;
pub use load::{CapabilityFile, Sandbox};
use profile::resolve;
pub(crate) use profile::spawn_profiles;
pub use profile::{Profile, parse_profile, profile_grant};
use ral_core::authority::grant::freeze::{GrantResolver, WrittenPath, host_absolute};
use ral_core::authority::grant::value::{Grant, Side, Target, listed};
use ral_core::authority::policy::{GrantStack, Layer, ShellVerb};
use ral_core::environ::EnvVars;
use ral_core::error::Error;
use ral_core::fact::{GrantFailure, InvalidCause, InvalidFailure, Reason};
use ral_core::path::{CwdPath, XdgKind};
#[cfg(target_os = "linux")]
use ral_core::shell::load::LoadError;
use std::path::{Path, PathBuf};

/// The [`GrantStack`] of `sandbox`.
///
/// Grants resolve against the session's home, working directory and scratch directory.
/// A filesystem restriction excludes restrict files and credentials; an exec restriction
/// excludes the boot-pinned binary at `own`.
///
/// # Errors
/// An unknown base, a grant that cannot be resolved, or an exarch binary
/// that cannot be named.
pub fn for_invocation(
    scratch: &str,
    sandbox: &Sandbox,
    own: Option<&Path>,
) -> Result<GrantStack, Error> {
    let resolver = resolver(&sandbox.cwd, scratch)?;
    compose(
        &resolver,
        sandbox,
        &crate::provider::credential_places(),
        own,
    )
}

/// What a session's grants resolve against. An agent of an earlier launch may have written `cwd`,
/// where this one only reads it.
fn resolver(cwd: &CwdPath, scratch: &str) -> Result<GrantResolver, Error> {
    GrantResolver::at(EnvVars::new(), cwd.clone())
        .with_scratch(Some(scratch))
        .with_cwd_rewritable()
}

/// [`for_invocation`] against `resolver`, carving out `credentials`.
fn compose(
    resolver: &GrantResolver,
    sandbox: &Sandbox,
    credentials: &[PathBuf],
    own: Option<&Path>,
) -> Result<GrantStack, Error> {
    let file = sandbox.extend.as_deref();
    let named = file.map_or_default(|read| read.named("--extend"));
    let extension = file.map(|read| (named.as_str(), &read.grant));
    let ceiling = resolve(parse_profile(&sandbox.base)?, extension, resolver);
    let mut stack = GrantStack::default();
    stack.push(ceiling.map_err(with_the_file)?);
    push_restricts(&mut stack, &sandbox.restrict, resolver)?;
    let files = hidden(file.into_iter().chain(&sandbox.restrict));
    secure_host_stack_with(stack, &files, resolver, credentials, own)
}

/// The link, where it leads and the line to add, where `error` refuses a grant for a link that an
/// agent may move.
fn led(error: &Error) -> Option<[&str; 3]> {
    if let Reason::Invalid(failure) = &error.reason
        && let InvalidCause::Grant(GrantFailure::Led { link, target, add }) = &failure.detail.cause
    {
        return Some([link, target, add]);
    }
    None
}

/// `error`, with where a person writes the line that it asks for.
fn with_the_file(error: Error) -> Error {
    let hint = led(&error).map(|[.., add]| {
        format!(
            "Write `return [{add}]` in a file outside this folder and pass it with `--extend`. If \
             you pass one already, add this to its lists."
        )
    });
    error.with_hints(hint)
}

/// The paths of `files`, and of what they `use`.
fn hidden<'a>(files: impl IntoIterator<Item = &'a CapabilityFile>) -> Vec<PathBuf> {
    (files.into_iter())
        .flat_map(|read| std::iter::once(&read.path).chain(&read.uses))
        .cloned()
        .collect()
}

/// Push what each of `files` says, as peers.
fn push_restricts(
    stack: &mut GrantStack,
    files: &[CapabilityFile],
    resolver: &GrantResolver,
) -> Result<(), Error> {
    let peers = (files.iter())
        .map(|read| (read.named("--restrict"), read.grant.clone()))
        .collect();
    stack.push_peers(resolver.under(stack).peers(peers)?);
    Ok(())
}

/// A place's own ceiling over every engine that it keeps: what `restrict_files` say, or
/// nothing. It is read in this process's directory and environment, and the agent has a say
/// in neither.
///
/// # Errors
/// A file that fails to load, or an exclusion that cannot be made.
#[cfg(target_os = "linux")]
pub(crate) fn house(
    cwd: &CwdPath,
    restrict_files: &[PathBuf],
    scratch: &str,
) -> Result<GrantStack, LoadError> {
    let mut stack = GrantStack::default();
    if restrict_files.is_empty() {
        return Ok(stack);
    }
    let resolver = resolver(cwd, scratch)?;
    let files = CapabilityFile::all(restrict_files, "--restrict", cwd)?;
    push_restricts(&mut stack, &files, &resolver)?;
    Ok(secure_host_stack(stack, &hidden(&files), &resolver)?)
}

/// Seal a host-side [`GrantStack`] with capability-file, credential, and own-binary
/// exclusions wherever filesystem or exec is restricted.
///
/// # Errors
/// Fails if any file, credential, or binary path cannot be resolved or excluded.
pub(crate) fn secure_host_stack(
    stack: GrantStack,
    files: &[PathBuf],
    resolver: &GrantResolver,
) -> Result<GrantStack, Error> {
    let credentials = crate::provider::credential_places();
    let own = ral_core::authority::sandbox::pinned_arg0()
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_exe().ok());
    secure_host_stack_with(stack, files, resolver, &credentials, own.as_deref())
}

fn secure_host_stack_with(
    mut stack: GrantStack,
    files: &[PathBuf],
    resolver: &GrantResolver,
    credentials: &[PathBuf],
    own: Option<&Path>,
) -> Result<GrantStack, Error> {
    let resolver = &resolver.under(&stack);
    // Our own credentials, the sockets that take the user's word and the
    // `--extend` and `--restrict` files are the authority a grant is *made of*, never something it
    // hands out, so they are carved out in their own layer, where no profile can
    // forget them and no `--extend` can widen them back.  Only where some
    // layer's fs restricts: an unrestricted session asked not to be confined,
    // and a layer holding these exclusions would confine its fs (on Windows, to
    // "every path less some", which refuses every launch).  Under an
    // unrestricted fs both kinds of file are thus editable by the agent.
    if !stack.fs_is_top() {
        if !files.is_empty() {
            stack.push(deny_layer(files, &[], resolver)?);
        }
        // On Linux a mask covers only what is there when a command starts.
        for app in crate::app::APPS
            .iter()
            .filter(|app| app.windows_dir().is_some())
        {
            let made = app.windows().and_then(|_| Ok(credentials_dir(*app)?));
            made.map_err(|why| {
                let unmade = PolicyFailure::HiddenUnmade(why.to_string());
                Error::new(Reason::host(&ExarchFailure::Policy(unmade)))
            })?;
        }
        // Resuming believes what a log says of its sandbox.
        let states: Vec<_> = (crate::app::APPS.iter())
            .filter_map(|app| app.xdg_dir(XdgKind::State))
            .collect();
        stack.push(deny_layer(credentials, &states, resolver)?);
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
    let resolver = resolver(&cwd, scratch.spelling())?;

    let widening = if matches!(profile, Profile::Dangerous) {
        None
    } else {
        let mut fs_read = Vec::new();
        // Said again, since it may lie in a read-only folder.
        let mut fs_write = vec![WrittenPath::from(&host_absolute(scratch.path())?)];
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
        Some(Grant {
            allow: Side {
                read: listed(fs_read),
                write: listed(fs_write),
                run: listed(exec_allow),
                ..Side::default()
            },
            ..Grant::default()
        })
    };

    let extension = widening.as_ref().map(|grant| ("workspace", grant));
    let mut ceiling = resolve(profile, extension, &resolver)?;
    if let Some(widening) = widening {
        // `gitdir` may lead into a read-only folder, from a linked worktree.
        for (folder, _) in folders
            .iter()
            .filter(|(_, read_only)| !writable(*read_only))
        {
            ceiling = ceiling.unwritten_in(folder)?;
        }
        // Said twice: judged as one with the profile, then added back, as the strip takes it too.
        ceiling = ceiling.extend(widening.resolve_extension("workspace", &resolver)?);
    }

    let mut stack = GrantStack::default();
    stack.push(ceiling);
    // Withhold `Detach` so host folder withdrawal accounts for every child process.
    if !matches!(profile, Profile::Dangerous) {
        let shell_layer = Grant {
            allow: Side {
                shell: listed([ShellVerb::Chdir]),
                ..Side::default()
            },
            ..Grant::default()
        }
        .resolve("workspace", &resolver)?;
        stack.push(shell_layer);
    }

    let stack = secure_host_stack(stack, &[], &resolver)?;
    Ok((stack, cwd))
}

/// Resolve a built-in profile where the child stands, but for the overlay, so that no scoped
/// `HOME`, `XDG_*` or tool variable moves a name's meaning.
///
/// It is silent on `env`, so a helper keeps its parent's variables.
///
/// # Errors
/// The profile is unknown or its grant cannot be resolved.
pub fn resolve_profile(profile_name: &str, at: &GrantResolver) -> Result<Layer, Error> {
    let resolver = at.unscoped().with_cwd_rewritable()?;
    let mut grant = profile_grant(parse_profile(profile_name)?)?;
    grant.allow.env = None;
    let prefix = format!("capability file <built-in:{profile_name}>");
    grant.resolve(&prefix, &resolver)
}

/// Deny `hidden` outright and `kept` for writing; fail the layer if any path cannot be resolved,
/// or is reached through a link that an agent may move.
fn deny_layer(
    hidden: &[PathBuf],
    kept: &[PathBuf],
    resolver: &GrantResolver,
) -> Result<Layer, Error> {
    let places = |paths: &[PathBuf]| {
        (paths.iter())
            .map(|path| host_absolute(path).map(|held| WrittenPath::from(&held)))
            .collect::<Result<Vec<_>, _>>()
    };
    Grant {
        deny: Side {
            read: listed(places(hidden)?),
            write: listed(places(kept)?),
            ..Side::default()
        },
        ..Grant::default()
    }
    .resolve("exarch", resolver)
    .map_err(|error| match led(&error) {
        Some([link, target, _]) => {
            let [link, target] = [link, target].map(str::to_owned);
            let moved = PolicyFailure::HiddenThroughLink { link, target };
            Error::new(Reason::host(&ExarchFailure::Policy(moved)))
        }
        None => error,
    })
}

/// Exclude the boot-pinned binary `own` from exec. Called only when exec is
/// restricted; refuses if `own` is `None`. An fs exclusion would refuse every
/// bundled tool.
fn self_layer(own: Option<&Path>, resolver: &GrantResolver) -> Result<Layer, Error> {
    let exe = own.ok_or_else(|| {
        Error::new(Reason::host(&ExarchFailure::Policy(
            PolicyFailure::OwnBinaryUnpinned,
        )))
    })?;
    // Whoever may move a link to exarch has the next launch already.
    Grant {
        deny: Side {
            run: listed([Target::File(WrittenPath::from(&host_absolute(exe)?))]),
            ..Side::default()
        },
        ..Grant::default()
    }
    .resolve(
        "exarch",
        &GrantResolver::at(EnvVars::new(), resolver.cwd().clone()),
    )
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    #[cfg(unix)]
    use ral_core::authority::grant::freeze::PathBase;
    #[cfg(unix)]
    use ral_core::authority::grant::value::Item;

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

    /// `pairs`, and none of this host's `XDG_*_HOME`: an empty one is no override.
    #[cfg(unix)]
    fn alone<const N: usize>(pairs: [(&str, &str); N]) -> EnvVars {
        let xdg = PathBase::all().filter_map(|anchor| match anchor {
            PathBase::Xdg(kind) => Some((kind.env_var(), "")),
            _ => None,
        });
        EnvVars::from_pairs(pairs.into_iter().chain(xdg)).unwrap()
    }

    /// A carve-out the resolve refuses is refused in its words, hint and all.
    #[cfg(unix)]
    #[test]
    fn a_carve_out_preserves_the_resolution_error() {
        let resolver = resolver_at(&std::env::temp_dir());
        let why = deny_layer(&[PathBuf::from("/")], &[], &resolver).unwrap_err();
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
                .any(|hint| hint.starts_with("Name what to deny"))
        );
    }

    fn invocation(
        dir: &Path,
        profile: &str,
        restricts: &[PathBuf],
        own: Option<&Path>,
    ) -> Result<GrantStack, Error> {
        for_invocation(&scratch(), &sandbox(dir, profile, None, restricts), own)
    }

    /// As the command line says it.
    fn sandbox(
        dir: &Path,
        profile: &str,
        extension: Option<&PathBuf>,
        restricts: &[PathBuf],
    ) -> Sandbox {
        let cwd = CwdPath::new(dir.to_path_buf()).unwrap();
        let read = |files: &[_], flag| {
            CapabilityFile::all(files, flag, &cwd).unwrap_or_else(|why| panic!("{}", why.plain()))
        };
        Sandbox {
            extend: read(extension.map_or(&[], std::slice::from_ref), "--extend")
                .pop()
                .map(Box::new),
            restrict: read(restricts, "--restrict"),
            base: profile.into(),
            cwd,
        }
    }

    #[test]
    fn an_unpinned_reasonable_session_refuses_to_compose() {
        let error = invocation(&std::env::temp_dir(), "reasonable", &[], None).unwrap_err();
        let unpinned = ExarchFailure::Policy(PolicyFailure::OwnBinaryUnpinned);
        assert_eq!(error.reason, Reason::host(&unpinned));
    }

    #[test]
    fn a_spawns_profile_is_refused_as_the_profile_is() {
        let resolver = resolver_at(&std::env::temp_dir());
        let direct = resolve_profile("unknown-profile", &resolver).unwrap_err();
        let narrowed = ral_core::SpawnGrant::Profile("unknown-profile".into())
            .resolve(resolve_profile, &resolver)
            .unwrap_err();
        assert_eq!(narrowed.reason, direct.reason);
        assert_eq!(narrowed.context(), direct.context());
    }

    #[test]
    fn the_self_layer_excludes_only_the_supplied_binary() {
        let dir = tempfile::tempdir().unwrap();
        let [own, sibling, restrict] =
            ["exarch", "sibling", "restrict.ral"].map(|name| dir.path().join(name));
        for (file, text) in [
            (&own, "fixture"),
            (&sibling, "sibling"),
            (&restrict, "return [allow: [run: [`dir `cwd .]]]\n"),
        ] {
            std::fs::write(file, text).unwrap();
        }
        let stack = invocation(dir.path(), "dangerous", &[restrict], Some(&own)).unwrap();
        let mut shell = ral_core::test_helper::core_shell();
        shell.push_session_stack(stack);
        let mut check =
            |file| ral_core::test_access::check_file(&mut shell, &ral_core::path::shown(file));
        check(&own).unwrap_err();
        check(&sibling).unwrap();
    }

    #[test]
    fn a_looser_profile_cannot_widen_a_restricted_parent() {
        let resolver = resolver_at(&std::env::temp_dir());
        let mut stack = GrantStack::root();
        for profile in ["confined", "minimal"] {
            stack.push(resolve_profile(profile, &resolver).unwrap());
        }
        assert!(stack.offline());
        assert!(stack.gpu_withheld());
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
        let allowed = value.field("allow").and_then(|side| side.field("run"));
        assert!(allowed.is_some(), "the profile restricts run");
        let denied = value.field("deny").and_then(|side| side.field("run"));
        let targets = allowed.into_iter().chain(denied);
        let targets = targets.flat_map(|list| list.as_list().unwrap_or_default());
        targets
            .filter_map(|target| match ral_core::data::datum::untag(target) {
                Some(("name", Some(name))) => name.as_str().map(str::to_owned),
                _ => None,
            })
            .collect()
    }

    /// `layer` without the exec allowances that name a host directory outside
    /// the fixture, nor the state folders, which are this host's: no golden can
    /// pin them.
    #[cfg(unix)]
    fn pinnable(mut layer: Grant) -> Grant {
        const FIXTURE: &str = "/fixture/";
        let fixed = |target: &Target| match target {
            Target::Dir(place) if place.base == PathBase::Absolute => {
                place.payload.starts_with(FIXTURE)
            }
            _ => true,
        };
        if let Some(run) = &mut layer.allow.run {
            run.retain(|item| match item {
                Item::One(target) => fixed(target),
                Item::Any => true,
            });
        }
        layer.deny.write = None;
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
        let env = [("HOME", "/fixture/home"), ("PATH", path)];
        let cwd = CwdPath::new(PathBuf::from("/fixture/work")).expect("an absolute cwd");
        let resolver =
            GrantResolver::at(alone(env), cwd.clone()).with_scratch(Some("/fixture/scratch"));
        let credential = PathBuf::from("/fixture/home/.local/state/exarch/credentials.json");
        let own = Path::new("/fixture/bin/exarch");
        let sandbox = Sandbox {
            cwd,
            base: "reasonable".into(),
            extend: None,
            restrict: vec![],
        };
        let stack = compose(&resolver, &sandbox, &[credential], Some(own)).unwrap();
        let grants = Grants::of(&stack, &EnvVars::new());
        crate::prompt::pin_grant_section(
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/src/policy/golden/default-boot-grant.md"
            )),
            &Grants {
                layers: grants.layers.into_iter().map(pinnable).collect(),
                gpu_unheld: false,
                exec_spawn_only: false,
                not_given: Vec::new(),
            },
        );
    }

    /// A project's links open nothing, whether this launch writes there or only reads; the line
    /// that the refusal gives, written in an extension, does.
    #[cfg(unix)]
    #[test]
    fn a_folder_that_the_project_links_to_opens_once_an_extension_says_so() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let [work, home, secret] = ["work", "home", "secret"].map(|name| root.join(name));
        for dir in [&work, &home, &secret] {
            std::fs::create_dir(dir).unwrap();
        }
        std::os::unix::fs::symlink(&secret, work.join("data")).unwrap();
        let path = work.join("data");
        let env =
            [("HOME", &home), ("PATH", &path)].map(|(name, path)| (name, path.to_str().unwrap()));
        let resolver = GrantResolver::at(alone(env), CwdPath::new(work.clone()).unwrap())
            .with_scratch(Some(scratch()))
            .with_cwd_rewritable()
            .unwrap();
        let (extension, own) = (home.join("mine.ral"), home.join("exarch"));
        let open = |profile: &str, source: &str| {
            std::fs::write(&extension, format!("return {source}\n")).unwrap();
            let sandbox = sandbox(&work, profile, Some(&extension), &[]);
            compose(&resolver, &sandbox, &[], Some(&own)).map_err(|refusal| refusal.plain())
        };
        let read = "[allow: [read: [`cwd data]]]";
        for (profile, asked) in [("reasonable", "()"), ("read-only", read), ("minimal", read)] {
            let refusal = open(profile, asked).unwrap_err();
            let line = refusal.split_once("add `` ").expect(&refusal).1;
            let line = line.split_once(" ``").expect(&refusal).0;
            open(profile, &format!("[{line}]"))
                .unwrap_or_else(|why| panic!("{profile}: {line}: {why}"));
        }
        // What only this launch reads, an earlier one may have written.
        assert!(open("read-only", "()").is_ok());
        let stack = open("minimal", "()").unwrap();
        let trace = ral_core::test_helper::trace(&extension);
        let runtime = ral_core::test_helper::core_runtime();
        let read = ral_core::authority::policy::FsOp::Read;
        assert!(!stack.admits_fs(runtime.baseline(), read, &trace));
    }

    /// What an extension lets be written leads no restriction, neither what it says nor its file.
    #[cfg(unix)]
    #[test]
    fn what_an_extension_writes_leads_no_restriction() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let [work, stuff, tools] = ["work", "stuff", "tools"].map(|name| root.join(name));
        for dir in [&work, &stuff, &tools] {
            std::fs::create_dir(dir).unwrap();
        }
        std::os::unix::fs::symlink(&tools, stuff.join("led")).unwrap();
        let write = |path: PathBuf, source: String| {
            std::fs::write(&path, source).unwrap();
            path
        };
        let extension = write(
            root.join("mine.ral"),
            format!("return [allow: [write: [`absolute '{}']]]", stuff.display()),
        );
        let runs = |dir: &Path| {
            format!(
                "return [allow: [run: [`dir `absolute '{}']]]",
                dir.display()
            )
        };
        let resolver = resolver_at(&work);
        let refusal = |restrict: PathBuf| {
            let sandbox = sandbox(&work, "minimal", Some(&extension), &[restrict]);
            compose(&resolver, &sandbox, &[], Some(&root.join("exarch")))
                .map(|_| ())
                .map_err(|refusal| refusal.plain())
        };
        let led = write(root.join("led.ral"), runs(&stuff.join("led")));
        assert!(refusal(led).unwrap_err().contains("stuff/led"));
        let plain = write(tools.join("plain.ral"), runs(&tools));
        refusal(plain).unwrap();
        assert!(
            refusal(stuff.join("led/plain.ral"))
                .unwrap_err()
                .contains("exarch hides")
        );
    }

    /// What a capability file `use`s is as much its word as the file is.
    #[test]
    fn a_file_that_an_extension_uses_is_hidden_with_it() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let (extension, used) = (root.join("mine.ral"), root.join("used.ral"));
        std::fs::write(&used, "let net = [`any]\n").unwrap();
        std::fs::write(
            &extension,
            "let m = use './used.ral'\nreturn [deny: [net: $m[net]]]\n",
        )
        .unwrap();
        let own = root.join("exarch");
        let sandbox = sandbox(&root, "minimal", Some(&extension), &[]);
        let stack = compose(&resolver_at(&root), &sandbox, &[], Some(&own)).unwrap();
        let runtime = ral_core::test_helper::core_runtime();
        for (file, open) in [
            (&extension, false),
            (&used, false),
            (&root.join("other"), true),
        ] {
            let trace = ral_core::test_helper::trace(file);
            let read = ral_core::authority::policy::FsOp::Read;
            assert_eq!(
                stack.admits_fs(runtime.baseline(), read, &trace),
                open,
                "{}",
                file.display()
            );
        }
    }

    /// The working directory is the first writable folder, else the first, else
    /// the scratch.
    #[test]
    fn a_workspace_opens_its_folders_as_the_profile_and_each_folder_allow() {
        use crate::app::{EXARCH, Scratch};
        use ral_core::authority::policy::{Flag, FsOp};
        use strum::VariantArray as _;

        let scratch = Scratch::for_test(EXARCH, "for-workspace").unwrap();
        let [ro, rw] = ["ro", "rw"].map(|name| scratch.test_sibling(name).unwrap());
        let [ro, rw] = [&ro, &rw].map(|dir| dir.path().to_path_buf());
        let runtime = ral_core::test_helper::core_runtime();
        let admits = |stack: &GrantStack, op, dir: &Path| {
            let path = ral_core::test_helper::trace(dir.join("file"));
            stack.admits_fs(runtime.baseline(), op, &path)
        };

        let (_, cwd) = for_workspace(Profile::Reasonable, &[], &scratch).unwrap();
        assert_eq!(cwd.as_path(), scratch.path());

        let folders = [(ro.clone(), true), (rw.clone(), false)];
        for &profile in Profile::VARIANTS {
            let (stack, cwd) = for_workspace(profile, &folders, &scratch).unwrap();
            let ambient = profile == Profile::Dangerous;
            let first = if profile.confines_writes() { &ro } else { &rw };
            assert_eq!(cwd.as_path(), first, "{profile}");
            assert_eq!(stack.is_restrictive(), !ambient, "{profile}");
            assert!(stack.permits(Flag::Shell(ShellVerb::Chdir)), "{profile}");
            let detaches = stack.permits(Flag::Shell(ShellVerb::Detach));
            assert_eq!(detaches, ambient, "{profile}");
            assert_eq!(stack.offline(), profile.offline(), "{profile}");
            for (folder, writable) in [(&ro, ambient), (&rw, !profile.confines_writes())] {
                assert!(admits(&stack, FsOp::Read, folder), "{profile}");
                let writes = admits(&stack, FsOp::Write, folder);
                assert_eq!(writes, writable, "{profile}: {}", folder.display());
            }
        }
    }

    #[test]
    fn a_worktree_opens_no_way_to_write_in_a_repository_shared_read_only() {
        use crate::app::{EXARCH, Scratch};
        use ral_core::authority::policy::FsOp;

        let scratch = Scratch::for_test(EXARCH, "worktree").unwrap();
        let [repo, tree] = ["repo", "tree"].map(|name| scratch.test_sibling(name).unwrap());
        let git = repo.path().join(".git/worktrees/tree");
        std::fs::create_dir_all(&git).unwrap();
        let dot_git = tree.path().join(".git");
        std::fs::write(&dot_git, format!("gitdir: {}\n", git.display())).unwrap();
        std::fs::write(git.join("gitdir"), format!("{}\n", dot_git.display())).unwrap();
        let runtime = ral_core::test_helper::core_runtime();
        let head = ral_core::test_helper::trace(git.join("HEAD"));

        for read_only in [true, false] {
            // The first writable folder is where the shell starts.
            let folders = [(tree.path().into(), false), (repo.path().into(), read_only)];
            let (stack, _) = for_workspace(Profile::Reasonable, &folders, &scratch).unwrap();
            assert!(stack.admits_fs(runtime.baseline(), FsOp::Read, &head));
            let writes = stack.admits_fs(runtime.baseline(), FsOp::Write, &head);
            assert_eq!(writes, !read_only);
        }
    }

    #[test]
    fn what_is_writable_inside_a_read_only_folder_stays_so() {
        use crate::app::{EXARCH, Scratch};
        use ral_core::authority::policy::FsOp;

        let scratch = Scratch::for_test(EXARCH, "nested-writable").unwrap();
        let [open, shut] = ["open", "shut"].map(|name| scratch.test_sibling(name).unwrap());
        let above = scratch.path().parent().unwrap().to_path_buf();
        let runtime = ral_core::test_helper::core_runtime();
        let writes = |stack: &GrantStack, dir: &Path| {
            let file = ral_core::test_helper::trace(dir.join("file"));
            stack.admits_fs(runtime.baseline(), FsOp::Write, &file)
        };

        let folders = [(above, true), (open.path().into(), false)];
        let (stack, _) = for_workspace(Profile::Reasonable, &folders, &scratch).unwrap();
        assert!(writes(&stack, scratch.path()));
        assert!(writes(&stack, open.path()));
        assert!(!writes(&stack, shut.path()));
    }

    /// The link lies where the profile alone writes, and that only until the strip.
    #[cfg(unix)]
    #[test]
    fn a_folder_reached_through_a_link_that_the_profile_could_move_is_refused() {
        use crate::app::{EXARCH, Scratch};

        let scratch = Scratch::for_test(EXARCH, "led-workspace").unwrap();
        let [repo, tree, out] =
            ["repo", "tree", "out"].map(|name| scratch.test_sibling(name).unwrap());
        let git = repo.path().join(".git/worktrees/tree");
        std::fs::create_dir_all(&git).unwrap();
        let dot_git = tree.path().join(".git");
        std::fs::write(&dot_git, format!("gitdir: {}\n", git.display())).unwrap();
        std::fs::write(git.join("gitdir"), format!("{}\n", dot_git.display())).unwrap();
        std::os::unix::fs::symlink(out.path(), git.join("led")).unwrap();

        let folders = [
            (tree.path().into(), false),
            (repo.path().into(), true),
            (git.join("led"), true),
        ];
        let refusal = for_workspace(Profile::Reasonable, &folders, &scratch).unwrap_err();
        assert!(refusal.plain().contains("led"), "{}", refusal.plain());
    }

    #[test]
    fn a_run_working_in_scratch_gets_no_repository_above_it() {
        use crate::app::{EXARCH, Scratch};
        use ral_core::authority::policy::FsOp;

        let scratch = Scratch::for_test(EXARCH, "above-scratch").unwrap();
        let [above, ro] = [".git", "ro"].map(|name| scratch.test_sibling(name).unwrap());
        let runtime = ral_core::test_helper::core_runtime();
        let config = ral_core::test_helper::trace(above.path().join("config"));

        let read_only = [(ro.path().to_path_buf(), true)];
        for folders in [&[][..], &read_only] {
            let (stack, cwd) = for_workspace(Profile::Reasonable, folders, &scratch).unwrap();
            assert_eq!(cwd.as_path(), scratch.path());
            for op in [FsOp::Read, FsOp::Write] {
                assert!(!stack.admits_fs(runtime.baseline(), op, &config), "{op:?}");
            }
        }
    }

    #[test]
    fn a_profile_that_confines_writes_runs_nothing_it_may_write() {
        use crate::app::{EXARCH, Scratch};
        use ral_core::authority::policy::FsOp;
        use strum::VariantArray as _;

        let scratch = Scratch::for_test(EXARCH, "confined-run").unwrap();
        let ro = scratch.test_sibling("ro").unwrap();
        let above = scratch.path().parent().unwrap().to_path_buf();
        let runtime = ral_core::test_helper::core_runtime();

        // No folder is also what withdrawing the last one leaves.
        let shared = [
            vec![],
            vec![(ro.path().to_path_buf(), true)],
            vec![(above, false)],
        ];
        let confining = Profile::VARIANTS.iter().filter(|p| p.confines_writes());
        for (&profile, folders) in confining.flat_map(|p| shared.iter().map(move |f| (p, f))) {
            let (stack, _) = for_workspace(profile, folders, &scratch).unwrap();
            for dir in [scratch.path().to_path_buf(), scratch.path().join("tmp")] {
                let prog = dir.join("prog");
                let trace = ral_core::test_helper::trace(&prog);
                assert!(stack.admits_fs(runtime.baseline(), FsOp::Write, &trace));
                assert!(
                    !ral_core::test_helper::admits_exec(&stack, runtime.baseline(), &prog),
                    "{profile} with {folders:?} runs {}",
                    prog.display()
                );
            }
        }
    }
}
