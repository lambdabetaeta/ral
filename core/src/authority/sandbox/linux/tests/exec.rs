use super::*;
use crate::authority::sandbox::carriers::{linkers, system_script};
use crate::authority::sandbox::interpreter_hint;
use crate::test_helper::{Tree, real, trace};
use std::fmt::Display;
use std::path::{Path, PathBuf};

fn allow(path: impl AsRef<Path>) -> Rule {
    let path = path.as_ref();
    let written = GrantSpelling::from_path(path).unwrap();
    Rule::Allow(if path.is_dir() {
        ExecAllow::Dir(GrantPath::<Trace>::walk(written).unwrap())
    } else {
        ExecAllow::File {
            written,
            real: trace(path).real().clone(),
            found_as: None,
        }
    })
}

fn deny(path: impl AsRef<Path>) -> Rule {
    let written = GrantSpelling::from_path(path.as_ref()).unwrap();
    let excluded = GrantPath::<Excluded>::walk(written).unwrap();
    Rule::Deny(Box::new(ExecDeny::File(excluded)))
}

fn veto(name: &str) -> Rule {
    let veto = crate::authority::policy::Veto::of(name);
    Rule::Deny(Box::new(ExecDeny::Name(veto)))
}

/// `rules` beside the command directories, the directory coreutils really
/// live in, which a distribution may link `/usr/bin` into from elsewhere, and
/// the linkers a launch's support supplies: ral's own binary is not admitted.
fn admitting(rules: impl IntoIterator<Item = Rule>) -> ExecProjection {
    let coreutils = real("/usr/bin/cat").as_path().parent().map(allow);
    let commands = ["/bin", "/usr/bin"].map(allow);
    let linkers = linkers(|_| false).into_iter().map(|l| allow(l.as_path()));
    let system = commands.into_iter().chain(coreutils).chain(linkers);
    kernel(system.chain(rules))
}

/// Runs each command confined, and asserts which succeed.
#[track_caller]
fn assert_succeeds<const N: usize>(
    env: &Wrapper<'_>,
    policy: &SandboxProjection,
    commands: [(&dyn Display, bool); N],
) {
    let script: Vec<_> = (commands.iter().enumerate())
        .map(|(i, (command, _))| format!("{command} >/dev/null && echo DONE-{i}"))
        .collect();
    let (stdout, stderr) = confined(env, policy, &script.join("\n"));
    for (i, (command, succeeds)) in commands.into_iter().enumerate() {
        let done = emitted(&stdout, &format!("DONE-{i}"));
        assert_eq!(done, succeeds, "{command}: {stdout}{stderr}");
    }
}

/// A runnable copy of `/bin/true` at each of `names` under `dir`.
fn programs<const N: usize>(dir: &Path, names: [&str; N]) -> [String; N] {
    let tree = Tree::lay(dir, names);
    names.map(|name| {
        std::fs::copy("/bin/true", tree.path(name)).expect("copy /bin/true");
        tree.at(name)
    })
}

/// The interpreter bypass the in-process guard cannot see: `sh -c` starts
/// whatever it likes, at any depth, and only the kernel is still looking.
#[test]
fn a_descendant_runs_only_what_the_table_admits() {
    let Some(env) = live_landlock(Abi::EXEC) else {
        return;
    };
    let (_tmp, dir) = tmp();
    let [ok, denied, vetoed, outside] =
        programs(&dir, ["/bin/ok", "/bin/denied", "/bin/vetoed", "/outside"]);
    let at = dir.join("bin/script");
    script(&at, Path::new("/bin/sh"), "exit 0");
    let nested = |program| format!("sh -c \"sh -c '{program}'\"");
    // A veto is walked only where the payload cannot write.
    let under = |exec| SandboxProjection {
        exec,
        ..restricted(&[&dir], &[], &[])
    };
    let table = [allow(dir.join("bin")), deny(&denied), veto("vetoed")];
    assert_succeeds(
        &env,
        &under(admitting(table)),
        [
            (&ok, true),
            (&nested(&ok), true),
            (&at.display(), true),
            (&denied, false),
            (&nested(&denied), false),
            (&vetoed, false),
            (&nested(&vetoed), false),
            (&outside, false),
        ],
    );
    let open = under(ExecProjection::Unrestricted);
    assert_succeeds(
        &env,
        &open,
        [(&denied, true), (&vetoed, true), (&outside, true)],
    );
}

/// An expanded directory is the tree as it stood at launch, so a program
/// added there is denied until the next launch; a directory with no block
/// beneath it is one hierarchy rule, which admits it at once.
#[test]
fn a_program_added_after_launch_runs_only_under_a_hierarchy_admit() {
    let Some(env) = live_landlock(Abi::EXEC) else {
        return;
    };
    let (_tmp, dir) = tmp();
    let [present, blocked, _] = programs(
        &dir,
        ["/expanded/present", "/expanded/blocked", "/whole/present"],
    );
    let [expanded, whole] = ["expanded", "whole"].map(|name| dir.join(name));
    let policy = SandboxProjection {
        exec: admitting([allow(&expanded), allow(&whole), deny(&blocked)]),
        ..restricted(&[], &[&expanded, &whole], &[])
    };
    let [late, soon] = [&expanded, &whole].map(|d| d.join("added").display().to_string());
    assert_succeeds(
        &env,
        &policy,
        [
            (&present, true),
            (&blocked, false),
            (&format!("cp /bin/true {late}"), true),
            (&late, false),
            (&format!("cp /bin/true {soon}"), true),
            (&soon, true),
        ],
    );
}

/// What the grant lets run it lets read: a run place outside every fs prefix
/// is shown, and without one it is not.
#[test]
fn a_run_place_is_readable_outside_every_fs_prefix() {
    let Some(env) = live_landlock(Abi::EXEC) else {
        return;
    };
    let ((_tmp, dir), (_elsewhere, elsewhere)) = (tmp(), tmp());
    let [tool] = programs(&dir, ["/tool"]);
    for placed in [true, false] {
        let mut policy = SandboxProjection {
            exec: admitting(placed.then(|| allow(&dir))),
            ..restricted(&[], &[&elsewhere], &[])
        };
        if let FsProjection::Restricted(lists) = &mut policy.fs {
            lists
                .read
                .extend(placed.then(|| FsAllow::RunPlace(real(&dir))));
        }
        assert_succeeds(&env, &policy, [(&format!("cat {tool}"), placed)]);
    }
}

/// Nothing is frozen: a write that reaches an admit lets a child author what
/// the admit runs, the declared limit of a grant that writes where it runs.
/// Even a veto is then advisory, and takes no write away.
#[test]
fn a_write_that_covers_an_admit_is_the_grants_to_give() {
    let Some(env) = live_landlock(Abi::EXEC) else {
        return;
    };
    let (_tmp, dir) = tmp();
    let (bin, tool) = (dir.join("bin"), dir.join("bin/tool"));
    programs(&dir, ["/bin/tool"]);
    let whole_bin = || admitting([allow(&bin)]);
    let file = || admitting([allow(&tool)]);
    for (exec, fs) in [
        (whole_bin(), restricted(&[], &[&dir], &[])),
        (whole_bin(), restricted(&[], &[&bin], &[])),
        (file(), restricted(&[], &[&dir], &[])),
        (file(), restricted(&[], &[&dir, &tool], &[])),
        (admitting([allow(&bin), veto("n")]), unrestricted()),
    ] {
        programs(&dir, ["/bin/tool"]);
        let policy = SandboxProjection { exec, ..fs };
        assert_succeeds(
            &env,
            &policy,
            [
                (&tool.display(), true),
                (&format!("echo x | tee {}", tool.display()), true),
                (&format!("touch {}/new", bin.display()), true),
            ],
        );
    }
}

#[test]
fn an_unrestricted_fs_holds_a_veto_beneath_a_directory_the_payload_cannot_write() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    let Some(env) = live_landlock(Abi::EXEC) else {
        return;
    };
    // Not the folder coreutils really live in, which would admit `env` there.
    let linkers = linkers(|_| false).into_iter().map(|l| allow(l.as_path()));
    let policy = exec_policy(kernel(linkers.chain([allow("/usr/bin"), veto("env")])));
    let commands: [(&dyn Display, bool); 2] =
        [(&"/usr/bin/true", true), (&"/usr/bin/env true", false)];
    assert_succeeds(&env, &policy, commands);
}

/// `file` made a runnable script of `interpreter`.
fn script(file: &Path, interpreter: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(file, format!("#!{}\n{body}\n", interpreter.display())).unwrap();
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// The trampoline `execve`s the real path, so the kernel hands a `#!` script
/// that path as `$0`, and the lexical idiom finds its siblings.
#[test]
fn a_confined_script_sees_its_real_path_and_its_siblings() {
    let Some(env) = live_landlock(Abi::EXEC) else {
        return;
    };
    let (_tmp, dir) = tmp();
    let at = dir.join("script");
    let body = "printf '%s\\n' \"$0\"; read -r l < \"${0%/*}/sibling\"; printf '%s\\n' \"$l\"";
    script(&at, Path::new("/bin/sh"), body);
    std::fs::write(dir.join("sibling"), "SIBLING\n").unwrap();
    let policy = SandboxProjection {
        exec: admitting([allow(&at)]),
        ..restricted(&[&dir], &[], &[])
    };
    let program = admitted(Program::file(at.clone()).unwrap());
    let out = run_admitted(&env, &policy, &program, &[]).unwrap();
    assert!(out.status.success(), "{out:?}");
    let told = format!("{}\nSIBLING\n", at.display());
    assert_eq!(String::from_utf8_lossy(&out.stdout), told);
}

/// A deny masks the launched file itself with a node `execve` refuses.
#[test]
fn a_masked_script_does_not_run() {
    let Some(env) = live_landlock(Abi::EXEC) else {
        return;
    };
    let (_tmp, dir) = tmp();
    let at = dir.join("script");
    script(&at, Path::new("/bin/sh"), "echo RAN");
    let program = admitted(Program::file(at.clone()).unwrap());
    for denied in [&[][..], &[at.as_path()]] {
        let policy = SandboxProjection {
            exec: admitting([allow(&at)]),
            ..restricted(&[&dir], &[], denied)
        };
        let ran = run_admitted(&env, &policy, &program, &[]);
        assert_eq!(ran.is_ok(), denied.is_empty(), "{ran:?}");
        assert_eq!(trampoline_refused(&ran), !denied.is_empty(), "{ran:?}");
    }
}

#[cfg(seccomp)]
fn guest_exec_available() -> bool {
    if !crate::test_helper::confinement::landlock_reaches(Abi::EXEC.level()) {
        return false;
    }
    if let Err(why) = crate::process::group::pidfd::group_signalling() {
        skip(crate::authority::sandbox::launch::kernel_floor(why));
        return false;
    }
    crate::authority::sandbox::reexec::pin_self();
    true
}

/// With no mount to hold reads, a guest's exec layer holds the fs exclusions
/// too.
#[cfg(seccomp)]
#[test]
fn a_guest_launch_refuses_what_its_exec_or_its_fs_excludes() {
    use crate::authority::sandbox::launch::guest_trampolined;
    if !guest_exec_available() {
        return;
    }
    let (_tmp, dir) = tmp();
    let [allowed, denied] = programs(&dir, ["/allowed", "/denied"]);
    let linkers = linkers(|_| false);
    let mut read = vec![dir.as_path(), Path::new("/bin/sh")];
    read.extend(linkers.iter().map(RealPath::as_path));
    let by_fs = SandboxProjection {
        exec: admitting([allow(&dir)]),
        ..restricted(&read, &[], &[Path::new(&denied)])
    };
    for policy in [exec_policy(admitting([allow(&allowed)])), by_fs] {
        let script = format!("{allowed} && echo ADMITTED; {denied}");
        let args = ["-c".into(), script.into()];
        let out = guest_trampolined(&policy, &Image::of(&sh()), &args, Ownership::Kept)
            .expect("build guest launch")
            .output()
            .expect("start guest shell");
        assert_eq!(out.stdout, b"ADMITTED\n", "{out:?}");
        assert_eq!(out.status.code(), Some(126), "{out:?}");
    }
}

#[cfg(all(seccomp, feature = "coreutils"))]
#[cfg_attr(
    ctor_without_argv,
    ignore = "a test binary serves bundled tools before main, where musl gives std no argv"
)]
#[test]
fn a_guest_launch_runs_a_bundled_tool_in_its_domain() {
    if !guest_exec_available() {
        return;
    }
    let out = crate::authority::sandbox::launch::guest_trampolined(
        &exec_policy(kernel([])),
        &Image::Tool("basename"),
        &["/path/to/result".into()],
        Ownership::Kept,
    )
    .expect("build guest launch")
    .output()
    .expect("start bundled tool with no exec allowance");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"result\n", "{out:?}");
}

/// An admission reaches the binds whose roots lie inside it, which a rule on
/// the directory itself would never meet: an alias that the envelope binds at
/// both names, and a canonical sub-bind.  `Any` reaches every bind, less the
/// exclusions inside each.
#[test]
fn an_admission_is_lowered_onto_each_bind_less_the_exclusions() {
    let Some(env) = live_landlock(Abi::EXEC) else {
        return;
    };
    let (_tmp, dir) = tmp();
    let [prog, excluded, unrelated] = programs(
        &dir,
        ["/tools/sub/prog", "/tools/sub/excluded", "/unrelated"],
    );
    let (sub, alias) = (dir.join("tools/sub"), dir.join("alias"));
    std::os::unix::fs::symlink("tools/sub", &alias).unwrap();
    let tools = || admitting([allow(dir.join("tools"))]);
    let any = kernel([
        Rule::Allow(ExecAllow::Any),
        deny(&excluded),
        deny(&unrelated),
    ]);
    let through_alias = alias.join("prog").display().to_string();
    for (exec, read, runs, excludes) in [
        (tools(), &alias, &through_alias, false),
        (tools(), &sub, &prog, false),
        (any, &sub, &prog, true),
    ] {
        let policy = SandboxProjection {
            exec,
            ..restricted(&[read], &[], &[])
        };
        assert_succeeds(&env, &policy, [(runs, true)]);
        if excludes {
            assert_succeeds(&env, &policy, [(&excluded, false)]);
        }
    }
}

/// A domain that does not *handle* `Refer` refuses every cross-directory
/// rename with `EXDEV`, which a layer about exec must not do.  Only the inode
/// shows it: `mv` turns that refusal into a copy and an unlink.
#[test]
fn a_cross_directory_rename_inside_the_write_prefix_still_works() {
    use std::os::unix::fs::MetadataExt;
    let Some(env) = live_landlock(Abi::REFER) else {
        return;
    };
    let (_tmp, dir) = tmp();
    let tree = Tree::lay(&dir, ["/a/x", "/b/"]);
    let inode = |name| std::fs::metadata(tree.path(name)).unwrap().ino();
    let before = inode("/a/x");
    let policy = exec_policy(admitting([]));
    let mv = format!("mv {} {}", tree.at("/a/x"), tree.at("/b/x"));
    assert_succeeds(&env, &policy, [(&mv, true)]);
    assert_eq!(inode("/b/x"), before, "`mv` fell back to copy-and-unlink");
}

/// `/tmp` is a confined child's own writable ground on every projection, so
/// nothing but the exec layer stops it dropping a binary there and running it.
#[test]
fn a_binary_written_to_tmp_runs_only_where_tmp_is_admitted() {
    let Some(env) = live_landlock(Abi::EXEC) else {
        return;
    };
    // `/tmp` itself, whatever `TMPDIR` says: the admit names it.
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let planted = tmp.path().join("planted").display().to_string();
    let copy = format!("cp /bin/true {planted}");
    for admits_tmp in [false, true] {
        let policy = exec_policy(admitting(admits_tmp.then(|| allow("/tmp"))));
        assert_succeeds(&env, &policy, [(&copy, true), (&planted, admits_tmp)]);
    }
}

/// The scope rides every launch, whatever the exec axis says: without it a
/// confined child signals same-uid host processes wherever the host cannot
/// build a pid namespace, as here.
#[test]
fn a_confined_child_cannot_signal_a_host_process() {
    let Some(mut env) = live_landlock(Abi::SCOPES) else {
        return;
    };
    env.host.private_pids = false;
    let mut sleeper = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let bare = kernel([Rule::Allow(ExecAllow::Any), veto("rm")]);
    for exec in [ExecProjection::Unrestricted, admitting([]), bare] {
        let [probe, term] = ["0", "TERM"].map(|signal| format!("kill -{signal} {}", sleeper.id()));
        assert_succeeds(&env, &exec_policy(exec), [(&probe, false), (&term, false)]);
    }
    assert!(
        sleeper.try_wait().unwrap().is_none(),
        "the sleeper was killed"
    );
    sleeper.kill().unwrap();
    sleeper.wait().unwrap();
}

/// The stack as a launch folds it: exec `allow`ed and `deny`ed by path beside
/// the system's command directories; `fs` as given.  The program is admitted
/// under it.
fn folded(
    exec: Option<(&[&Path], &[&Path])>,
    fs: Option<FsTable>,
    program: &Path,
) -> (SandboxProjection, Admitted) {
    use crate::authority::grant::value::{ExecTable, Target};
    let key = |p: &Path| {
        if p.is_dir() {
            Target::Dir(absolute(p))
        } else {
            Target::File(absolute(p))
        }
    };
    let exec = exec.map(|(allow, deny)| ExecTable {
        allow: ["/bin", "/usr/bin"]
            .map(Path::new)
            .iter()
            .chain(allow)
            .map(|p| key(p))
            .collect(),
        deny: deny.iter().map(|p| key(p)).collect(),
    });
    let stack = crate::test_helper::stack([crate::test_helper::layer(Grant {
        exec,
        fs,
        ..Grant::default()
    })]);
    let baseline = host_system_reads();
    let program = Program::file(program.to_path_buf()).expect("the program exists");
    let admitted = stack
        .admit(&baseline, program)
        .unwrap_or_else(|why| panic!("the stack refuses the program: {why:?}"));
    let projection = SandboxProjection::of(&stack, &baseline, Some(&admitted));
    (projection.expect("a restricted stack projects"), admitted)
}

fn reading(paths: &[&Path], deny: &[&Path]) -> FsTable {
    FsTable {
        read: paths.iter().map(absolute).collect(),
        deny: deny.iter().map(absolute).collect(),
        ..FsTable::default()
    }
}

/// An exclusion of a linker candidate, on either axis, beats the support that
/// would admit it.
#[test]
fn an_excluded_linker_candidate_is_not_admitted() {
    let Some(linker) = linkers(|_| false).into_iter().next() else {
        eprintln!("skipping: this host has no dynamic linker candidate");
        return;
    };
    let (sh, root) = (Path::new("/bin/sh"), Path::new("/"));
    for (exec_deny, fs, admits) in [
        (&[][..], None, true),
        (&[linker.as_path()], None, false),
        (&[], Some(reading(&[root], &[])), true),
        (&[], Some(reading(&[root], &[linker.as_path()])), false),
    ] {
        let (policy, _) = folded(Some((&[], exec_deny)), fs.clone(), sh);
        let ExecProjection::Restricted(rules) = &policy.exec else {
            panic!("exec is restricted");
        };
        let admitted = rules.allowed_files().any(|file| *file == linker);
        assert_eq!(admitted, admits, "{linker}: {exec_deny:?} {fs:?}");
    }
}

/// `dir/script`, whose interpreter `dir/interp` is a copy of the shell.
fn scripted(dir: &Path) -> [PathBuf; 2] {
    let paths = ["script", "interp"].map(|name| dir.join(name));
    std::fs::copy("/bin/sh", &paths[1]).expect("copy /bin/sh");
    script(&paths[0], &paths[1], "echo INTERP-RAN");
    paths
}

/// No allowance reopens an excluded interpreter, on either axis, and the hint
/// says it is an exclusion.
#[test]
fn a_script_whose_interpreter_is_excluded_fails_in_the_kernel_naming_it() {
    let Some(env) = live_landlock(Abi::EXEC) else {
        return;
    };
    let (_tmp, dir) = tmp();
    let [script, interp] = scripted(&dir);
    let fs = reading(&[&dir], &[&interp]);
    for (exec, fs) in [
        (Some((&[dir.as_path()][..], &[interp.as_path()][..])), None),
        (Some((&[dir.as_path()][..], &[][..])), Some(fs)),
    ] {
        let (policy, admitted) = folded(exec, fs, &script);
        let ran = run_admitted(&env, &policy, &admitted, &[]);
        assert!(trampoline_refused(&ran), "{exec:?}: {ran:?}");
        let hint = interpreter_hint(&policy, &interp).unwrap_or_default();
        assert!(
            hint.contains("interpreter") && hint.contains("is excluded by"),
            "{hint}"
        );
    }
}

/// A script whose interpreter lies outside the fs reads, exec omitted, finds
/// no interpreter in the envelope, and the hint names the read that shows it.
#[test]
fn a_script_whose_interpreter_is_unread_is_absent_and_the_hint_names_the_read() {
    let Some(env) = live_wrapper() else {
        return;
    };
    let ((_shown, shown), (_hidden, hidden)) = (tmp(), tmp());
    let [_, interp] = scripted(&hidden);
    let at = shown.join("run");
    script(&at, &interp, "echo INTERP-RAN");

    let (unread, admitted) = folded(None, Some(reading(&[&shown], &[])), &at);
    let ran = run_admitted(&env, &unread, &admitted, &[]);
    assert!(
        matches!(&ran, Err(Unstarted::Program(e)) if e.kind() == std::io::ErrorKind::NotFound),
        "{ran:?}"
    );
    let hint = interpreter_hint(&unread, &interp).unwrap_or_default();
    assert!(
        hint.contains("lies outside the grant's fs read set"),
        "{hint}"
    );
    assert!(hint.contains(interp.to_str().unwrap()), "{hint}");

    let (read, admitted) = folded(None, Some(reading(&[&shown, &hidden], &[])), &at);
    let out = run_admitted(&env, &read, &admitted, &[]).unwrap();
    assert_eq!(out.stdout, b"INTERP-RAN\n", "{out:?}");
    assert_eq!(interpreter_hint(&read, &interp), None);
}

#[test]
fn a_refused_exec_hint_keeps_the_interpreter_read_before_spawn() {
    let Some(env) = live_landlock(Abi::EXEC) else {
        return;
    };
    let (_tmp, dir) = tmp();
    let [at, interpreter] = scripted(&dir);
    let [other] = programs(&dir, ["/other"]);
    let exec = Some((&[at.as_path()][..], &[][..]));
    let (policy, admitted) = folded(exec, Some(reading(&[&dir], &[])), &at);
    let read = crate::authority::sandbox::interpreter_of(&admitted)
        .expect("a script names its interpreter");
    let ran = run_after(&env, &policy, &admitted, &[], || {
        script(&at, Path::new(&other), "");
    });
    assert!(trampoline_refused(&ran), "{ran:?}");
    let hint = interpreter_hint(&policy, &read).unwrap_or_default();
    assert!(hint.contains(interpreter.to_str().unwrap()), "{hint}");
    assert!(!hint.contains(&other), "{hint}");
}

/// A trusted script starts under a restricted fs whose reads name neither
/// it nor its interpreter, with exec supplied and omitted. Helpers may be
/// refused where `/usr/bin` links elsewhere: that is the folder rule.
#[test]
fn a_trusted_script_starts_through_live_supports_reads() {
    let Some(env) = live_landlock(Abi::EXEC) else {
        return;
    };
    let Some((script, _)) = system_script() else {
        eprintln!("skipping: this host has no system script");
        return;
    };
    let (_tmp, dir) = tmp();
    for exec in [Some((&[script.as_path()][..], &[][..])), None] {
        let (policy, admitted) = folded(exec, Some(reading(&[&dir], &[])), script.as_path());
        let ran = run_admitted(&env, &policy, &admitted, &["--help".into()]);
        assert!(ran.is_ok(), "{exec:?}: {ran:?}");
    }
}

/// The exec policies a descendant meets ral under, each with whether ral
/// starts: admitted by path, not admitted, its folder excluded.
fn ral_exec_policies() -> [(SandboxProjection, bool); 3] {
    let own = crate::authority::sandbox::reexec::own().expect("ral pins itself");
    let home = own.arg0().parent().expect("ral has a folder");
    let under = |rules: Option<Rule>, deny: &[&Path]| SandboxProjection {
        exec: admitting(rules),
        ..restricted(&[home], &[], deny)
    };
    [
        (under(Some(allow(own.arg0())), &[]), true),
        (under(None, &[]), false),
        (under(Some(allow(home)), &[home]), false),
    ]
}

/// ral's binary is an ordinary file: a descendant starts it only where the
/// table admits that very file, never as `/proc/self/exe`, nor a copy.
#[test]
fn a_descendant_cannot_start_ral() {
    let Some(env) = live_landlock(Abi::EXEC) else {
        return;
    };
    let own = crate::authority::sandbox::reexec::own().expect("ral pins itself");
    let beside = tempfile::tempdir_in(own.arg0().parent().unwrap()).unwrap();
    let copy = beside.path().join("ral-copy");
    std::fs::copy(own.arg0(), &copy).expect("copy ral");
    let [by_path, by_copy] = [own.arg0(), &copy].map(|ral| format!("{} --list", ral.display()));
    for (policy, starts) in ral_exec_policies() {
        assert_succeeds(
            &env,
            &policy,
            [
                (&by_path, starts),
                (&by_copy, false),
                (&"env /proc/self/exe -c true", false),
            ],
        );
    }
}

/// Under the same policies a bundled tool, run by the launcher, still runs.
#[cfg(feature = "coreutils")]
#[cfg_attr(
    ctor_without_argv,
    ignore = "a test binary serves bundled tools before main, where musl gives std no argv"
)]
#[test]
fn a_bundled_tool_runs_where_a_descendant_cannot_start_ral() {
    let Some(env) = live_landlock(Abi::EXEC) else {
        return;
    };
    let tool = admitted(Program::Tool("basename"));
    for (policy, _) in ral_exec_policies() {
        let out = run_admitted(&env, &policy, &tool, &["/x/TOOL-RAN".into()]).expect("spawn");
        assert_eq!(out.stdout, b"TOOL-RAN\n", "{out:?}");
    }
}

/// An admission holds the object at its position: neither a link in an
/// admitted folder to a file outside it, nor an admitted file whose object is
/// excluded under a hard link's name.
#[test]
fn an_admission_reaches_no_object_admitted_or_excluded_under_another_name() {
    let Some(env) = live_landlock(Abi::EXEC) else {
        return;
    };
    let (_tmp, dir) = tmp();
    let [control, outside, exact] = programs(&dir, ["/tools/control", "/outside", "/exact"]);
    let (link, linked) = (dir.join("tools/link"), dir.join("linked"));
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    std::fs::hard_link(&exact, &linked).unwrap();
    let rules = [allow(dir.join("tools")), allow(&exact), deny(&linked)];
    assert_succeeds(
        &env,
        &exec_policy(admitting(rules)),
        [
            (&control, true),
            (&link.display(), false),
            (&exact, false),
            (&linked.display(), false),
        ],
    );
}

/// An exclusion follows its object to a new name: refused where Landlock
/// judges the entry, listed for another exclusion or named exactly, and not in
/// a directory admitted whole, the declared residual.
#[test]
fn a_moved_exec_exclusion_is_refused_only_where_landlock_judges_it() {
    let Some(env) = live_landlock(Abi::EXEC) else {
        return;
    };
    let (_tmp, dir) = tmp();
    let [evil, ok] = programs(&dir, ["/t/evil", "/bin/ok"]);
    let (bin, moved) = (dir.join("bin"), dir.join("bin/x"));
    let (listed, exact) = (deny(dir.join("bin/other")), allow(&moved));
    let policies = [
        (vec![allow(&bin), listed], false),
        (vec![exact, allow(&ok)], false),
        (vec![allow(&bin)], true),
    ]
    .map(|(rules, runs)| (admitting(rules.into_iter().chain([deny(&evil)])), runs));
    std::fs::rename(&evil, &moved).unwrap();
    for (exec, runs) in policies {
        let commands: [(&dyn Display, bool); 2] = [(&ok, true), (&moved.display(), runs)];
        assert_succeeds(&env, &exec_policy(exec), commands);
    }
}

/// Refused while building, before bwrap is ever spawned: the stand-in
/// envelope would run this test binary if it were.
#[test]
fn an_exec_restricting_launch_without_landlock_spawns_nothing() {
    let host = SandboxFeatures {
        landlock: Landlock::Absent,
        ..WHOLE
    };
    let launch = wrapped(
        &on(&stand_in(), host),
        &exec_policy(admitting([])),
        &Image::of(&sh()),
        &["-c".into(), "echo RAN".into()],
        None,
        Ownership::Kept,
    );
    let Err(e) = launch else {
        panic!("a restricted exec grant needs Landlock");
    };
    assert!(e.to_string().contains("Landlock"), "{e}");
}

/// A warrant promising a ruleset is the trampoline's whole word on it, so
/// one that never arrived — at a slot the launch held but never handed
/// down — is a launch it refuses, not one it runs open.
#[test]
fn a_promised_ruleset_that_never_arrived_runs_nothing() {
    use crate::authority::sandbox::warrant::{Confinement, Warrant};
    use std::os::fd::AsFd;
    let own = crate::authority::sandbox::reexec::own().expect("ral pins itself");
    let null = std::fs::File::open("/dev/null").expect("open /dev/null");
    let mut withheld = FdPlan::default();
    let at = withheld
        .lend(null.as_fd(), crate::fact::ParcelRole::Ruleset)
        .expect("lends");
    let promise = Some(Landlocked {
        refer_root: false,
        at,
    });
    let image = Image::of(&sh());
    let args = ["-c".into(), "echo RAN".into()];
    // Run in this test's own group: nothing here may hand that group over.
    let warrant = Warrant::new(Confinement(promise), Ownership::Surrendered, &image, &args);
    let mut fds = FdPlan::default();
    let (slots, report) =
        crate::authority::sandbox::launch::issue(&warrant, &mut fds).expect("issues");
    let mut cmd = own.command();
    cmd.args(slots.argv());
    let mut evidence = crate::process::launch::setup::Evidence::new().unwrap();
    fds.install(&mut cmd, &mut evidence);
    let mut launch = crate::process::Launch::trampolined(cmd, report).with_setup_evidence(evidence);
    launch.stdin(crate::process::StdioSpec::Null);
    let ran = launch.output();
    drop(withheld);
    let Err(Unstarted::Refused(why)) = ran else {
        panic!("the program ran unconfined: {ran:?}");
    };
    assert!(why.to_string().contains(&format!("fd {at}")), "{why}");
}
