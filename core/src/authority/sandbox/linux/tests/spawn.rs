use super::*;
use crate::environ::EnvVars;
use crate::process::{
    CancelCause, Group, Placement, Scope, SessionScope, Signal, Spawned, StdioSpec, WaitOutcome,
};
use std::io::{BufRead, BufReader, Read};
use std::os::fd::AsFd;
use std::time::Duration;

/// An absent exclusion neither stops the launch nor makes the name it forbids
/// on the host, whichever bind it lies beneath.
#[test]
fn building_a_wrapper_never_creates_a_denied_name_on_the_host() {
    let Some(env) = live_wrapper() else {
        return;
    };
    let (_tmp, dir) = tmp();
    let denied = dir.join("absent");
    let mkdir = format!("mkdir '{}' || echo REFUSED", denied.display());
    for (policy, script) in [
        (restricted(&[], &[&dir], &[&denied]), "echo REFUSED"),
        (restricted(&[&dir], &[], &[&denied]), &mkdir),
    ] {
        let (stdout, stderr) = confined(&env, &policy, script);
        assert!(emitted(&stdout, "REFUSED"), "{stdout}{stderr}");
        assert!(!denied.exists(), "the denied name was created on the host");
    }
}

#[test]
fn a_denied_path_refuses_every_access_while_the_body_still_runs() {
    let Some(env) = live_wrapper() else {
        return;
    };
    let (_tmp, dir) = tmp();
    let tree = crate::test_helper::Tree::lay(&dir, ["/key", "/git/config", "/readme"]);
    for file in ["/key", "/git/config", "/readme"] {
        std::fs::write(tree.path(file), format!("BYTES-OF-{file}\n")).unwrap();
    }
    let policy = deny_within(&dir, &[&tree.path("/key"), &tree.path("/git")]);
    // The child may make the scratch tmpfs writable; that write is not the host's.
    let script = format!(
        "cd '{}'; cat key git/config readme\n\
         echo pwned > key || echo KEY-REFUSED\n\
         touch git/planted || echo GIT-REFUSED\n\
         chmod 700 git; touch git/planted\n",
        dir.display()
    );
    let (stdout, stderr) = confined(&env, &policy, &script);
    let lines: Vec<_> = stdout.lines().collect();
    let want = ["READY", "BYTES-OF-/readme", "KEY-REFUSED", "GIT-REFUSED"];
    assert_eq!(lines, want, "{stderr}");
    assert_eq!(
        std::fs::read_to_string(tree.path("/key")).unwrap(),
        "BYTES-OF-/key\n"
    );
    assert!(!tree.path("/git/planted").exists());
}

/// A linked command runs through the read that shows its real path; where no
/// read shows it, the image is absent inside.
#[test]
fn a_linked_image_runs_through_the_read_that_shows_its_real_path() {
    use std::os::unix::fs::symlink;
    let Some(env) = live_wrapper() else {
        return;
    };
    let ((_tmp, dir), (_elsewhere, elsewhere)) = (tmp(), tmp());
    let (real, tool) = (dir.join("real"), dir.join("real/tool"));
    std::fs::create_dir(&real).unwrap();
    crate::test_helper::plant_program(&tool, "#!/bin/sh\necho READY\n");
    symlink(&real, dir.join("link")).unwrap();
    let tool = admitted(Program::file(dir.join("link/tool")).expect("the tool exists"));
    let shown = run_admitted(&env, &restricted(&[&real], &[], &[]), &tool, &[]).unwrap();
    assert_eq!(shown.stdout, b"READY\n", "{shown:?}");
    let ran = run_admitted(&env, &restricted(&[&elsewhere], &[], &[]), &tool, &[]);
    assert!(matches!(ran, Err(Unstarted::Program(_))), "{ran:?}");
}

/// The handles are opened when the launch is built, so a prefix swapped
/// for a symlink before the spawn still shows what the grant named.
#[test]
fn a_prefix_swapped_for_a_symlink_after_the_open_shows_what_was_opened() {
    let Some(env) = live_wrapper() else {
        return;
    };
    let (_tmp, dir) = tmp();
    let (data, elsewhere) = (dir.join("data"), dir.join("elsewhere"));
    for (at, bytes) in [(&data, "ORIGINAL"), (&elsewhere, "SWAPPED")] {
        std::fs::create_dir(at).unwrap();
        std::fs::write(at.join("f"), bytes).unwrap();
    }
    let script = format!("cat '{}'", data.join("f").display());
    let policy = restricted(&[&data], &[], &[]);
    let out = run_after(&env, &policy, &sh(), &sh_args(&script), || {
        std::fs::rename(&data, dir.join("moved")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &data).unwrap();
    })
    .expect("spawn bwrap");
    assert_eq!(out.stdout, b"ORIGINAL", "{out:?}");
}

/// A destination is still a name bwrap resolves inside: one the host
/// turned into a symlink after the open kills the launch, never moves
/// the mount.
#[test]
fn a_destination_turned_into_a_symlink_after_the_open_runs_nothing() {
    let Some(env) = live_wrapper() else {
        return;
    };
    let (_tmp, outer) = tmp();
    let inner = outer.join("inner");
    std::fs::create_dir(&inner).unwrap();
    let policy = restricted(&[&outer], &[&inner], &[]);
    let ran = run_after(&env, &policy, &sh(), &sh_args("echo READY"), || {
        std::fs::rename(&inner, outer.join("moved")).unwrap();
        std::os::unix::fs::symlink("moved", &inner).unwrap();
    });
    assert!(matches!(ran, Err(Unstarted::Refused(_))), "{ran:?}");
}

/// Force the fallback even when `--dev` is available.
#[test]
fn the_by_hand_dev_serves_a_confined_body() {
    let Some(mut env) = live_wrapper() else {
        return;
    };
    env.host.virtual_dev = false;
    let (_tmp, dir) = tmp();
    let script = "echo x > /dev/null && head -c 1 /dev/urandom > /dev/null \
                  && : > /dev/shm/probe && echo SERVED";
    let (stdout, stderr) = confined(&env, &deny_within(&dir, &[]), script);
    assert!(emitted(&stdout, "SERVED"), "{stdout}{stderr}");
}

/// A host terminal: both ends held open, and the slave's name.
struct HostPty {
    _master: std::os::fd::OwnedFd,
    slave: std::os::fd::OwnedFd,
    name: String,
}

impl HostPty {
    fn open() -> Self {
        use std::os::fd::{FromRawFd, OwnedFd};
        let (mut master, mut slave) = (-1, -1);
        let mut name = [0; 128];
        // SAFETY: outputs and the terminal-name buffer are writable.
        assert_eq!(
            unsafe {
                libc::openpty(
                    &raw mut master,
                    &raw mut slave,
                    name.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                )
            },
            0,
            "host openpty: {}",
            std::io::Error::last_os_error()
        );
        // SAFETY: openpty returned two fresh descriptors and a terminated name.
        unsafe {
            Self {
                _master: OwnedFd::from_raw_fd(master),
                slave: OwnedFd::from_raw_fd(slave),
                name: std::ffi::CStr::from_ptr(name.as_ptr())
                    .to_str()
                    .unwrap()
                    .to_owned(),
            }
        }
    }
}

/// A selected owned tty must still be visible to bwrap's console discovery,
/// even when the test runner's own stdout is a pipe or a file.
#[test]
fn an_owned_stdout_terminal_remains_the_wrappers_console() {
    use crate::process::{StdioSpec, WaitOutcome};
    pin_bwrap();
    let env = match Wrapper::of_process(&FsProjection::Unrestricted) {
        Ok(env) => env,
        Err(why) => {
            skip(why.to_string());
            return;
        }
    };
    let dir = tempfile::tempdir().unwrap();
    let policy = deny_within(dir.path(), &[]);
    let script = if env.host.virtual_dev {
        "test -t 1 && test /proc/self/fd/1 -ef /dev/console"
    } else {
        "test -t 1"
    };
    let mut launch = wrapped(
        &env,
        &policy,
        &ProgramImage::of(&sh()),
        &["-c".into(), script.into()],
        None,
        Ownership::Kept,
        environment(),
    )
    .expect("build a tty launch");
    let terminal = HostPty::open();
    launch
        .launch_mut()
        .stdin(StdioSpec::Null)
        .stdout(StdioSpec::from_owned(terminal.slave.try_clone().unwrap()))
        .stderr(StdioSpec::Null);
    let spawned = launch
        .spawn(&crate::process::SessionScope::default().child())
        .expect("spawn with owned tty stdout");
    let (tx, rx) = std::sync::mpsc::channel();
    let watch = spawned.child.into_watch(tx, std::convert::identity);
    let outcome = rx.recv_timeout(std::time::Duration::from_secs(5));
    if outcome.is_err() {
        if let Some(payload) = spawned.group.wrapped_payload() {
            payload.kill();
        }
        watch.kill();
    }
    watch.reap().expect("reap tty launch");
    assert_eq!(outcome, Ok(WaitOutcome::Exited(0)));
}

/// By hand no host terminal is reachable by name, whether open at render or
/// opened after it, and none can be allocated; the terminal the payload
/// inherits, the late one, still works.
#[test]
fn the_by_hand_dev_reaches_no_host_terminal() {
    use crate::test_helper::confinement::{Output, denied, probe};
    let proof = crate::require_confinement!();
    let early = HostPty::open();
    let dir = tempfile::tempdir().unwrap();
    let policy = deny_within(dir.path(), &[]);
    pin_bwrap();
    let mut env =
        Wrapper::of_process(&FsProjection::Unrestricted).expect("confinement requires bwrap");
    env.host.virtual_dev = false;
    let invoke = |args: &dyn Fn(&str) -> Vec<String>| -> Output {
        let program = admitted(Program::file(std::env::current_exe().unwrap()).unwrap());
        // The launch asks the probe about a terminal that is opened after it is built.
        let mut told = environment();
        let late = HostPty::open();
        let args = args(&late.name);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        told.push(("RAL_TEST_PROBE".into(), probe::request(&args).into()));
        let image = ProgramImage::of(&program);
        let mut launch = wrapped(&env, &policy, &image, &[], None, Ownership::Kept, told).unwrap();
        let stdin = StdioSpec::from_owned(late.slave.try_clone().unwrap());
        launch.launch_mut().stdin(stdin);
        launch.output().unwrap().into()
    };
    let control = invoke(&|_| vec!["tty".into()]);
    for named in [
        invoke(&|_| vec!["pty".into(), early.name.clone()]),
        invoke(&|late| vec!["pty".into(), late.into()]),
    ] {
        denied(&proof, &control, &named, "ok");
        assert!(
            named.stderr.contains("No such file or directory"),
            "{named:?}"
        );
    }
    denied(&proof, &control, &invoke(&|_| vec!["pty".into()]), "ok");
}

/// What the payload sees of itself on every projection: its own `/proc/self`,
/// a pid table and a cgroup tree that are its envelope's where the host builds
/// the namespace, a cpu count, and under a restricted fs no host interface.
#[test]
fn the_envelope_shows_a_payload_its_own_processes_and_cgroup() {
    use std::os::unix::fs::MetadataExt;
    let Some(env) = live_wrapper() else {
        return;
    };
    let (_tmp, dir) = tmp();
    let sh_image = std::fs::canonicalize("/bin/sh").unwrap();
    // `read` is a builtin, so `/proc/self` is the shell's; `cat`'s would be its own.
    let script = format!(
        "ls /sys/class/net >/dev/null 2>&1 && echo NET-VISIBLE\n\
         [ -d /proc/{me} ] && echo HOST-PID-VISIBLE\n\
         read pid _ < /proc/self/stat; [ $pid = $$ ] && echo OWN-PROC\n\
         echo EXE=$(readlink /proc/$$/exe)\n\
         echo SELF=$$\n\
         echo PIDS=$(ls /proc | grep -c '^[0-9]')\n\
         echo INIT=$(tr '\\0' ' ' < /proc/1/cmdline)\n\
         echo NPROC=$(nproc)\n\
         echo CGROUP=$(cat /proc/self/cgroup)\n\
         echo TREE=$(stat -c %i /sys/fs/cgroup)\n",
        me = std::process::id(),
    );
    for (policy, confines_fs) in [(unrestricted(), false), (deny_within(&dir, &[]), true)] {
        let (stdout, _) = confined(&env, &policy, &script);
        let field = |key| field(&stdout, key).unwrap_or_else(|| panic!("{key}: {stdout}"));
        let number = |key| {
            field(key)
                .parse::<u64>()
                .unwrap_or_else(|e| panic!("{key} {e}: {stdout}"))
        };
        let base = |path| std::path::Path::new(path).file_name();
        assert!(
            !(confines_fs && emitted(&stdout, "NET-VISIBLE")),
            "{stdout}"
        );
        assert!(emitted(&stdout, "OWN-PROC"), "{stdout}");
        // By name: the path is whichever mount the exec went through.
        assert_eq!(base(field("EXE=")), sh_image.file_name(), "{stdout}");
        assert!(number("NPROC=") > 0, "{stdout}");

        let own_pids = env.host.private_pids;
        assert_eq!(emitted(&stdout, "HOST-PID-VISIBLE"), !own_pids, "{stdout}");
        if own_pids {
            assert!(number("PIDS=") <= 16 && number("SELF=") < 64, "{stdout}");
            let init = field("INIT=").split_whitespace().next().unwrap();
            assert_eq!(base(init), Some("bwrap".as_ref()), "{stdout}");
        }
        let Some(own) = own_cgroup() else {
            continue;
        };
        let tree = if env.host.private_cgroup {
            assert_eq!(field("CGROUP="), "0::/", "{stdout}");
            format!("{CGROUP}{own}")
        } else {
            CGROUP.to_owned()
        };
        assert_eq!(
            number("TREE="),
            std::fs::metadata(&tree).unwrap().ino(),
            "{stdout}"
        );
    }
}

/// `program` confined under `unrestricted()` through the path a real command
/// takes, its streams as `streams` sets them.
fn spawned(
    program: &Admitted,
    args: &[String],
    scope: &Scope,
    streams: impl FnOnce(&mut crate::process::Launch),
) -> Spawned<Group> {
    let args: Vec<_> = args.iter().map(|arg| arg.as_str().into()).collect();
    let (cwd, env) = (crate::test_helper::process_cwd(), EnvVars::new());
    let env = env.for_child(&cwd, &crate::authority::policy::GrantStack::root());
    let mut launch = crate::authority::sandbox::Confinement::Projected(Box::new(unrestricted()))
        .launch(&ProgramImage::of(program), &args, Ownership::Kept, &env)
        .expect("build confined launch");
    launch.launch_mut().stdin(StdioSpec::Null);
    streams(launch.launch_mut());
    let spawned = launch.spawn(Placement::Inherit, scope).expect("spawn");
    assert!(
        spawned.group.wrapped_payload().is_some(),
        "a kept launch is wrapped"
    );
    spawned
}

/// `spawned`, waited for as a command in a shell whose scope is `scope`.
fn waited(spawned: Spawned<Group>, scope: &Scope) -> (WaitOutcome, Option<CancelCause>) {
    let mut shell = crate::test_helper::core_shell();
    shell.control_mut().scope = scope.clone();
    crate::shell::exec::pipeline::lone_end(spawned, &shell)
}

fn signaled(signal: i32) -> WaitOutcome {
    WaitOutcome::Signaled(Signal::new(signal))
}

/// The grace signal reaches the payload group, not bwrap's monitor: the trap
/// runs, and its own exit is what is reported.
#[test]
fn a_confined_payload_gets_its_grace_signal_not_the_monitors() {
    if live_wrapper().is_none() {
        return;
    }
    let (says, stdout) = crate::process::cloexec_pipe().unwrap();
    let scope = SessionScope::default().child();
    // `wait` hears a signal however early; a foreground `sleep` may miss it.
    let script = "trap 'echo GRACE; exit 0' TERM; sleep 30 & echo READY; wait";
    let spawned = spawned(&sh(), &sh_args(script), &scope, |launch| {
        launch.stdout(StdioSpec::from_owned(stdout));
    });
    let mut says = BufReader::new(says).lines();
    assert_eq!(says.next().unwrap().unwrap(), "READY");
    scope.cancel(CancelCause::Cancelled);
    let ended = waited(spawned, &scope);
    assert_eq!(
        ended,
        (WaitOutcome::Exited(0), Some(CancelCause::Cancelled))
    );
    assert_eq!(says.next().unwrap().unwrap(), "GRACE");
}

#[cfg(seccomp)]
#[test]
fn a_kept_guest_launch_lands_on_its_own_group_and_its_program_hears_term() {
    use crate::authority::sandbox::launch::{guest_trampolined, kernel_floor};
    use crate::process::Pgid;
    if let Err(why) = crate::process::group::pidfd::group_signalling() {
        skip(kernel_floor(why));
        return;
    }
    crate::authority::sandbox::reexec::pin_self();
    let (says, stdout) = crate::process::cloexec_pipe().unwrap();
    let (stdin, _held) = crate::process::cloexec_pipe().unwrap();
    let script = "trap 'echo GRACE; kill -USR1 $$' TERM; echo READY; read -r line";
    let args = sh_args(script).map(Into::into);
    let mut launch = guest_trampolined(
        &unrestricted(),
        &ProgramImage::of(&sh()),
        &args,
        Ownership::Kept,
        environment(),
    )
    .expect("build guest launch");
    (launch.launch_mut())
        .stdin(StdioSpec::from_owned(stdin))
        .stdout(StdioSpec::from_owned(stdout));
    let scope = SessionScope::default().child();
    let Spawned { child, group, .. } = launch.spawn(&scope).unwrap();
    let pid = Pgid::of_child(child.id()).as_pid();
    assert_eq!(
        rustix::process::getpgid(Some(pid)),
        Ok(pid),
        "it leads its own group"
    );
    let payload = group
        .wrapped_payload()
        .expect("a kept guest launch is wrapped");
    let mut says = BufReader::new(says).lines();
    assert_eq!(says.next().unwrap().unwrap(), "READY");
    payload.signal(Signal::new(libc::SIGTERM));
    assert_eq!(says.next().unwrap().unwrap(), "GRACE");
    assert_eq!(reaped(child), signaled(libc::SIGUSR1));
}

/// The end the reaper reports, as every waiter sees it.
fn reaped(child: crate::process::ChildHandle) -> WaitOutcome {
    let (tx, rx) = std::sync::mpsc::channel();
    let watch = child.into_watch(tx, std::convert::identity);
    let outcome = rx.recv_timeout(Duration::from_secs(10));
    if outcome.is_err() {
        watch.kill();
    }
    watch.reap().expect("reap the envelope");
    outcome.expect("the envelope ends")
}

/// The group is handed over before the spawn returns, so an abort at once
/// ends the payload.  A fork elsewhere in ral, taken while the parent still
/// holds the report's writer, keeps a copy of it; open when bwrap is reaped,
/// it never writes, and the supervisor's death still reads as its signal.
/// The strays are few and short-lived, and hold no other test's pipes.
#[test]
fn a_stray_writer_cannot_hide_a_supervisors_death() {
    crate::isolated!(a_stray_writer_cannot_hide_a_supervisors_death, || {
        use crate::process::{Forked, fork, reap};
        use std::sync::mpsc::{RecvTimeoutError, channel};
        if live_wrapper().is_none() {
            return;
        }
        let scope = SessionScope::default().child();
        let (stop, stopped) = channel::<()>();
        let (outcome, _) = std::thread::scope(|threads| {
            threads.spawn(move || {
                let mut strays = Vec::new();
                while strays.len() < 200
                    && matches!(
                        stopped.recv_timeout(Duration::from_millis(2)),
                        Err(RecvTimeoutError::Timeout)
                    )
                {
                    // SAFETY: only `usleep` and `_exit` run in the child.
                    match unsafe { fork() }.expect("fork a stray") {
                        Forked::Child => unsafe {
                            libc::usleep(300_000);
                            libc::_exit(0)
                        },
                        Forked::Parent(pid) => strays.push(pid),
                    }
                }
                let _ = stopped.recv();
                for pid in strays {
                    // Unreaped, so its id is still its own.
                    rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
                    reap(pid).expect("reap a stray");
                }
            });
            let spawned = spawned(&sh(), &sh_args("sleep 30"), &scope, |_| ());
            scope.cancel(CancelCause::Aborted);
            let ended = waited(spawned, &scope);
            drop(stop);
            ended
        });
        assert_eq!(outcome, signaled(libc::SIGKILL));
    });
}

/// A host program, and where the host can serve one, a bundled `env` that
/// execs it in place: each with the arguments that make it `sh -c`.
fn shells() -> Vec<(Admitted, Vec<String>)> {
    vec![
        (sh(), vec!["-c".into()]),
        #[cfg(all(feature = "coreutils", not(ctor_without_argv)))]
        (
            admitted(Program::Tool("env")),
            vec!["/bin/sh".into(), "-c".into()],
        ),
    ]
}

/// A program's end is reported as its supervisor saw it: a signal death and an
/// exit of `128 + n` stay apart, for a tool that execs another program too.
#[test]
fn a_confined_programs_end_is_reported_as_it_was() {
    if live_wrapper().is_none() {
        return;
    }
    let scope = SessionScope::default().child();
    for (program, prefix) in shells() {
        for (script, end) in [
            ("kill -SEGV $$", signaled(libc::SIGSEGV)),
            ("exit 139", WaitOutcome::Exited(139)),
        ] {
            let args = [&prefix[..], &[script.into()]].concat();
            let spawned = spawned(&program, &args, &scope, |_| ());
            assert_eq!(reaped(spawned.child), end, "{program:?}: {script}");
        }
    }
}

/// Whether every other end of `pipe` closes in time.
fn hangs_up(pipe: impl AsFd) -> bool {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let mut fds = [PollFd::new(&pipe, PollFlags::empty())];
    let timeout = Timespec {
        tv_sec: 5,
        tv_nsec: 0,
    };
    poll(&mut fds, Some(&timeout)).expect("poll a pipe") == 1
}

/// A program that closes its streams releases them at once, not when its
/// supervisor or bwrap finishes waiting: it then waits for an out-of-band
/// word before it exits.
#[test]
fn a_confined_program_releases_its_streams_before_it_exits() {
    let Some(env) = live_wrapper() else {
        return;
    };
    let mut shared = env.clone();
    shared.host.private_pids = false;
    let (_tmp, dir) = tmp();
    let ack = dir.join("ack");
    let (fifo, mode) = (rustix::fs::FileType::Fifo, rustix::fs::Mode::RWXU);
    rustix::fs::mknodat(rustix::fs::CWD, &ack, fifo, mode, 0).unwrap();
    // Open both ways, so neither side waits for the other to open it.
    let mut cue = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&ack)
        .unwrap();
    let script = format!(
        "printf OUT; printf ERR >&2; exec 0<&- 1>&- 2>&-; read _ < '{}'; exit 139",
        ack.display()
    );
    for (program, prefix) in shells() {
        for (env, open_files) in [
            (&env, None),
            (&env, Some(64)),
            (&shared, None),
            (&shared, Some(64)),
        ] {
            let args = [&prefix[..], std::slice::from_ref(&script)].concat();
            let args: Vec<_> = args.iter().map(|arg| arg.as_str().into()).collect();
            let image = ProgramImage::of(&program);
            let mut launch = wrapped(
                env,
                &unrestricted(),
                &image,
                &args,
                None,
                Ownership::Kept,
                environment(),
            )
            .unwrap();
            let (input, stdin) = crate::process::cloexec_pipe().unwrap();
            let (mut stdout, output) = crate::process::cloexec_pipe().unwrap();
            let (mut stderr, error) = crate::process::cloexec_pipe().unwrap();
            launch
                .launch_mut()
                .limit_session(crate::process::ChildLimits {
                    open_files,
                    ..Default::default()
                });
            (launch.launch_mut())
                .stdin(StdioSpec::from_owned(input))
                .stdout(StdioSpec::from_owned(output))
                .stderr(StdioSpec::from_owned(error));
            let scope = SessionScope::default().child();
            let spawned = launch.spawn(&scope).expect("spawn");
            let released = [hangs_up(&stdin), hangs_up(&stdout), hangs_up(&stderr)];
            std::io::Write::write_all(&mut cue, b"\n").unwrap();
            assert_eq!(reaped(spawned.child), WaitOutcome::Exited(139));
            assert_eq!(released, [true; 3], "{program:?}: stdin, stdout, stderr");
            let mut said = String::new();
            stdout.read_to_string(&mut said).unwrap();
            stderr.read_to_string(&mut said).unwrap();
            assert_eq!(said, "OUTERR");
        }
    }
}
