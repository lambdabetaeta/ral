use super::*;
use crate::authority::grant::value::{Grant, Item, Side, Target, listed};
use crate::compile::{CompileError, compile_and_typecheck, no_modules};
use crate::fact::{Check, Observed, Resource};
use crate::host::test_support::with_vars_cleared;
use crate::process::StdioSpec;
use crate::shell::builtins::GUEST_ARGV_BUILTINS;
use crate::shell::evaluator::run_source;
use crate::shell::runtime::CapturePolicy;
use crate::source::FileId;
use crate::test_helper::{absolute, core_runtime, core_shell, layer, process_cwd};
use crate::typecheck::{TypeErrorKind, Unit};
use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt as _;

#[test]
fn package_names_are_debians() {
    for name in ["g++", "libstdc++6", "0ad", "python3.13", "7zip"] {
        assert!(is_package_name(name), "{name:?}");
    }
    for word in [
        "-o",
        "foo-",
        "x=1",
        "./x.deb",
        "lib*",
        "foo:i386",
        "foo/resolute",
        "~nfoo",
        "^x$",
        "Foo",
        "a",
        "",
        "a b",
        "ab\n",
        "ab\0",
    ] {
        assert!(!is_package_name(word), "{word:?}");
    }
}

#[test]
fn only_install_and_a_bare_update_are_the_engines() {
    let install = AptRequest::Install(vec!["tree", "jq"]);
    assert_eq!(parse(&["-y", "install", "tree", "-qq", "jq"]), Ok(install));
    assert_eq!(parse(&["-q", "update", "-y"]), Ok(AptRequest::Update));
    for words in [
        &[][..],
        &["-y"],
        &["search", "tree"],
        &["update", "tree"],
        &["-o", "A=B", "search", "install"],
    ] {
        assert_eq!(parse(words), Ok(AptRequest::Program), "{words:?}");
    }
    for (words, option) in [
        (&["--yes", "install", "tree"][..], "--yes"),
        (&["-V", "--yes", "install", "tree"], "-V"),
    ] {
        assert_eq!(parse(words), Err(InvalidCause::PackageName(option.into())));
    }
    assert!(matches!(
        parse(&["install", "-y"]),
        Err(InvalidCause::Arity { .. })
    ));
    assert_eq!(
        parse(&["install", "tree", "-t", "x"]),
        Err(InvalidCause::PackageName("-t".into()))
    );
}

fn call(shell: &mut Shell, words: &[&str]) -> Error {
    let args: Vec<_> = words.iter().map(|&word| Value::string(word)).collect();
    match apt("apt", &args, &Mooring::adrift(), shell) {
        Err(Break::Error(error)) => error,
        other => panic!("{words:?}: {other:?}"),
    }
}

fn under<R>(shell: &mut Shell, grant: Grant, f: impl FnOnce(&mut Shell) -> R) -> R {
    shell.with_layer(layer(grant), f)
}

fn only_beneath(dir: &std::path::Path) -> Grant {
    Grant {
        allow: Side {
            run: listed([Target::Dir(absolute(dir))]),
            ..Side::default()
        },
        ..Grant::default()
    }
}

#[test]
fn a_bad_word_is_refused_before_anything_is_judged() {
    let dir = tempfile::tempdir().unwrap();
    let mut shell = core_shell();
    let error = under(&mut shell, only_beneath(dir.path()), |shell| {
        call(shell, &["install", "tree", "foo-"])
    });
    let Reason::Invalid(invalid) = &error.reason else {
        panic!("{error}");
    };
    assert_eq!(
        invalid.detail.cause,
        InvalidCause::PackageName("foo-".into())
    );
}

#[test]
fn a_narrower_exec_refuses_whatever_apt_stands_first_in_path() {
    let dir = tempfile::tempdir().unwrap();
    let planted = dir.path().join("apt");
    std::fs::write(&planted, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&planted, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut shell = core_shell();
    let path = dir.path().to_str().unwrap().to_owned();
    shell.ambient_mut().set_env_var("PATH", path).unwrap();
    let error = under(&mut shell, only_beneath(dir.path()), |shell| {
        call(shell, &["install", "tree"])
    });
    assert!(
        matches!(&error.reason, Reason::Denied(denial)
            if matches!(&**denial, Denial::ExecRun { requested, .. } if requested == "apt")),
        "{error}"
    );
}

/// The program that a run of `apt install tree` was refused for.
fn refused_for(run: Target, not_run: Option<Target>) -> String {
    let grant = Grant {
        allow: Side {
            run: listed([run]),
            ..Side::default()
        },
        deny: Side {
            run: listed(not_run),
            ..Side::default()
        },
    };
    let error = under(&mut core_shell(), grant, |shell| {
        call(shell, &["install", "tree"])
    });
    match &error.reason {
        Reason::Denied(denial) => match &**denial {
            Denial::ExecRun { requested, .. } => requested.clone(),
            other => panic!("{other}"),
        },
        _ => panic!("{error}"),
    }
}

#[test]
fn an_install_asks_for_each_program_it_runs() {
    for program in ["apt", "dpkg", "apt-get"] {
        let denied = refused_for(
            Target::Dir(absolute("/usr/bin")),
            Some(Target::Name(program.into())),
        );
        assert_eq!(denied, program);
    }
    let only_apt = refused_for(Target::File(absolute("/usr/bin/apt")), None);
    assert_eq!(only_apt, "dpkg");
}

#[test]
fn an_offline_grant_refuses_and_records_it() {
    let mut shell = core_shell();
    let offline = Grant {
        deny: Side {
            net: Some(vec![Item::Any]),
            ..Side::default()
        },
        ..Grant::default()
    };
    let scope = shell.local.audit.open(CapturePolicy::default());
    let error = under(&mut shell, offline, |shell| {
        call(shell, &["install", "tree"])
    });
    assert_eq!(
        error.reason,
        Reason::Denied(Box::new(Denial::offline("apt".into())))
    );
    let checks: Vec<Check> = shell
        .local
        .audit
        .close(scope)
        .iter()
        .filter_map(|observation| match &observation.what {
            Observed::Check(check) => Some(check.clone()),
            _ => None,
        })
        .collect();
    assert!(
        matches!(&checks[..], [check] if check.resource == Resource::Exec
            && check.fields["net"] == "offline"),
        "{checks:?}"
    );
}

#[test]
fn only_a_program_that_ran_has_ended() {
    let error = |failure| Error::new(Reason::process("dpkg", failure));
    assert!(ended(&error(Failure::Exited(1))) && ended(&error(Failure::Signaled(9))));
    assert!(!ended(&error(Failure::NotFound)));
}

#[test]
fn its_words_are_judged_before_a_redirect_opens_for_an_arm_too() {
    let mut runtime = core_runtime();
    runtime.install_builtins(GUEST_ARGV_BUILTINS);
    let mut shell = Shell::fresh(runtime.into(), process_cwd(), true);
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    let path = crate::path::shown(&out);
    let call = format!("!{{ |v| apt install ...$v >~ #'{path}'# }}");
    for source in [
        format!("{call} [()]"),
        format!("{call} [[a]]"),
        format!("within [handlers: [:, apt: {{ |a| return () }}]] {{ {call} [[a]] }}"),
    ] {
        std::fs::write(&out, "old").unwrap();
        let ended = run_source(&source, &mut shell);
        let Err(Break::Error(error)) = ended else {
            panic!("{source}: {ended:?}");
        };
        assert!(
            matches!(&error.reason, Reason::Invalid(invalid)
                if matches!(invalid.detail.cause, InvalidCause::Argv { .. })),
            "{source}: {error}"
        );
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "old", "{source}");
    }
}

#[test]
fn the_checker_reads_that_apt_takes_words() {
    let mut runtime = core_runtime();
    runtime.install_builtins(GUEST_ARGV_BUILTINS);
    let shell = Shell::fresh(runtime.into(), process_cwd(), true);
    for source in [
        "apt install [a]",
        "within [handlers: [:, apt: { |a| return () }]] { apt-get install [a] }",
    ] {
        let refused = compile_and_typecheck(
            source,
            shell.session_schemes(),
            FileId::DUMMY,
            None,
            Unit::Script,
            &shell.dynamic.control.scope,
            &mut no_modules,
        );
        let Err(CompileError::Types(errors)) = refused else {
            panic!("{source}: not refused by type");
        };
        assert!(
            matches!(&errors[..], [error]
                if matches!(error.kind, TypeErrorKind::ExecArgNotText { .. })),
            "{source}: {errors:?}"
        );
    }
}

#[test]
fn outside_a_guest_apt_is_no_builtin() {
    let shell = crate::test_helper::fresh_shell();
    let builtins = &shell.session.runtime.builtins;
    assert!(builtins.get("apt").is_none() && builtins.get("apt-get").is_none());
}

#[test]
fn the_environment_is_closed() {
    let keys = ["HOME", "https_proxy", "HTTPS_PROXY", "no_proxy", "NO_PROXY"];
    let output = with_vars_cleared(&keys, || {
        // SAFETY: `with_vars_cleared` holds the environment guard and restores both.
        unsafe {
            std::env::set_var("HOME", "/tmp/home");
            std::env::set_var("https_proxy", "http://proxy:1");
        }
        let image = ProgramImage::File {
            real: crate::test_helper::real("/usr/bin/env"),
            arg0: "/usr/bin/env".into(),
        };
        let mut launch = image.launch(&[]).unwrap();
        launch.seclude(environment()).stdout(StdioSpec::Piped);
        launch.output().unwrap()
    });
    let seen: BTreeSet<&str> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .collect();
    let want = BTreeSet::from([
        "PATH=/usr/sbin:/usr/bin:/sbin:/bin",
        "HOME=/root",
        "LANG=C.UTF-8",
        "DEBIAN_FRONTEND=noninteractive",
        "https_proxy=http://proxy:1",
    ]);
    assert_eq!(seen, want);
}
