//! Tests for command lookup, preparation, launch and settlement.

mod lookup {
    use super::super::*;
    use crate::authority::grant::value::{Grant, Side, Target, listed};
    use crate::authority::policy::{Admitted, Baseline, GrantStack};
    use crate::fact::{Check, FailureCode as _, Observed, Resource};
    use crate::path::LexicalPath;
    use crate::shell::runtime::CapturePolicy;
    use crate::test_helper::{absolute, core_shell, layer, real};
    use std::path::Path;

    #[cfg(unix)]
    impl policy::Program {
        /// The present file `path` names, walked but unjudged.
        pub(crate) fn file(path: impl AsRef<Path>) -> Option<Self> {
            let Candidate { spelled, walked } = Candidate::walk(path.as_ref())?;
            let located = walked.ok()?;
            located.trace().kind()?;
            Some(Self::File {
                arg0: spelled.as_path().to_path_buf(),
                located: Box::new(located),
            })
        }
    }

    /// An executable a *bare-name* walk finds in `dir`: off Unix a bare name
    /// only resolves through `%PATHEXT%`, so the file needs a suffix from it.
    fn plant(dir: &Path, stem: &str) -> String {
        let name = if cfg!(windows) {
            format!("{stem}.bat")
        } else {
            stem.to_owned()
        };
        let path = dir.join(&name);
        std::fs::write(&path, b"#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        set_mode(&path, 0o755);
        name
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// The subdirectories `names` of a new directory.
    fn dirs<const N: usize>(names: [&str; N]) -> (tempfile::TempDir, [PathBuf; N]) {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = names.map(|name| tmp.path().join(name));
        for dir in &dirs {
            std::fs::create_dir(dir).unwrap();
        }
        (tmp, dirs)
    }

    fn shell_in(dir: &Path) -> Shell {
        let mut shell = core_shell();
        shell.seed_cwd(CwdPath::new(dir.to_path_buf()).unwrap());
        shell
    }

    fn set_path<P: AsRef<Path>>(dynamic_env: &mut DynamicEnv, dirs: &[P]) -> String {
        let path = std::env::join_paths(dirs.iter().map(AsRef::as_ref)).unwrap();
        let path = path.into_string().unwrap();
        dynamic_env.set_env_var("PATH", path.clone()).unwrap();
        path
    }

    fn bare(name: &str) -> CommandName {
        CommandName::Bare(name.into())
    }

    fn path_name(file: &Path) -> CommandName {
        CommandName::Path(file.to_string_lossy().into_owned())
    }

    fn dir_key(dir: &Path) -> Target {
        Target::Dir(absolute(dir))
    }

    fn exec(allow: Vec<Target>, deny: Vec<Target>) -> Grant {
        Grant {
            allow: Side {
                run: listed(allow),
                ..Side::default()
            },
            deny: Side {
                run: listed(deny),
                ..Side::default()
            },
        }
    }

    fn under(grant: Grant) -> DynamicEnv {
        DynamicEnv::under_grants(crate::test_helper::stack([layer(grant)]))
    }

    fn look_up(name: &CommandName, dynamic_env: &DynamicEnv) -> Lookup {
        Command::from_name(name, dynamic_env)
            .lookup(&dynamic_env.grants, &Baseline::default())
            .state
    }

    fn denied(name: &CommandName, dynamic_env: &DynamicEnv) -> Denial {
        match look_up(name, dynamic_env) {
            Err(LookupFailure::Refused { denial, .. }) => *denial,
            _ => panic!("{name:?} must be refused"),
        }
    }

    /// The spelling handed to the launcher, and the file it was judged by.
    fn file_of(lookup: &Lookup) -> (&Path, &crate::path::RealPath) {
        match lookup.as_ref().map(Admitted::program) {
            Ok(policy::Program::File { arg0, located }) => (arg0, located.real()),
            _ => panic!("expected a host file"),
        }
    }

    /// The error the run would raise for `command`, before its bad argument.
    fn refused(command: Command<Request>, shell: &mut Shell) -> Error {
        let command = command
            .lookup(&shell.dynamic_env.grants, shell.baseline())
            .admit(&Mooring::adrift(), shell);
        match command.and_then(|command| {
            command
                .called_with(&[Value::UNIT])?
                .prepare(Ownership::Kept, shell)
        }) {
            Err(Break::Error(error)) => error,
            Err(other) => panic!("expected a refusal, got {other:?}"),
            Ok(_) => panic!("expected a refusal, got a plan"),
        }
    }

    #[test]
    fn a_tilde_path_is_shown_expanded_against_env_home() {
        let mut shell = core_shell();
        shell.dynamic_env.set_env_var("HOME", "/tmp/home").unwrap();
        let tilde = CommandName::Abbrev(crate::path::Abbrev {
            base: crate::path::Base::Home,
            suffix: Some("/.local/bin/claude".into()),
        });
        let command = Command::from_name(&tilde, &shell.dynamic_env);
        assert_eq!(command.shown, "/tmp/home/.local/bin/claude");
    }

    /// A bundled name is its tool whatever `PATH` holds: no walk is taken.
    #[cfg(feature = "coreutils")]
    #[test]
    fn a_bundled_name_is_its_tool() {
        let (_tmp, [empty]) = dirs(["empty"]);
        let mut shell = core_shell();
        set_path(&mut shell.dynamic_env, &[&empty]);
        let command = Command::from_name(&bare("ls"), &shell.dynamic_env);
        assert!(matches!(command.state, Request::Tool("ls")));
    }

    /// The launcher is handed the spelling unfolded and the guard judges what
    /// it reaches: the kernel walks a `..` after the link before it.
    #[test]
    fn a_relative_path_is_judged_where_the_kernel_lands_from_the_cwd() {
        let (tmp, [target]) = dirs(["real"]);
        let here = plant(tmp.path(), "configure");
        plant(&target, "tool");
        std::fs::create_dir(target.join("sub")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(target.join("sub"), tmp.path().join("link")).unwrap();
        let shell = shell_in(tmp.path());
        let cases = [
            (format!("./{here}"), tmp.path().join(&here)),
            #[cfg(unix)]
            ("link/../tool".into(), target.join("tool")),
        ];
        for (spelled, file) in cases {
            let found = look_up(&CommandName::Path(spelled.clone()), &shell.dynamic_env);
            let (arg0, judged) = file_of(&found);
            assert_eq!(judged, &real(&file), "{spelled}");
            assert_eq!(arg0, tmp.path().join(&spelled), "{spelled}");
        }
    }

    /// The kernel refuses `tool/` with ENOTDIR, so it is absent, not `tool`.
    #[cfg(unix)]
    #[test]
    fn a_path_that_cannot_run_is_reported_as_typed_before_its_arguments() {
        let (tmp, []) = dirs([]);
        plant(tmp.path(), "tool");
        std::fs::write(tmp.path().join("plain"), "").unwrap();
        set_mode(&tmp.path().join("plain"), 0o644);
        std::os::unix::fs::symlink("loop", tmp.path().join("loop")).unwrap();
        let mut shell = shell_in(tmp.path());
        let looping = real(tmp.path()).as_path().join("loop");
        let looping = crate::text::quote_native(looping.as_os_str());
        let cycle = crate::fact::IoLeaf::Path(crate::fact::PathIoLeaf::Loop(Some(looping)));
        let cycle = Unrunnable::Io(Box::new(crate::fact::IoCause::new(cycle)));
        for (shown, why, code) in [
            ("./plain", Some(Unrunnable::NotExecutable), 126),
            ("./", Some(Unrunnable::Directory), 126),
            ("./loop", Some(cycle), 126),
            ("./missing", None, 127),
            ("./absent/tool", None, 127),
            ("./tool/", None, 127),
        ] {
            let command = Command::from_name(&CommandName::Path(shown.into()), &shell.dynamic_env);
            let error = refused(command, &mut shell);
            let failure = why.map_or(Failure::NotFound, |why| Failure::not_runnable(shown, why));
            assert_eq!(error.reason, Reason::process(shown, failure));
            assert_eq!(error.failure_code().get(), code, "{shown}");
        }
    }

    // ── The search along `PATH` ──────────────────────────────────────

    /// One walk answers both what a bare name is and whether it can run, so
    /// they agree where "here" is; and a file of the cwd is on no `PATH`.
    #[test]
    fn a_bare_name_is_what_the_walk_from_the_cwd_finds() {
        let (tmp, [bin]) = dirs(["bin"]);
        let name = plant(&bin, "zzwalk");
        let mut shell = shell_in(tmp.path());
        shell.dynamic_env.set_env_var("PATH", "./bin").unwrap();
        let found = look_up(&bare(&name), &shell.dynamic_env);
        assert_eq!(file_of(&found).0, bin.join(&name));

        shell.seed_cwd(CwdPath::new(bin).unwrap());
        let Err(Break::Error(error)) = would_run(&name, &Mooring::adrift(), &mut shell) else {
            panic!("`./bin` is absent from `bin`")
        };
        assert_eq!(error.reason, Reason::process(&name, Failure::NotFound));
        assert_eq!(error.failure_code().get(), 127);
    }

    /// Each `PATH` directory is walked once, one that the grant refuses too, and
    /// each candidate is one step more. On Windows a directory has one for the
    /// name as written and one per suffix. A directory that is not there takes a
    /// second walk, for the grants to judge, whatever the spellings.
    #[test]
    fn a_search_passes_refused_candidates_walking_each_directory_once() {
        let suffixes = ".COM;.EXE;.BAT;.CMD";
        let spellings = if cfg!(windows) { 5 } else { 1 };
        crate::host::test_support::with_var("PATHEXT", Some(suffixes), || {
            let (tmp, [empty, refused, admitted]) = dirs(["empty", "refused", "admitted"]);
            let name = plant(&refused, "zzonce");
            plant(&admitted, "zzonce");
            let absent = tmp.path().join("absent");
            let mut dynamic_env = under(exec(vec![dir_key(&admitted)], vec![]));
            set_path(&mut dynamic_env, &[&absent, &empty, &refused, &admitted]);
            let steps = crate::test_access::walk_steps;
            let before = steps();
            drop(path::walk_dir(&LexicalPath::absolute(&admitted).unwrap()));
            let dir = steps() - before;
            let before = steps();
            let found = look_up(&bare(&name), &dynamic_env);
            assert_eq!(steps() - before, 5 * dir + 2 * spellings + 1);
            assert_eq!(file_of(&found).0, admitted.join(&name));
        });
    }

    #[cfg(unix)]
    #[test]
    fn path_order_decides_between_refusal_and_non_executability() {
        let (_tmp, [admitted, refused]) = dirs(["admitted", "refused"]);
        let plain = admitted.join("zzplain");
        std::fs::write(&plain, "").unwrap();
        set_mode(&plain, 0o644);
        let absent = admitted.join("absent");
        let mut dynamic_env = under(exec(vec![dir_key(&admitted)], vec![]));
        set_path(&mut dynamic_env, &[&absent, &refused, &admitted]);
        assert!(matches!(
            look_up(&bare("zzplain"), &dynamic_env),
            Err(LookupFailure::Refused { at, no_allowed_directory: false, .. })
                if at == path::shown(refused.join("zzplain"))
        ));
        set_path(&mut dynamic_env, &[&absent, &admitted, &refused]);
        assert!(matches!(
            look_up(&bare("zzplain"), &dynamic_env),
            Err(LookupFailure::Missing(Missing::NotRunnable(NotRunnable {
                found,
                why: Unrunnable::NotExecutable,
            }))) if found == path::shown(&plain)
        ));
    }

    /// A `PATH` entry the OS refuses to search is reported as that refusal:
    /// absence is only what remains when nothing else failed.
    #[cfg(unix)]
    #[test]
    fn a_refused_path_entry_is_permission_denied_not_absent() {
        if rustix::process::geteuid().is_root() {
            return;
        }
        let (_tmp, [empty, locked]) = dirs(["empty", "locked"]);
        let name = plant(&locked, "zzlocked");
        set_mode(&locked, 0o000);
        let mut shell = core_shell();
        set_path(&mut shell.dynamic_env, &[&empty, &locked]);
        let command = Command::from_name(&bare(&name), &shell.dynamic_env);
        let error = refused(command, &mut shell);
        set_mode(&locked, 0o755);
        let found = crate::path::shown(locked.join(&name));
        let failure = Failure::not_runnable(&*found, Unrunnable::PermissionDenied);
        assert_eq!(error.reason, Reason::process(&*name, failure));
        assert_eq!(
            error.describe(),
            format!("{name}: {found}: permission denied")
        );
    }

    // ── What the grants refuse ───────────────────────────────────────

    /// The file that runs is what a key names, whatever the command's
    /// spelling: a link meets its target's veto and its target's allowance,
    /// and a copy is another file.
    #[test]
    fn a_program_is_judged_by_the_file_it_is() {
        let (_tmp, [bin, planted]) = dirs(["bin", "planted"]);
        let bash = bin.join(plant(&bin, "bash"));
        let rg = planted.join(plant(&planted, "rg"));
        let copy = planted.join("copy");
        std::fs::copy(&bash, &copy).unwrap();
        #[cfg(unix)]
        let link = {
            let link = planted.join("b");
            std::os::unix::fs::symlink(&bash, &link).unwrap();
            link
        };
        let named = |name: &str| Target::Name(name.into());
        for (program, allow, deny, admitted) in [
            (&bash, dir_key(&bin), Some(named("bash")), false),
            (&rg, named("rg"), None, false),
            (&copy, dir_key(&planted), Some(named("bash")), true),
            #[cfg(unix)]
            (&link, dir_key(&planted), Some(named("bash")), false),
            #[cfg(unix)]
            (&link, dir_key(&planted), Some(dir_key(&bin)), false),
            #[cfg(unix)]
            (&link, Target::File(absolute(&bash)), None, true),
        ] {
            let rule = format!("{} under {allow:?} but {deny:?}", program.display());
            let dynamic_env = under(exec(vec![allow], deny.into_iter().collect()));
            let found = look_up(&path_name(program), &dynamic_env);
            assert_eq!(found.is_ok(), admitted, "{rule}");
        }
    }

    /// A bare key is the file the host `PATH` finds, so a scoped `PATH` that
    /// plants another `git` does not inherit `git: allow`.
    #[test]
    fn a_scoped_path_cannot_redirect_a_bare_key() {
        let (_tmp, [planted]) = dirs(["planted"]);
        let git = planted.join(plant(&planted, "git"));
        let mut dynamic_env = under(exec(vec![Target::Name("git".into())], vec![]));
        set_path(&mut dynamic_env, &[&planted]);
        assert!(denied(&bare("git"), &dynamic_env).missing_allowance());
        dynamic_env.grants = GrantStack::root();
        let found = look_up(&bare("git"), &dynamic_env);
        assert_eq!(file_of(&found).1, &real(git));
    }

    /// A refusal must not tell what a denied path is, or whether it is there.
    #[test]
    fn a_refused_path_is_refused_alike_absent_looping_and_present() {
        let withheld = Grant {
            allow: Side {
                read: listed([]),
                ..Side::default()
            },
            ..Grant::default()
        };
        for (grant, words) in [
            (withheld, "not readable"),
            (exec(vec![], vec![]), "`allow: [run: …]`"),
        ] {
            let (tmp, []) = dirs([]);
            let source = tmp.path().join(plant(tmp.path(), "zzhidden"));
            #[cfg(unix)]
            std::os::unix::fs::symlink("loop.bat", tmp.path().join("loop.bat")).unwrap();
            let dynamic_env = under(grant);
            for name in [
                "missing.bat",
                "absent/tool.bat",
                #[cfg(unix)]
                "loop.bat",
            ] {
                let file = tmp.path().join(name);
                let refusal = || {
                    let denial = denied(&path_name(&file), &dynamic_env);
                    (denial.to_string(), denial.advice(), denial.audit_check())
                };
                let before = refusal();
                assert!(before.0.contains(words), "{}", before.0);
                let _ = std::fs::rename(&file, tmp.path().join("aside"));
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::copy(&source, &file).unwrap();
                assert_eq!(before, refusal(), "{name}");
            }
        }
    }

    /// A program is judged before it is looked at, so the refusal does not
    /// tell that a denied file could not have run.
    #[cfg(unix)]
    #[test]
    fn a_denied_non_executable_is_refused_as_denied_not_as_non_executable() {
        let (tmp, []) = dirs([]);
        let file = tmp.path().join("plain");
        std::fs::write(&file, "").unwrap();
        set_mode(&file, 0o644);
        let mut shell = core_shell();
        let command = Command::from_name(&path_name(&file), &shell.dynamic_env);
        let error = shell.with_layer(layer(exec(vec![], vec![])), |shell| refused(command, shell));
        assert!(matches!(error.reason, Reason::Denied(_)), "{error:?}");
    }

    fn run_from(dir: &Path, excluded: Vec<Target>) -> crate::authority::policy::Layer {
        let mut grant = exec(vec![dir_key(dir)], excluded);
        grant.allow.read = listed([]);
        layer(grant)
    }

    /// A name in no directory the grant runs from, whether absent or found
    /// outside them, is refused by the first candidate outside, and said to
    /// be no program there.
    #[test]
    fn a_name_unfound_where_the_grant_runs_records_the_first_refusal_with_a_bare_hint() {
        let (tmp, dirs) = dirs(["admitted", "first-denied", "later-denied"]);
        let name = plant(tmp.path(), "zzdeniedbare");
        let mut shell = core_shell();
        set_path(&mut shell.dynamic_env, &dirs);
        for present in [false, true] {
            if present {
                for dir in &dirs[1..] {
                    std::fs::copy(tmp.path().join(&name), dir.join(&name)).unwrap();
                }
            }
            let (error, trail) = shell.with_layer(run_from(&dirs[0], vec![]), |shell| {
                let scope = shell.local.audit.open(CapturePolicy::Off);
                let command = Command::from_name(&bare(&name), &shell.dynamic_env);
                let error = refused(command, shell);
                (error, shell.local.audit.close(scope))
            });
            assert!(matches!(error.reason, Reason::Denied(_)), "{error:?}");
            let unfound = format!(
                "'{name}' is not in any PATH directory the grant allows; a link there is judged by \
                 where it leads, so a grant names that file: `` `absolute '/path/to/it' ``"
            );
            assert_eq!(error.hints(), [unfound.as_str().into()]);
            let [remedy] = &error.reason.advice()[..] else {
                panic!("the denial supplies its remedy");
            };
            let rendered = error.render(shell.sources(), None, shell.exit_hints());
            assert!(
                rendered.find(remedy.as_str()).unwrap() < rendered.find(&unfound).unwrap(),
                "{rendered}"
            );
            let [observation] = trail.as_slice() else {
                panic!("only the first refusal is recorded: {trail:?}");
            };
            assert_eq!(
                observation.what,
                Observed::Check(Check::new(
                    Resource::Exec,
                    [("name".into(), name.clone())].into(),
                ))
            );
        }
    }

    /// An excluded program was found, so its refusal carries the exclusion's
    /// hint alone, even when a candidate outside the grant refused first.
    #[test]
    fn an_excluded_program_on_path_is_not_said_to_be_absent() {
        let (_tmp, [outside, admitted]) = dirs(["outside", "admitted"]);
        let name = plant(&admitted, "zzexcluded");
        let excluded = Target::File(absolute(admitted.join(&name)));
        let mut shell = core_shell();
        for (dirs, by_exclusion) in [(vec![&admitted], true), (vec![&outside, &admitted], false)] {
            set_path(&mut shell.dynamic_env, &dirs);
            let command = Command::from_name(&bare(&name), &shell.dynamic_env);
            let grant = run_from(&admitted, vec![excluded.clone()]);
            let error = shell.with_layer(grant, |shell| refused(command, shell));
            assert!(matches!(error.reason, Reason::Denied(_)), "{error:?}");
            assert_eq!(error.hints(), []);
            let removal = [crate::authority::remedy::remove_the_exclusion().to_owned()];
            assert_eq!(error.reason.advice() == removal, by_exclusion, "{error:?}");
        }
    }

    /// The headline regression: a file sitting in the directory the user just
    /// `cd`'d into is not on `PATH`, and a `PATH` ending in `;` does not put it
    /// there.  Naming it bare is 127 ("no such command"), never 126.
    #[cfg(windows)]
    #[test]
    fn bare_name_of_a_cwd_file_is_127_not_126() {
        let here = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let name = plant(here.path(), "zzcwdonly");

        let mut shell = crate::test_helper::core_shell();
        shell.seed_cwd(
            crate::path::CwdPath::new(here.path().to_path_buf())
                .expect("a tempdir is a working directory"),
        );
        shell
            .dynamic_env
            .set_env_var("PATH", format!("{};", elsewhere.path().to_string_lossy()))
            .unwrap();

        let command = Command::from_name(&CommandName::Bare(name.into()), &shell.dynamic_env);
        let e = refused(command, &mut shell);
        assert_eq!(e.failure_code().get(), 127);
        assert!(
            !format!("{e:?}").contains("permission denied"),
            "a name no walk resolved must not be refused as unexecutable: {e:?}",
        );
    }

    /// A path written without its extension runs nothing, and the refusal
    /// names the file it might have meant.
    #[cfg(windows)]
    #[test]
    fn an_extensionless_path_is_127_with_a_hint() {
        let here = tempfile::tempdir().unwrap();
        plant(here.path(), "zztool");
        let mut shell = crate::test_helper::core_shell();
        shell.seed_cwd(
            crate::path::CwdPath::new(here.path().to_path_buf())
                .expect("a tempdir is a working directory"),
        );

        let command =
            Command::from_name(&CommandName::Path(r".\zztool".into()), &shell.dynamic_env);
        let e = refused(command, &mut shell);
        assert_eq!(e.failure_code().get(), 127);
        assert_eq!(
            e.hints().first().map(|h| &**h),
            Some(r"did you mean '.\zztool.bat'?")
        );
    }

    // ── Arguments ────────────────────────────────────────────────────

    #[test]
    fn rejected_argv_keeps_the_argument_index_and_head() {
        let args = [Value::string("okay"), Value::list(vec![])];
        let error = check_argv("tool", &args).unwrap_err();
        let expected = crate::fact::InvalidFailure::new(
            "tool".into(),
            crate::fact::InvalidCause::Argv {
                found: crate::fact::Found::List,
                refused: RefusedArg::List,
            },
        );
        assert_eq!(
            error.reason,
            Reason::Invalid(Box::new(expected.index(1usize.into())))
        );
        assert_eq!(error.reason.advice(), [RefusedArg::List.remedy("tool")]);
    }

    #[test]
    fn a_printable_base_command_refuses_a_unit_alone() {
        let shell = core_shell();
        let echo = &shell
            .session
            .runtime
            .builtins
            .argv("echo")
            .expect("echo")
            .decl;
        check_base_argv(echo, &[Value::list(vec![])]).expect("a list renders");
        let error = check_base_argv(echo, &[Value::string("x"), Value::UNIT]).unwrap_err();
        assert_eq!(error.to_string(), "echo: element 1: cannot print Unit");
        assert_eq!(error.reason.advice(), [RefusedArg::Unit.remedy("echo")]);
    }

    #[test]
    fn a_nul_in_argv_is_refused_with_its_argument_number() {
        use crate::fact::{LaunchFailure, PrepareCause, PrepareFailure, PrepareInvalid};
        let args = [Value::string("okay"), Value::string("a\0b")];
        assert_eq!(
            check_argv("tool", &args).unwrap_err().reason,
            Reason::Launch(Box::new(LaunchFailure::Prepare(PrepareFailure {
                step: PrepareStep::Argument(2usize.into()),
                cause: PrepareCause::Invalid(PrepareInvalid::Nul),
            })))
        );
    }

    /// The `Thunk` and `Handle` pairs need an `Env`, and are paired end to end
    /// (`tests/reject/external-arg-*.ral`, `core/tests/integration/api/argv.rs`).
    #[test]
    fn a_value_and_its_type_earn_the_same_verdict() {
        use crate::ty::{Row, Ty};
        let of_ty = |ty: &Ty| {
            let mut unifier = crate::typecheck::Unifier::new();
            let id = unifier.embed_ty(ty);
            unifier.inspect_ty_head(id).and_then(RefusedArg::of_head)
        };
        for (value, ty) in [
            (Value::UNIT, Ty::unit()),
            (Value::bool(true), Ty::bool()),
            (Value::int(1), Ty::int()),
            (
                Value::float(crate::data::Finite::new(1.0).expect("finite")),
                Ty::float(),
            ),
            (Value::string("x"), Ty::string()),
            (Value::bytes(vec![1]), Ty::bytes()),
            (Value::list(vec![]), Ty::list(Ty::string())),
            (Value::map(vec![]), Ty::map(Ty::int())),
            (Value::variant("ok", None), Ty::variant(Row::empty())),
        ] {
            let of_value = value.heads().first().copied().and_then(RefusedArg::of_head);
            assert_eq!(of_value, of_ty(&ty), "{value:?} and {ty:?}");
        }
        // A record is a map at run time, so it is refused as the map it is.
        assert_eq!(of_ty(&Ty::record(Row::empty())), Some(RefusedArg::Map));
        // A variable is not a shape: the runtime keeps that question.
        assert_eq!(of_ty(&Ty::var(crate::ty::TyVar(0))), None);
    }
}

#[test]
fn only_terminal_input_is_withheld_and_only_when_it_must_be() {
    use crate::io::{Source, SourceReader};
    use crate::process::TerminalInput;
    let file = Source::Reader(SourceReader::file(tempfile::tempfile().expect("reader")));
    for source in [Source::Terminal, Source::Empty, file] {
        let kept = |input| std::ptr::eq(source.offered(input), &raw const source);
        let withheld = matches!(source, Source::Terminal);
        assert!(kept(TerminalInput::Readable));
        assert_eq!(kept(TerminalInput::Withheld), !withheld);
    }
    let withheld = Source::Terminal.offered(TerminalInput::Withheld);
    assert!(matches!(withheld, Source::Empty));
}

#[cfg(unix)]
mod foreground {
    use super::super::*;
    use crate::io::{Sink, Source};
    use crate::process::{Launch, TerminalAccess, TerminalLease};
    use crate::test_helper::terminal::{self, Mode};
    use std::os::fd::AsRawFd as _;
    use std::os::unix::fs::FileExt as _;
    use std::os::unix::process::CommandExt as _;
    use std::sync::{Mutex, mpsc};

    /// Both records precede exec, hence precede the parent's spawn return.
    /// No script scheduling or child-side readiness race can lose the marker.
    fn marked_sleep(pid_file: &std::fs::File, marker: &'static [u8]) -> Launch {
        let pid_file = pid_file.try_clone().expect("child pid file");
        let mut command = std::process::Command::new("/bin/sleep");
        command.arg("30");
        // SAFETY: the hook only calls getpid/write on prepared descriptors;
        // all bytes live on the stack or in static storage. No locks or allocation.
        unsafe {
            command.pre_exec(move || {
                let pid = libc::getpid().to_ne_bytes();
                for (fd, mut bytes) in [
                    (pid_file.as_raw_fd(), pid.as_slice()),
                    (libc::STDERR_FILENO, marker),
                ] {
                    while !bytes.is_empty() {
                        let n = libc::write(fd, bytes.as_ptr().cast(), bytes.len());
                        if n < 0 {
                            let error = std::io::Error::last_os_error();
                            if error.kind() == ErrorKind::Interrupted {
                                continue;
                            }
                            return Err(error);
                        }
                        if n == 0 {
                            return Err(ErrorKind::WriteZero.into());
                        }
                        bytes = &bytes[n.unsigned_abs()..];
                    }
                }
                Ok(())
            });
        }
        Launch::from_command(command)
    }

    fn assert_child_reaped(pid_file: &std::fs::File) {
        let mut bytes = [0; std::mem::size_of::<libc::pid_t>()];
        pid_file.read_exact_at(&mut bytes, 0).expect("pre-exec pid");
        let pid = libc::pid_t::from_ne_bytes(bytes);
        let mut status = 0;
        // SAFETY: this pid was recorded by our own child before exec.
        let waited = unsafe { libc::waitpid(pid, &raw mut status, libc::WNOHANG) };
        let error = std::io::Error::last_os_error();
        if waited == 0 {
            // A failed assertion must not leak a live child in its own group.
            // waitpid just proved it is still our unreaped child, pinning its ID.
            unsafe {
                libc::kill(pid, libc::SIGKILL);
                libc::waitpid(pid, &raw mut status, 0);
            }
        }
        assert_eq!(waited, -1, "the refused child must already be reaped");
        assert_eq!(error.raw_os_error(), Some(libc::ECHILD));
    }

    /// A failed terminal handover reaps the child, and its error must not
    /// detach a drain still inside `Sink::write_under`.
    #[test]
    fn a_refused_start_waits_for_its_blocked_stderr_drain() {
        terminal::isolated(
            "shell::exec::command::tests::foreground::a_refused_start_waits_for_its_blocked_stderr_drain",
            Mode::NonControlling,
            |pty| {
                const MARKER: &[u8] = b"stderr written before spawn returns\n";
                let mut shell = crate::test_helper::core_shell();
                shell.io.stdin = Source::Terminal;
                shell.io.stdout = Sink::Stdout;
                let mooring = Mooring::adrift();
                let mut command =
                    Command::from_name(&CommandName::Path("/bin/sleep".into()), &shell.dynamic_env)
                        .lookup(&shell.dynamic_env.grants, shell.baseline())
                        .admit(&mooring, &mut shell)
                        .expect("unrestricted sleep")
                        .called_with(&[Value::string("30")])
                        .expect("a program and text")
                        .prepare(Ownership::Kept, &shell)
                        .expect("prepare sleep");
                let pid_file = tempfile::tempfile().expect("pid file");
                command.launch = ProgramLaunch::Direct(marked_sleep(&pid_file, MARKER));
                let (mut observer, blocker) = terminal::checkpoints().expect("sink checkpoints");
                let blocker = Mutex::new(blocker);
                let (capture, bytes) = crate::io::new_buffer();
                let blocking = Sink::heard_by(move |_| {
                    let mut checkpoint = blocker.lock().unwrap();
                    checkpoint.send(b'B').expect("entered sink write");
                    checkpoint.expect(b'R').expect("release sink write");
                });
                let stderr = Sink::Tee(Box::new(blocking), Box::new(capture));
                let lease = TerminalLease::new(pty.slave().try_clone().unwrap());
                let permit = TerminalAccess::Leased
                    .reach(Some(&lease), &mooring.home)
                    .expect("permit");
                let placement = Placement::Foreground(permit.lender().capture());
                let io = Connection::new(
                    shell.io.stdin.offered(placement.input()),
                    &shell.io.stdout,
                    &stderr,
                )
                .expect("connection");
                let scope = shell.scope.clone();
                let (tx, rx) = mpsc::channel();
                let worker = std::thread::spawn(move || {
                    let started = command.start(io, placement, &scope);
                    match started.map_err(|failure| failure.settle(&scope)) {
                        Err(Break::Error(refusal)) => terminal::assert_handoff_refusal(&refusal),
                        Err(other) => panic!("expected a handover refusal, got {other:?}"),
                        Ok(_) => panic!("a command started without its terminal"),
                    }
                    tx.send(()).expect("report the refusal");
                });
                observer.expect(b'B').expect("the drain blocks");
                let premature = rx.recv_timeout(std::time::Duration::from_millis(50));
                // Release before asserting, so a broken join path cannot hang.
                observer.send(b'R').expect("release the blocked sink");
                assert_eq!(premature, Err(mpsc::RecvTimeoutError::Timeout));
                worker.join().expect("the start is refused");
                assert_child_reaped(&pid_file);
                assert_eq!(bytes.take().bytes, MARKER);
            },
        );
    }
}

mod process {
    use super::super::*;

    /// An unconfined failure keeps its raw ending, without a denial or brake hint.
    #[test]
    fn unconfined_failures_keep_raw_exits_without_a_hint() {
        for failure in [
            Failure::Exited(128),
            Failure::Exited(i32::MIN),
            Failure::Signaled(31),
        ] {
            let error = exit_error("tool", failure.clone(), None);
            assert_eq!(error.reason, Reason::process("tool", failure));
            assert_eq!(error.hints(), []);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_confined_fork_brake_hint_reads_only_an_exit_status_of_128() {
        let braked = crate::process::limits::failure_hint(128).expect("the fork-brake hint");
        for (failure, hint) in [
            (Failure::Exited(128), Some(braked.as_str())),
            (Failure::Exited(384), None),
            (Failure::Exited(-1), None),
            (Failure::Signaled(128), None),
        ] {
            assert_eq!(fork_brake_hint(&failure).as_deref(), hint, "{failure:?}");
        }
    }

    /// Run the judged file by its real path, even if the user spelling now resolves elsewhere.
    /// Keep the original spelling in the invocation.
    #[cfg(unix)]
    mod judged_program {
        use super::*;
        use crate::io::child::Connection;
        use crate::io::{Sink, Source};
        use crate::test_helper::plant_program;
        use std::os::unix::fs::symlink;

        /// A scratch directory holding `tools/`, as the shell's cwd.
        fn workdir() -> (tempfile::TempDir, Shell) {
            let tmp = tempfile::tempdir().unwrap();
            std::fs::create_dir(tmp.path().join("tools")).unwrap();
            let mut shell = crate::test_helper::core_shell();
            shell.seed_cwd(CwdPath::new(tmp.path().to_path_buf()).unwrap());
            (tmp, shell)
        }

        fn plant(dir: &Path, name: &str, script: &str) -> PathBuf {
            let path = dir.join(name);
            plant_program(&path, format!("#!/bin/sh\n{script}\n"));
            path
        }

        /// `tools/build`, admitted and prepared with `args`.
        fn judge(shell: &mut Shell, args: &[&str]) -> Prepared {
            let args: Vec<_> = args.iter().map(|arg| Value::string(*arg)).collect();
            Command::from_name(&CommandName::Path("tools/build".into()), &shell.dynamic_env)
                .lookup(&shell.dynamic_env.grants, shell.baseline())
                .admit(&Mooring::adrift(), shell)
                .expect("an unrestricted shell admits the file")
                .called_with(&args)
                .expect("a program and text")
                .prepare(Ownership::Kept, shell)
                .expect("the file can be run")
        }

        fn stdout_of(prepared: Prepared) -> String {
            let out = prepared.launch.output().expect("the file runs");
            String::from_utf8(out.stdout).unwrap()
        }

        #[test]
        fn a_stop_is_the_starts_and_never_the_builds() {
            let (tmp, mut shell) = workdir();
            plant(&tmp.path().join("tools"), "build", "");
            let stopped = crate::process::SessionScope::default().child();
            stopped.cancel(CancelCause::Cancelled);
            shell.scope = Scope::clone(&stopped);
            let started = judge(&mut shell, &[]).start(
                Connection::new(&Source::Empty, &Sink::Stdout, &Sink::Stderr).unwrap(),
                Placement::inherit(),
                &shell.scope,
            );
            let Err(failure) = started else {
                panic!("a stop in force must refuse the start")
            };
            assert_eq!(
                failure.settle(&shell.scope).to_string(),
                CancelCause::Cancelled.message()
            );
        }

        /// A pipeline's earlier stage may retarget a later one's link after the
        /// command is looked up and before it launches.
        #[test]
        fn a_link_retargeted_after_judgment_runs_the_file_judged() {
            let (tmp, mut shell) = workdir();
            let [a, b] = ["a", "b"].map(|who| plant(tmp.path(), who, &format!("echo {who}")));
            let link = tmp.path().join("tools/build");
            symlink(&a, &link).unwrap();
            let plan = judge(&mut shell, &[]);
            std::fs::remove_file(&link).unwrap();
            symlink(&b, &link).unwrap();
            assert_eq!(stdout_of(plan), "a\n");
            assert_eq!(stdout_of(judge(&mut shell, &[])), "b\n");
        }

        /// A `#!` script reached through a link is handed its real path by the
        /// kernel, so the lexical idiom `${0%/*}` (what `dirname "$0"` computes)
        /// finds its siblings.
        #[test]
        fn a_script_reached_through_a_link_sees_its_real_path() {
            let (tmp, mut shell) = workdir();
            let script = "printf '%s\\n' \"$0\"; read -r l < \"${0%/*}/sibling\"; echo \"$l\"";
            let tool = plant(tmp.path(), "tool", script);
            std::fs::write(tmp.path().join("sibling"), "SIBLING\n").unwrap();
            symlink(&tool, tmp.path().join("tools/build")).unwrap();
            let real = std::fs::canonicalize(&tool).unwrap();
            assert_eq!(
                stdout_of(judge(&mut shell, &[])),
                format!("{}\nSIBLING\n", real.display())
            );
        }

        #[test]
        fn a_program_sees_the_spelling_it_was_named_by_as_argv0() {
            let (tmp, mut shell) = workdir();
            let link = tmp.path().join("tools/build");
            symlink("/bin/sh", &link).unwrap();
            let plan = judge(&mut shell, &["-c", r#"printf %s "$0""#]);
            assert_eq!(stdout_of(plan), link.to_string_lossy());
        }

        /// The residual: a program is started by its real name, so a native ELF
        /// replaced at that name between `admit` and the exec is what runs.
        #[cfg(target_os = "linux")]
        #[test]
        fn a_native_elf_replaced_at_its_name_after_admit_runs_the_replacement() {
            let (tmp, mut shell) = workdir();
            let tool = tmp.path().join("tools/build");
            crate::test_helper::copy_program(Path::new("/bin/sh"), &tool);
            let plan = judge(&mut shell, &["-c", "echo admitted"]);
            let replacement = plant(tmp.path(), "replacement", "echo replacement");
            std::fs::rename(replacement, &tool).unwrap();
            assert_eq!(stdout_of(plan), "replacement\n");
        }
    }

    #[cfg(unix)]
    mod exec_error_tests {
        use super::{Origin, Program};
        use crate::authority::sandbox::Image;
        use crate::fact::{Failure, Reason, Unrunnable};
        use std::io::Error;

        const INTERPRETER: &str = "/opt/x/bin/python3";

        /// `run`, whose `#!` named [`INTERPRETER`] when `image` was built.
        fn run(origin: Origin, image: Image) -> Program {
            Program {
                shown: "run".into(),
                origin,
                image,
                interpreter: Some(INTERPRETER.into()),
            }
        }

        fn missing_interpreter(found: &str) -> Reason {
            let why = Unrunnable::MissingInterpreter(Some(INTERPRETER.into()));
            Reason::process("run", Failure::not_runnable(found, why))
        }

        /// Only a file still there lacks its interpreter, and it is named as
        /// lookup names it: as typed, or where the search found it.
        #[test]
        fn an_absence_is_the_files_or_else_its_interpreters() {
            let dir = tempfile::tempdir().unwrap();
            let script = dir.path().join("run");
            std::fs::write(&script, "").unwrap();
            let present = || Image::File {
                real: crate::test_helper::real(&script),
                arg0: script.clone(),
            };
            let gone = Image::File {
                real: crate::test_helper::trace(dir.path().join("gone"))
                    .real()
                    .clone(),
                arg0: "run".into(),
            };
            let not_found = || Reason::process("run", Failure::NotFound);
            for (program, expected) in [
                (run(Origin::Path, present()), missing_interpreter("run")),
                (
                    run(Origin::Bare, present()),
                    missing_interpreter(&crate::path::shown(&script)),
                ),
                (run(Origin::Path, gone), not_found()),
                (run(Origin::Path, Image::Tool("ls".into())), not_found()),
            ] {
                let absent = Error::from_raw_os_error(libc::ENOENT);
                assert_eq!(program.exec_error(&absent, || None).reason, expected);
            }
        }

        /// An interpreter the launch's own sandbox withholds is denied whether
        /// Seatbelt refused it (`EACCES`) or bwrap hid it (`ENOENT`).
        #[test]
        fn a_withheld_interpreter_is_denied_however_the_kernel_says_so() {
            let dir = tempfile::tempdir().unwrap();
            let program = run(
                Origin::Path,
                Image::File {
                    real: crate::test_helper::real(dir.path()),
                    arg0: "run".into(),
                },
            );
            let failed = |why| Reason::process("run", Failure::not_runnable("run", why));
            for errno in [libc::ENOENT, libc::EACCES] {
                let error = Error::from_raw_os_error(errno);
                let denied = program.exec_error(&error, || Some("withheld".into()));
                assert_eq!(denied.reason, failed(Unrunnable::PermissionDenied));
                assert_eq!(denied.hints(), ["withheld".into()], "{errno}");
            }
            let e2big = Error::from_raw_os_error(libc::E2BIG);
            let other = program.exec_error(&e2big, || {
                panic!("only a denial or an absence asks for the verdict")
            });
            let io = Unrunnable::Io(Box::new(crate::io::failure(&e2big)));
            assert_eq!(other.reason, failed(io));
        }
    }

    /// A confined launch that cannot start is a process failure, as an
    /// unconfined one is, never a trampoline's exit status.
    #[cfg(target_os = "macos")]
    mod confined_start {
        use super::{Command, Started};
        use crate::authority::grant::value::{Grant, Side, Target, listed};
        use crate::fact::{Failure, Reason, Unrunnable};
        use crate::io::child::Connection;
        use crate::io::{Sink, Source};
        use crate::ir::CommandName;
        use crate::process::{Ownership, Placement};
        use crate::shell::runtime::{Break, Error, Mooring, Settled};
        use crate::test_helper::{absolute, plant_program};
        use std::os::unix::fs::PermissionsExt;
        use std::path::Path;

        /// `body` as an executable `run` in a fresh directory.
        fn script(body: &str) -> (tempfile::TempDir, std::path::PathBuf) {
            let dir = tempfile::tempdir().unwrap();
            let script = std::fs::canonicalize(dir.path()).unwrap().join("run");
            plant_program(&script, body);
            (dir, script)
        }

        /// `script` started under a grant reading its directory and admitting
        /// `exec`, with `between` run after the launch is built.
        fn launched(
            script: &Path,
            run: Option<Target>,
            between: impl FnOnce(),
        ) -> (String, Settled<Started>) {
            let mut shell = crate::test_helper::core_shell();
            let layer = crate::test_helper::layer(Grant {
                allow: Side {
                    read: listed([absolute(script.parent().unwrap())]),
                    run: run.and_then(|run| listed([run])),
                    ..Side::default()
                },
                ..Grant::default()
            });
            shell.with_layer(layer, |shell| {
                let command = Command::from_name(
                    &CommandName::Path(script.to_string_lossy().into_owned()),
                    &shell.dynamic_env,
                )
                .lookup(&shell.dynamic_env.grants, shell.baseline())
                .admit(&Mooring::adrift(), shell)
                .expect("the grant admits the script");
                let prepared = command
                    .called_with(&[])
                    .expect("a program and text")
                    .prepare(Ownership::Kept, shell)
                    .expect("the launch builds");
                let shown = prepared.program.shown.clone();
                let placement = Placement::inherit();
                between();
                (
                    shown,
                    prepared
                        .start(
                            Connection::new(&Source::Empty, &Sink::Stdout, &Sink::Stderr).unwrap(),
                            placement,
                            &shell.scope,
                        )
                        .map_err(|failure| failure.settle(&shell.scope)),
                )
            })
        }

        /// [`launched`], which must not start: the error.
        fn started(script: &Path, run: Option<Target>, between: impl FnOnce()) -> (String, Error) {
            let (shown, settled) = launched(script, run, between);
            let Err(Break::Error(error)) = settled else {
                panic!("the confined launch must not start");
            };
            (shown, error)
        }

        /// A confined direct child is its program, `execve`d in place: it claims
        /// its own pid, and no other.
        #[test]
        fn a_confined_start_claims_exactly_its_childs_pid() {
            let (_dir, script) = script("#!/bin/sh\nexit 0\n");
            let (_, settled) = launched(&script, None, || ());
            let Ok(Started {
                mut spawned,
                denials,
                ..
            }) = settled
            else {
                panic!("the confined script starts");
            };
            let pid = spawned.child.id();
            let _ = spawned.child.reap();
            assert_eq!(
                denials.expect("a confined start's denial evidence").pid(),
                pid
            );
        }

        fn not_runnable(shown: &str, why: Unrunnable) -> Reason {
            Reason::process(shown, Failure::not_runnable(shown, why))
        }

        #[test]
        fn a_confined_script_whose_interpreter_is_missing_is_missing_interpreter() {
            let (_dir, script) = script("#!/no/such/interpreter\n");
            let (shown, error) = started(&script, None, || ());
            assert_eq!(
                error.reason,
                not_runnable(
                    &shown,
                    Unrunnable::MissingInterpreter(Some("/no/such/interpreter".into()))
                )
            );
        }

        #[test]
        fn a_confined_file_that_lost_its_execute_bit_is_not_runnable() {
            let (_dir, script) = script("#!/bin/sh\nexit 0\n");
            let (shown, error) = started(&script, None, || {
                std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o644)).unwrap();
            });
            assert_eq!(
                error.reason,
                not_runnable(&shown, Unrunnable::PermissionDenied)
            );
            assert!(error.hints().is_empty(), "{:?}", error.hints());
        }

        /// The hint names the interpreter read through the judged handle before
        /// the spawn, not what the script names by the time the kernel refuses.
        #[test]
        fn a_refused_interpreters_hint_names_the_one_read_before_the_spawn() {
            let (_dir, script) = script("#!/bin/sh\n");
            let run = Target::File(absolute(&script));
            let (shown, error) = started(&script, Some(run), || {
                plant_program(&script, "#!/usr/bin/false\n");
            });
            assert_eq!(
                error.reason,
                not_runnable(&shown, Unrunnable::PermissionDenied)
            );
            let hint = error.hints().first().map_or_default(|h| &**h);
            assert!(
                hint.contains("its interpreter /bin/sh is not admitted"),
                "{hint}"
            );
            assert!(!hint.contains("/usr/bin/false"), "{hint}");
        }
    }
}

#[cfg(unix)]
mod alone {
    use super::super::*;
    use crate::fact::ExitCode as _;
    use crate::shell::runtime::{CapturePolicy, Observed, Provenance};
    use crate::source::CallSite;

    /// A shell whose `PATH` is a directory holding `on-path`, which exits 9
    /// unless its first argument is `one argument`, and with its second
    /// otherwise.
    fn on_path() -> (tempfile::TempDir, Shell) {
        let tmp = tempfile::tempdir().unwrap();
        let program = tmp.path().join("on-path");
        crate::test_helper::plant_program(
            &program,
            "#!/bin/sh\n[ \"$1\" = 'one argument' ] || exit 9\nexit \"$2\"\n",
        );
        let mut shell = crate::test_helper::core_shell();
        shell.seed_cwd(CwdPath::new(tmp.path().to_path_buf()).unwrap());
        shell
            .dynamic_env
            .set_env_var("PATH", tmp.path().to_str().unwrap())
            .unwrap();
        (tmp, shell)
    }

    #[test]
    fn a_bare_name_and_a_path_both_run_with_argv_intact() {
        let (_tmp, mut shell) = on_path();
        for program in ["on-path", "./on-path"] {
            for code in [0, 7] {
                let result = shell.run_external(
                    program,
                    &[
                        Value::string("one argument"),
                        Value::string(code.to_string()),
                    ],
                    &Mooring::adrift(),
                );
                if code == 0 {
                    assert!(
                        matches!(&result, Ok(value) if matches!(value.view(), View::Unit)),
                        "{result:?}"
                    );
                } else {
                    assert_eq!(result.unwrap_err().code(), code);
                }
            }
        }
    }

    #[test]
    fn the_record_names_the_program_and_sites_the_visible_register() {
        let (_tmp, mut shell) = on_path();
        let wrapper = Provenance::resolved(
            "wrapper",
            CallSite {
                script: "wrapper.ral".into(),
                line: 2,
                col: 3,
            },
        );
        let _site = shell.local.audit.enter_site(wrapper);
        let scope = shell.local.audit.open(CapturePolicy::Off);
        let result = shell.run_external(
            "on-path",
            &[Value::string("one argument"), Value::string("7")],
            &Mooring::adrift(),
        );
        let Err(Break::Error(error)) = result else {
            panic!("the child exits 7")
        };
        assert!(
            error.provenance.is_none(),
            "an outer visible frame may still claim it"
        );
        let trail = shell.local.audit.close(scope);
        let [observation] = trail.as_slice() else {
            panic!("one command observation")
        };
        let Observed::Command(command) = &observation.what else {
            panic!("the external command")
        };
        assert_eq!(
            command.error.as_deref(),
            Some("on-path: exited with status 7")
        );
        assert_eq!(observation.site, shell.call_site());
    }
}

/// A direct launch with a startup report.
#[cfg(unix)]
pub(in crate::shell::exec) fn joined_startup_report(
    shell: &mut super::Shell,
    script: &str,
    report: crate::process::report::Report,
) -> super::Prepared {
    use super::*;
    use crate::process::Launch;
    let mooring = Mooring::adrift();
    let mut prepared = Command::from_name(&CommandName::Path("/bin/sh".into()), &shell.dynamic_env)
        .lookup(&shell.dynamic_env.grants, shell.baseline())
        .admit(&mooring, shell)
        .expect("admit shell")
        .called_with(&[])
        .expect("a program and text")
        .prepare(Ownership::Kept, shell)
        .expect("prepare shell");
    let mut command = std::process::Command::new("/bin/sh");
    command.args(["-c", script]);
    prepared.launch = ProgramLaunch::Direct(Launch::trampolined(command, report));
    prepared
}
