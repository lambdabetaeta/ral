//! Session boot: the shell every exarch engine starts from.
//! Nothing here runs per exchange — per-session disk state is
//! [`crate::bus::AgentLog`].

use crate::app::SCRATCH_VAR;
use crate::failure::{EngineFailure, ExarchFailure};
use crate::policy::{Ceiling, peers};
use crate::shell_eval;
use crate::shell_eval::builtins;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::environ::EnvVars;
use ral_core::error::Error;
use ral_core::fact::{InvalidFailure, Reason};
use ral_core::io::terminal::TerminalState;
use ral_core::process::Scope;
use ral_core::protocol::{EngineSpec, FreshSession};
use ral_core::shell::boot::boot_runtime;
use ral_core::{Runtime, Shell};
use std::convert::Infallible;
use std::io;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

/// The process-level signal ceremony, once at each entry point that hosts an
/// identity engine: exarch's cancel chain layers over ral's handlers.
///
/// # Errors
/// The reaper could not be started.
pub fn face_process_signals(terminal: &TerminalState) -> io::Result<()> {
    ral_core::process::clear();
    ral_core::process::install_handlers()?;
    crate::signals::install();
    terminal.seat();
    Ok(())
}

/// Say `word` on stderr, unless what this returns is dropped soon.
pub(crate) fn unless_soon(word: String) -> mpsc::Sender<Infallible> {
    let (waits, over) = mpsc::channel();
    std::thread::spawn(move || {
        if over.recv_timeout(Duration::from_secs(3)) == Err(RecvTimeoutError::Timeout) {
            ral_core::errln!("{word}");
        }
    });
    waits
}

/// What `work` comes to, unless `stop` is cancelled first: its thread, which may hang, is then left.
pub(crate) fn unless_stopped<T: Send + 'static>(
    stop: &Scope,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || drop(tell.send(work())));
    while !stop.is_cancelled() {
        match told.recv_timeout(Duration::from_millis(20)) {
            Err(RecvTimeoutError::Timeout) => {}
            done => return done.ok().filter(|_| !stop.is_cancelled()),
        }
    }
    None
}

/// Exarch's process half, under either carrier: [`place_runtime`], and `detach`
/// where the double fork exists.
///
/// # Errors
/// A host whose system reads cannot be resolved, which can run nothing.
pub fn engine_runtime(spec: &EngineSpec) -> Result<Runtime, Error> {
    #[cfg_attr(not(unix), allow(unused_mut, reason = "`detach` is Unix's"))]
    let mut runtime = place_runtime(spec)?;
    #[cfg(unix)]
    runtime.install_builtins(ral_core::shell::builtins::DETACH_BUILTIN);
    Ok(runtime)
}

/// The builtins and prelude, and the agent library's docs: all that an engine at a
/// place has, whose keeper lets no process outlive it.
///
/// # Errors
/// A host whose system reads cannot be resolved, which can run nothing.
pub(crate) fn place_runtime(spec: &EngineSpec) -> Result<Runtime, Error> {
    let mut runtime = boot_runtime(spec.terminal, &shell_eval::PRELUDE, &builtins::builtins())?;
    runtime.install_library_docs(crate::library::agent_library_docs());
    Ok(runtime)
}

/// Install the agent library, hints and session ledgers.
/// Resolve the host-authored ceiling against the receiving engine's paths.
/// Grant resolution uses the scratch path from the attach, even if a run overrides its environment.
///
/// # Errors
/// A session that names no scratch, or whose ceiling does not resolve.
///
/// # Panics
/// Panics if the embedded agent library fails to load.
pub fn boot_engine(
    session: &FreshSession,
    shell: &mut Shell,
) -> Result<Vec<ral_core::authority::policy::Layer>, Error> {
    let Some(scratch) = session.env.get(SCRATCH_VAR) else {
        return Err(Error::new(Reason::host(&ExarchFailure::Engine(
            EngineFailure::RootMissingScratch,
        )))
        .with_context("exarch engine"));
    };
    shell.set_scratch(scratch)?;
    shell.set_written_before()?;
    let ceiling = peers(&stated(session)?, &shell.grant_resolver())
        .map_err(|e| e.with_context("exarch engine"))?;
    crate::library::install_agent_library(&ral_core::shell::runtime::Mooring::adrift(), shell)
        .unwrap_or_else(|e| panic!("exarch: embedded agent library failed to load: {e:?}"));
    seed_no_color(shell);
    shell.set_exit_hints(ral_core::shell::runtime::ExitHints::bundled());
    shell_eval::arm_session_ledgers(shell);
    Ok(ceiling)
}

/// The ceiling that the host states for the session.
fn stated(session: &FreshSession) -> Result<Ceiling, Error> {
    if matches!(session.host_config, FOValue::Unit) {
        return Ok(Vec::new());
    }
    Ceiling::decode(&session.host_config).map_err(|why| {
        Error::new(InvalidFailure::decoding("the root's ceiling".into(), why))
            .with_context("exarch engine")
    })
}

/// [`boot_engine`] at a place: its ceiling leaves out this machine's own credentials and exarch,
/// as at home, and what it denies holds in the machine's own folders and in the scratch.
///
/// # Errors
/// As [`boot_engine`], or a credential file that cannot be excluded.
#[cfg(target_os = "linux")]
pub(crate) fn boot_at_place(
    session: &FreshSession,
    shell: &mut Shell,
) -> Result<Vec<ral_core::authority::policy::Layer>, Error> {
    let mut stack = ral_core::authority::policy::GrantStack::default();
    stack.push_peers(boot_engine(session, shell)?);
    let resolver = shell.grant_resolver().unscoped().under(&stack);
    let denials = crate::policy::denied(&stated(session)?, &resolver)
        .map_err(|e| e.with_context("exarch engine"))?;
    stack.push(denials);
    shell.push_session_stack(crate::policy::secure_host_stack(
        stack,
        &[],
        &shell.grant_resolver(),
    )?);
    Ok(Vec::new())
}

/// Suppress ANSI colour at the source.  A tool call's stdout is a pipe, never a
/// TTY, so these only have to beat config that *forces* colour;
/// [`crate::agent::digest`]'s strip covers the tools that honour neither.
pub(crate) fn seed_no_color(shell: &mut Shell) {
    let no_color = EnvVars::from_pairs([("NO_COLOR", "1"), ("CLICOLOR_FORCE", "0")])
        .expect("neither name is reserved");
    shell.overlay_env(&no_color);
}

#[cfg(test)]
pub(crate) use testkit::{test_session, test_shell, test_transport, test_transport_under};

/// The engines and shells a test boots: over the temp directory, naming it as
/// the scratch, so none holds a scratch directory of its own.
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod testkit {
    use super::{SCRATCH_VAR, boot_engine, builtins, engine_runtime};
    use ral_core::Shell;
    use ral_core::environ::EnvVars;
    use ral_core::protocol::{EngineSpec, FreshSession};

    /// The session a test attaches, naming the scratch.
    pub(crate) fn test_session() -> FreshSession {
        let temp = std::env::temp_dir();
        FreshSession {
            env: EnvVars::from_pairs([(
                SCRATCH_VAR.to_owned(),
                ral_core::path::utf8(&temp)
                    .expect("a temp dir is Unicode")
                    .to_owned(),
            )])
            .unwrap(),
            ..FreshSession::new(ral_core::path::EnginePath::Host(temp.clone()))
        }
    }

    /// A dressed shell for a test, over no scratch of its own.
    pub(crate) fn test_shell() -> Shell {
        let session = test_session();
        let mut shell = Shell::fresh(
            engine_runtime(&EngineSpec::new(builtins::ENGINE_TAG))
                .expect("a test host resolves its baseline")
                .into(),
            ral_core::test_helper::process_cwd(),
            true,
        );
        ral_core::shell::boot::seed_host_env(&mut shell);
        shell.overlay_env(&session.env);
        let mut ceiling = ral_core::authority::policy::GrantStack::default();
        ceiling
            .push_peers(boot_engine(&session, &mut shell).expect("test_session names the scratch"));
        shell.push_session_stack(ceiling);
        shell
    }

    /// An identity engine for a test, booted through the one session.
    pub(crate) fn test_transport() -> ral_core::carrier::IdentityTransport {
        test_transport_under(ral_core::authority::policy::GrantStack::default())
    }

    /// An identity engine holding the test's session grants.
    pub(crate) fn test_transport_under(
        grants: ral_core::authority::policy::GrantStack,
    ) -> ral_core::carrier::IdentityTransport {
        ral_core::carrier::IdentityTransport::boot(
            &crate::ENGINE_DEFINITIONS,
            ral_core::protocol::Attach::fresh(
                EngineSpec::new(builtins::ENGINE_TAG),
                FreshSession {
                    ceiling: grants,
                    ..test_session()
                },
            ),
        )
        .expect("the session boots a test engine")
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::{boot_engine, engine_runtime};
    use crate::app::SCRATCH_VAR;
    use ral_core::Shell;
    use ral_core::authority::grant::freeze::PathBase;
    use ral_core::authority::grant::value::{Grant, Side, Target, listed};
    use ral_core::authority::policy::FsOp;
    use ral_core::data::datum::Datum;
    use ral_core::environ::EnvVars;
    use ral_core::path::{EnginePath, XdgKind};
    use ral_core::protocol::{EngineSpec, FreshSession};
    #[cfg(target_os = "linux")]
    use ral_core::{
        isolated,
        test_access::check_file,
        test_helper::{Tree, trace},
    };
    use strum::VariantArray as _;

    /// The shell carries the scratch its root names, as a spelling, so a grant
    /// resolved in that session can anchor a `scratch` place to it: from the
    /// root's attach alone, so a `within [env: …]` cannot redirect it.
    #[test]
    fn a_shell_carries_the_scratch_its_root_names_whatever_the_overlay_says() {
        use ral_core::authority::grant::freeze::GrantResolver;
        let scratch = std::env::temp_dir().join("a-session-scratch");
        let named = ral_core::path::utf8(&scratch).expect("a test path is Unicode");
        let spec = EngineSpec::new(crate::shell_eval::builtins::ENGINE_TAG);
        let mut shell = Shell::fresh(
            engine_runtime(&spec)
                .expect("a test host resolves its baseline")
                .into(),
            ral_core::test_helper::process_cwd(),
            true,
        );
        let session = FreshSession {
            env: EnvVars::from_pairs([(SCRATCH_VAR, named)]).unwrap(),
            ..FreshSession::new(EnginePath::Host(scratch.clone()))
        };
        boot_engine(&session, &mut shell).expect("the session names a scratch");
        assert_eq!(shell.scratch(), Some(named));

        shell.set_env_var(SCRATCH_VAR, "/elsewhere").unwrap();
        let resolved = GrantResolver::at(
            shell.env_overrides().clone(),
            ral_core::path::CwdPath::new(shell.cwd().to_path_buf())
                .expect("the shell's cwd is absolute"),
        )
        .with_scratch(shell.scratch())
        .resolve_path(&PathBase::Scratch.path("cache"))
        .expect("the place resolves")
        .expect("the place is live");
        assert!(
            resolved.as_str().contains("a-session-scratch"),
            "{resolved:?}"
        );
        assert!(!resolved.as_str().contains("elsewhere"), "{resolved:?}");
    }

    fn sole(grant: Grant) -> crate::policy::Ceiling {
        vec![(("the test's ceiling".into(), grant), vec![])]
    }

    /// A shell at `cwd`, as an engine roots one, and a session there naming the
    /// scratch and carrying `ceiling`. `cwd` is the home of both, since other tests
    /// change the real one meanwhile.
    fn rooted(cwd: &std::path::Path, ceiling: Grant) -> (Shell, FreshSession) {
        let at = EnginePath::Host(cwd.to_path_buf());
        let spec = EngineSpec::new(crate::shell_eval::builtins::ENGINE_TAG);
        let mut shell = Shell::fresh(
            engine_runtime(&spec)
                .expect("a test host resolves its baseline")
                .into(),
            ral_core::path::CwdPath::new(cwd.to_path_buf()).expect("an absolute cwd"),
            true,
        );
        let cwd = ral_core::path::utf8(cwd).expect("a test path is Unicode");
        // An empty one names no folder, so it is the default beneath the home.
        let xdg = XdgKind::VARIANTS.iter().map(|kind| (kind.env_var(), ""));
        let env = xdg.chain([(SCRATCH_VAR, cwd), ("HOME", cwd)]);
        let env = EnvVars::from_pairs(env).unwrap();
        shell.overlay_env(&env);
        let session = FreshSession {
            env,
            host_config: sole(ceiling).encode(),
            ..FreshSession::new(at)
        };
        (shell, session)
    }

    /// The root's ceiling is a grant value, resolved by the one front-end
    /// against the engine's own anchor: a `cwd` place names the root's cwd.
    #[test]
    fn a_ceiling_resolves_in_the_receiving_engines_working_directory() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let tmp = ral_core::test_helper::real(dir.path())
            .as_path()
            .to_path_buf();
        let cwd = tmp.join("work");
        std::fs::create_dir(&cwd).expect("the root's cwd");
        let here = Grant {
            allow: Side {
                read: listed([PathBase::Cwd.path(".")]),
                ..Side::default()
            },
            ..Grant::default()
        };
        let (mut shell, session) = rooted(&cwd, here);
        for layer in boot_engine(&session, &mut shell).expect("the ceiling resolves") {
            shell.push_session_capabilities(layer);
        }
        let reads = |path: &std::path::Path| {
            shell.admits_fs(FsOp::Read, &ral_core::test_helper::trace(path))
        };
        assert!(reads(&cwd.join("notes")), "the root's cwd is read");
        assert!(!reads(&tmp.join("elsewhere")), "nothing else is");
    }

    /// An earlier run may have made the link, so neither a grant nor a helper's profile follows it,
    /// though nothing in force lets the folder be written.
    #[cfg(unix)]
    #[test]
    fn a_link_in_the_working_folder_is_not_trusted_by_a_session() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let cwd = ral_core::test_helper::real(dir.path());
        std::os::unix::fs::symlink("/", cwd.as_path().join("notes")).unwrap();
        let (mut shell, session) = rooted(cwd.as_path(), Grant::default());
        let _ = boot_engine(&session, &mut shell).expect("the ceiling resolves");
        let notes = Grant {
            allow: Side {
                read: listed([PathBase::Cwd.path("notes")]),
                ..Side::default()
            },
            ..Grant::default()
        };
        let resolver = shell.grant_resolver();
        for resolver in [resolver.unscoped(), resolver] {
            let refusal = notes.resolve("test", &resolver).unwrap_err().plain();
            assert!(
                refusal.contains("a confined program could change"),
                "{refusal}"
            );
        }
        // A name is looked for as ever where the shell only went.
        shell.seed_cwd(ral_core::path::CwdPath::new("/".into()).unwrap());
        let sh = Target::Name("sh".into());
        let named = Grant {
            allow: Side {
                run: listed([sh]),
                ..Side::default()
            },
            ..Grant::default()
        };
        let layer = named.resolve("test", &shell.grant_resolver()).unwrap();
        assert!(layer.written().allow.run.is_some_and(|run| !run.is_empty()));
    }

    /// A full attach resolves home and command names in the session's own
    /// environment. The program fixture is resolved but never executed.
    #[cfg(unix)]
    #[test]
    fn a_fresh_session_resolves_its_ceiling_in_the_effective_environment() {
        use ral_core::carrier::{IdentityTransport, Transport as _};
        use ral_core::engine::EngineDefinition;
        use ral_core::error::Error;
        use ral_core::protocol::Attach;
        use ral_core::test_helper::Tree;
        use std::os::unix::fs::PermissionsExt;

        fn boot_checked(
            session: &FreshSession,
            shell: &mut Shell,
        ) -> Result<Vec<ral_core::authority::policy::Layer>, Error> {
            let ral_core::path::EnginePath::Host(cwd) = &session.cwd else {
                panic!("the fixture attaches on the host");
            };
            let ceiling = boot_engine(session, shell)?;
            // Running reads its program. These files are outside both the
            // home read prefix and the scratch write prefix, so this observes
            // the resolved exec allowance without launching a command. The
            // outward grant value deliberately preserves a `name` spelling.
            let layer = ceiling
                .first()
                .expect("the fixture carries a ceiling")
                .clone();
            shell.with_layer(layer, |shell| {
                let program = cwd.join("../root-bin/root-ceiling-tool");
                assert!(
                    shell.admits_fs(FsOp::Read, &ral_core::test_helper::trace(program)),
                    "the root PATH's program is granted"
                );
            });
            Ok(ceiling)
        }
        static ENGINE_DEFINITIONS: [EngineDefinition; 1] = [EngineDefinition {
            tag: crate::shell_eval::builtins::ENGINE_TAG,
            runtime: engine_runtime,
            boot: boot_checked,
            resolve_profile: crate::policy::resolve_profile,
        }];

        let tmp = tempfile::tempdir().expect("a temp dir");
        let tree = Tree::lay(
            tmp.path(),
            [
                "/work/",
                "/root-home/",
                "/root-bin/root-ceiling-tool",
                "/scratch/",
            ],
        );
        std::fs::set_permissions(
            tree.path("/root-bin/root-ceiling-tool"),
            std::fs::Permissions::from_mode(0o755),
        )
        .expect("an executable fixture");
        let ceiling: Grant = Grant {
            allow: Side {
                read: listed([PathBase::Home.path(".")]),
                write: listed([PathBase::Scratch.path(".")]),
                run: listed([Target::Name("root-ceiling-tool".into())]),
                ..Side::default()
            },
            ..Grant::default()
        };
        let at = EnginePath::Host(tree.path("/work"));
        let session = FreshSession {
            env: EnvVars::from_pairs([
                (SCRATCH_VAR, tree.at("/scratch")),
                ("HOME", tree.at("/root-home")),
                ("PATH", tree.at("/root-bin")),
            ])
            .unwrap(),
            host_config: sole(ceiling).encode(),
            ..FreshSession::new(at)
        };
        let transport = IdentityTransport::boot(
            &ENGINE_DEFINITIONS,
            Attach::fresh(
                EngineSpec::new(crate::shell_eval::builtins::ENGINE_TAG),
                session,
            ),
        )
        .expect("the full root attach resolves its ceiling");

        assert_eq!(transport.env_var("HOME"), Ok(Some(tree.at("/root-home"))));
        assert_eq!(transport.env_var("PATH"), Ok(Some(tree.at("/root-bin"))));
        let expected = Grant {
            allow: Side {
                read: listed([PathBase::Absolute.path(tree.at("/root-home"))]),
                write: listed([PathBase::Absolute.path(tree.at("/scratch"))]),
                run: listed([Target::Name("root-ceiling-tool".into())]),
                ..Side::default()
            },
            ..Grant::default()
        };
        assert_eq!(
            transport
                .grants()
                .expect("the ceiling probe answers")
                .layers,
            [expected],
            "the home is the session's, not the process's"
        );
    }

    /// A ceiling the front-end refuses refuses the attach, in the decoder's
    /// words and with its hint: a file key naming a directory.
    #[test]
    fn a_ceiling_naming_a_directory_as_a_program_is_refused() {
        let tmp = tempfile::tempdir().expect("a temp dir");
        let dir = ral_core::path::utf8(tmp.path()).expect("a test path is Unicode");
        let program = Grant {
            allow: Side {
                run: listed([Target::File(PathBase::Absolute.path(dir))]),
                ..Side::default()
            },
            ..Grant::default()
        };
        let (mut shell, session) = rooted(tmp.path(), program);
        let Err(why) = boot_engine(&session, &mut shell) else {
            panic!("a directory is no program");
        };
        assert!(why.describe().contains("is a directory"), "{why}");
        assert!(
            why.reason.advice().iter().any(|h| h.contains("`dir")),
            "{why:?}"
        );
        assert_eq!(why.hints(), []);
    }

    #[test]
    fn a_ceiling_crossed_to_an_engine_resolves_to_the_same_peers() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let ceiling = crate::policy::ceiling(crate::policy::Profile::ReadOnly, &[], None)
            .expect("the profiles load");
        let (mut shell, session) = rooted(dir.path(), Grant::default());
        let session = FreshSession {
            host_config: ceiling.clone().encode(),
            ..session
        };
        let crossed = boot_engine(&session, &mut shell).expect("the ceiling resolves");
        let resolver = shell.grant_resolver().with_cwd_rewritable().unwrap();
        assert_eq!(crossed, crate::policy::peers(&ceiling, &resolver).unwrap());
        assert_eq!(crossed.len(), 2);
    }

    #[test]
    fn an_attach_naming_no_scratch_is_refused() {
        let temp = std::env::temp_dir();
        let spec = EngineSpec::new(crate::shell_eval::builtins::ENGINE_TAG);
        let mut shell = Shell::fresh(
            engine_runtime(&spec)
                .expect("a test host resolves its baseline")
                .into(),
            ral_core::test_helper::process_cwd(),
            true,
        );
        let Err(why) = boot_engine(&FreshSession::new(EnginePath::Host(temp)), &mut shell) else {
            panic!("an unnamed scratch must refuse the attach");
        };
        assert_eq!(
            why.reason,
            super::Reason::host(&super::ExarchFailure::Engine(
                super::EngineFailure::RootMissingScratch,
            ))
        );
        assert!(why.describe().contains(SCRATCH_VAR), "{why}");
        assert!(!why.describe().contains("helper engine"), "{why}");
    }

    /// A shell booted at a place, its session's cache and cargo moved into the scratch. `home` is
    /// the machine's, so this process's too. The scratch lies in it, as an XDG folder must.
    #[cfg(target_os = "linux")]
    fn at_place(dir: &std::path::Path, ceiling: crate::policy::Ceiling) -> (Tree, Shell) {
        let homes = ["/home/.cache/secret", "/home/.cargo/bin/tool"];
        let scratch = "/home/.cache/run";
        let moved = ["cache/secret", "cargo/bin/tool"].map(|file| format!("{scratch}/{file}"));
        let homes = homes.map(String::from);
        let tree = Tree::lay(dir, homes.into_iter().chain(moved));
        let kinds = XdgKind::VARIANTS.iter().map(|kind| kind.env_var());
        // SAFETY: the only test of its process, before any engine starts.
        kinds
            .chain(["CARGO_HOME"])
            .for_each(|name| unsafe { std::env::remove_var(name) });
        // SAFETY: as above.
        unsafe { std::env::set_var("HOME", tree.at("/home")) };
        let (mut shell, session) = rooted(&tree.path(scratch), Grant::default());
        let env = [
            ("HOME", tree.at("/home")),
            ("XDG_CACHE_HOME", tree.at(&format!("{scratch}/cache"))),
            ("CARGO_HOME", tree.at(&format!("{scratch}/cargo"))),
        ];
        shell.overlay_env(&EnvVars::from_pairs(env).unwrap());
        let host_config = ceiling.encode();
        let session = FreshSession {
            host_config,
            ..session
        };
        super::boot_at_place(&session, &mut shell).expect("a place boots");
        (tree, shell)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_denial_at_a_place_holds_in_the_machines_folder_and_in_the_scratch() {
        isolated!(
            a_denial_at_a_place_holds_in_the_machines_folder_and_in_the_scratch,
            || {
                let deny = Side {
                    read: listed([PathBase::Xdg(XdgKind::Cache).path("secret")]),
                    run: listed([Target::Select("cargo".parse().unwrap())]),
                    ..Side::default()
                };
                let dir = tempfile::tempdir().unwrap();
                let (tree, mut shell) = at_place(
                    dir.path(),
                    sole(Grant {
                        deny,
                        ..Grant::default()
                    }),
                );
                for folder in ["/home/.cache", "/home/.cache/run/cache"] {
                    let file = trace(tree.at(&format!("{folder}/secret")));
                    assert!(!shell.admits_fs(FsOp::Read, &file), "{file:?}");
                }
                for folder in ["/home/.cargo", "/home/.cache/run/cargo"] {
                    check_file(&mut shell, &tree.at(&format!("{folder}/bin/tool"))).unwrap_err();
                }
            }
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_place_opens_no_folder_of_the_machine_for_one_of_the_scratch() {
        isolated!(
            a_place_opens_no_folder_of_the_machine_for_one_of_the_scratch,
            || {
                let ceiling = crate::policy::ceiling(crate::policy::Profile::Reasonable, &[], None);
                let dir = tempfile::tempdir().unwrap();
                let (tree, mut shell) = at_place(dir.path(), ceiling.expect("the profiles load"));
                assert!(!shell.admits_fs(FsOp::Read, &trace(tree.at("/home/.cache/secret"))));
                check_file(&mut shell, &tree.at("/home/.cargo/bin/tool")).unwrap_err();
            }
        );
    }

    #[test]
    fn what_ends_as_it_is_stopped_was_stopped() {
        use ral_core::process::{RootCause, SessionScope};
        let stop = SessionScope::default();
        let heard = stop.clone();
        let work = move || {
            heard.cancel(RootCause::Cancelled);
            1
        };
        assert_eq!(super::unless_stopped(&stop, work), None);
        assert_eq!(
            super::unless_stopped(&SessionScope::default(), || 1),
            Some(1)
        );
    }
}
