//! A stop's path from the key (or the closed stdout) to the top of a batch
//! run: `try` does not see it, and a `guard`'s acquisition and release are
//! shielded under it.

#![cfg(unix)]

use crate::common::pty::PtySession;
use crate::common::{
    Output, Scratch, diagnostics, fresh_tmp_path, heeding_signals, mkfifo, ral_bin, ral_command,
    spawn_script, wait_with_timeout,
};
use ral_core::test_helper::eventually;
use std::fs::File;
use std::io::{BufRead as _, Read as _, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SIGINT_STATUS: i32 = 130;
const SIGQUIT_STATUS: i32 = 131;
const SIGPIPE_STATUS: i32 = 141;
const SIGTERM_STATUS: i32 = 143;

/// Run `script`, `READY` standing for a file it makes once it is where the
/// signal should find it; strike ral alone with it, call `struck`, and return
/// its end.
fn strike(signal: libc::c_int, script: &str, struck: impl FnOnce()) -> Output {
    let ready = fresh_tmp_path("ral_strike", "ready");
    let script = script.replace("READY", &ready.display().to_string());
    let (mut child, _file) = spawn_script("ral_strike", &[], &[], &script);
    let up = eventually(Duration::from_secs(10), || ready.exists().then_some(()));
    let _ = std::fs::remove_file(&ready);
    if up.is_none() {
        child.kill().ok();
        child.wait().ok();
        panic!("never got ready: {script}");
    }
    unsafe { libc::kill(child.id().cast_signed(), signal) };
    struck();
    let out = wait_with_timeout(child, Duration::from_secs(10));
    out.unwrap_or_else(|| panic!("did not end after signal {signal}: {script}"))
}

#[test]
fn sigint_is_not_caught_by_try() {
    let out = strike(
        libc::SIGINT,
        "try { touch READY; /bin/sleep 30 } { |e| echo caught }",
        || (),
    );
    assert_eq!(
        (out.status, out.stdout.as_str()),
        (SIGINT_STATUS, ""),
        "{out:?}"
    );
}

/// An exit of 130 is ral's own: a SIGPIPE from its edges would be a death.
#[test]
fn sigint_ends_a_pipeline_whatever_its_stages_are_blocked_in() {
    for script in [
        "/bin/echo start | sh -c ': > READY; exec sleep 60'",
        // A ral stage reading a live upstream that never writes ...
        "sleep 60 | !{ touch READY; from-line; return () }",
        // ... and one writing more than an edge holds.
        "let big = repeat $[60] !{repeat $[1000] x}; !{ touch READY; echo $big; echo $big } | sleep 60",
    ] {
        let out = strike(libc::SIGINT, script, || ());
        assert_eq!(out.status, SIGINT_STATUS, "{script}: {out:?}");
    }
}

/// The program ends well on the signal; what it wrote is unfinished all the same.
#[test]
fn a_stop_publishes_no_redirect_whose_program_exits_with_0() {
    let file = fresh_tmp_path("ral_strike", "txt");
    let path = file.display();
    let half =
        "/bin/sh -c 'trap \"exit 0\" TERM; echo half; : > READY; while :; do sleep 0.01; done'";
    for redirected in [
        format!("{half} > '{path}'"),
        format!("!{{ {half} }} > '{path}'"),
    ] {
        std::fs::write(&file, "old").unwrap();
        let out = strike(libc::SIGTERM, &redirected, || ());
        assert_eq!(out.status, SIGTERM_STATUS, "{redirected}: {out:?}");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "old",
            "{redirected}"
        );
    }
    std::fs::remove_file(file).unwrap();
}

/// The other end of a FIFO that comes not, or reads not, is no wait to outlast a stop.
#[test]
fn a_stop_ends_a_redirects_wait_on_a_fifo() {
    let fifo = fresh_tmp_path("ral_strike", "fifo");
    mkfifo(&fifo);
    let path = fifo.display();
    for script in [
        format!("touch READY; from-string < '{path}'"),
        format!("touch READY; echo hi > '{path}'"),
        format!("touch READY; !{{ let _text = from-string < '{path}' }} | cat"),
    ] {
        let out = strike(libc::SIGTERM, &script, || ());
        assert_eq!(out.status, SIGTERM_STATUS, "{script}: {out:?}");
    }
    // Both ends open, none reads.
    let mut both = std::fs::File::options();
    let _held = both.read(true).write(true).open(&fifo).unwrap();
    let script = format!(
        "let big = repeat $[60] !{{repeat $[1000] x}}; !{{ touch READY; echo $big; echo $big }} > '{path}'"
    );
    let out = strike(libc::SIGTERM, &script, || ());
    assert_eq!(out.status, SIGTERM_STATUS, "{out:?}");
    std::fs::remove_file(fifo).unwrap();
}

#[test]
fn sigint_runs_a_guards_cleanup_pipelines_included() {
    let out = strike(
        libc::SIGINT,
        "guard { () } { |_| touch READY; /bin/sleep 30 } \
         { |_ _| !{ /bin/sleep 0.1; echo done } | /bin/cat }",
        || (),
    );
    assert_eq!(
        (out.status, out.stdout.as_str()),
        (SIGINT_STATUS, "done\n"),
        "{out:?}"
    );
}

#[test]
fn sigint_during_acquisition_finishes_creation_then_releases_without_running_the_body() {
    let dir = tempfile::tempdir().unwrap();
    let (gate, made) = (dir.path().join("gate"), dir.path().join("made"));
    mkfifo(&gate);
    // Open at both ends, so that no one waits to open it.
    let mut open = std::fs::File::options()
        .read(true)
        .write(true)
        .open(&gate)
        .unwrap();
    let out = strike(
        libc::SIGINT,
        &format!(
            "guard {{ touch READY; /bin/sh -c 'read go < \"{}\"'; mkdir '{made}'; echo made; return '{made}' }} \
             {{ |_| echo body }} {{ |d _| rmdir $d; echo released }}",
            gate.display(),
            made = made.display()
        ),
        || open.write_all(b"go\n").unwrap(),
    );
    assert_eq!(
        (out.status, out.stdout.as_str()),
        (SIGINT_STATUS, "made\nreleased\n"),
        "{out:?}"
    );
    assert!(!made.exists());
}

#[test]
fn sigint_inside_with_temp_dir_removes_the_directory() {
    let out = strike(
        libc::SIGINT,
        "with-temp-dir { |d| echo $d; touch READY; /bin/sleep 30 }",
        || (),
    );
    assert_eq!(out.status, SIGINT_STATUS, "{out:?}");
    let dir = Path::new(out.stdout.trim());
    assert!(dir.is_absolute() && !dir.exists(), "{out:?}");
}

/// A root abort passes a `guard`'s shield, so its release says nothing.
#[test]
fn sigquit_leaves_no_child_behind() {
    let child = "/bin/sh -c 'echo $$ > PID; : > READY; exec /bin/sleep 30'";
    for script in [
        child.to_string(),
        format!("{child} | /bin/cat"),
        format!("let h = spawn {{ {child} }}; await $h"),
        format!("guard {{ () }} {{ |_| {child} }} {{ |_ _| echo released }}"),
    ] {
        let pid = fresh_tmp_path("ral_quit", "pid");
        let script = script.replace("PID", &pid.display().to_string());
        let out = strike(libc::SIGQUIT, &script, || ());
        let child: libc::pid_t = std::fs::read_to_string(&pid)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let _ = std::fs::remove_file(&pid);
        assert_eq!(
            (out.status, out.stdout.as_str()),
            (SIGQUIT_STATUS, ""),
            "{script}: {out:?}"
        );
        let gone = eventually(Duration::from_secs(10), || {
            (unsafe { libc::kill(child, 0) } != 0).then_some(())
        });
        assert!(gone.is_some(), "{script}: child {child} outlived ral");
    }
}

/// A ral loop writing lines of its own: an external's SIGPIPE death would be
/// its own.
const WRITER: &str = "let go = { |_| echo tick; go () }; go ()";

/// The same, by a program that has always succeeded.
const ECHOER: &str = "let go = { |_| /bin/echo tick; sleep 0.05; go () }; go ()";

/// Run `script` with stdout a pipe, read one line, close it, and return how
/// ral ended.
fn close_stdout_after_a_line(script: &str) -> Output {
    let mut child = ral_command()
        .args(["-c", script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(line.ends_with("tick\n"), "{line:?}");
    wait_with_timeout(child, Duration::from_secs(10)).expect("outlived its stdout")
}

/// Nothing is said of it, by ral or by a handler.
#[test]
fn a_closed_stdout_is_a_stop_no_try_catches() {
    let out = close_stdout_after_a_line(&format!("try {{ {WRITER} }} {{ |e| warn caught }}"));
    assert_eq!(out.status, SIGPIPE_STATUS);
    assert_eq!(diagnostics(&out.stderr), "");
}

/// A SIGPIPE death has the same status but would run no cleanup, which itself
/// stops at a write to the gone stdout.
#[test]
fn a_closed_stdout_runs_a_cleanup_up_to_its_own_write_there() {
    let out = close_stdout_after_a_line(&format!(
        "guard {{ () }} {{ |_| {WRITER} }} {{ |_ _| warn cleaned; echo more; warn unreached }}"
    ));
    assert_eq!(out.status, SIGPIPE_STATUS);
    assert_eq!(diagnostics(&out.stderr), "cleaned");
}

/// An external writes the run's output where ral cannot see it, so its failure
/// once that output has no reader is the same stop.
#[test]
fn a_closed_stdout_stops_an_externals_run_too() {
    const YES: &str = "/bin/sh -c 'echo tick; exec yes'";
    for writer in [
        YES.to_string(),
        format!("echo x | {YES}"),
        format!("echo x | {YES} 2>/dev/null"),
        // The stop takes its siblings down, as a ral stage's does.
        format!("/bin/sleep 30 | {YES}"),
        // fd 2 holds the output too.
        "!{ /bin/sh -c 'echo tick >&2; exec yes >&2' > /dev/null } 2>&1".to_string(),
        format!("let t = audit {{ {YES} }}"),
        // An audit's copy takes each line, so no program fails.
        format!("let t = audit {{ {ECHOER} }}"),
        // It exits on its own account: the stream says what happened, not the death.
        "/bin/sh -c 'trap \"\" PIPE; echo tick; while echo tick; do :; done; exit 7' 2>/dev/null"
            .to_string(),
    ] {
        let out = close_stdout_after_a_line(&format!("try {{ {writer} }} {{ |e| warn caught }}"));
        assert_eq!(
            (out.status, diagnostics(&out.stderr).as_str()),
            (SIGPIPE_STATUS, ""),
            "{writer}: {out:?}"
        );
    }
}

/// A watched worker's lines are the run's output, whoever in it writes them.
#[test]
fn a_closed_stdout_stops_a_watched_worker() {
    for body in [
        WRITER.to_string(),
        ECHOER.to_string(),
        "/bin/sh -c 'echo tick; exec yes'".to_string(),
        // The unfinished last line, which nothing in the worker is there to hear.
        "echo tick; sleep 0.5; to-string x".to_string(),
        // A program that succeeds, before a stage that never writes again.
        "echo tick; sleep 0.5; /bin/sleep 30 | /bin/echo x".to_string(),
    ] {
        for script in [
            format!("let w = watch 'w' {{ {body} }}; await $w"),
            format!("let w = watch 'w' {{ {body} }}"),
        ] {
            let out = close_stdout_after_a_line(&script);
            assert_eq!(
                (out.status, diagnostics(&out.stderr).as_str()),
                (SIGPIPE_STATUS, ""),
                "{script}: {out:?}"
            );
        }
    }
}

/// As for the run's own writes: the cleanup is unhurried, past the grace of a
/// stop, and an `exit` there is the worker's ending.
#[test]
fn a_watched_workers_cleanup_ends_as_the_runs_would() {
    let ending = fresh_tmp_path("ral_watch", "ending");
    let out = close_stdout_after_a_line(&format!(
        "let w = watch 'w' {{ guard {{ () }} {{ |_| {WRITER} }} {{ |_ _| /bin/sleep 6; exit 7 }} }}
         first-settled [$w]; echo !{{to-json !{{poll $w}}}} > {}",
        ending.display()
    ));
    let said = std::fs::read_to_string(&ending).unwrap_or_default();
    let _ = std::fs::remove_file(&ending);
    assert!(
        said.contains(r#""tag":"exited","payload":7"#),
        "{said} {out:?}"
    );
}

/// A program writing elsewhere fails on its own account, reader or none.
#[test]
fn a_closed_stdout_leaves_a_redirected_programs_failure_its_own() {
    let out = close_stdout_after_a_line(
        "echo tick; /bin/sleep 0.5; try { /bin/sh -c 'exit 3' > /dev/null } { |e| warn caught }",
    );
    assert_eq!(out.status, 0, "{out:?}");
    assert_eq!(diagnostics(&out.stderr), "caught");
}

/// The stream is asked when the program ends, not when its pipeline does.
#[test]
fn a_program_that_failed_while_its_output_was_read_keeps_its_status() {
    let mut child = ral_command()
        .args([
            "-c",
            "try { /bin/sleep 2 | /bin/sh -c 'echo tick; exit 7' } { |e| warn caught }",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reader = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    drop(reader);
    let out = wait_with_timeout(child, Duration::from_secs(10)).expect("ends with its pipeline");
    assert_eq!(out.status, 0, "{out:?}");
    assert_eq!(diagnostics(&out.stderr), "caught");
}

/// `ral -c script` in `dir` on a terminal, started by a shell that first does `before` and then
/// redirects by `after`, once it has made `READY`.
fn under_sh(dir: &Scratch, before: &str, after: &str, script: &str) -> PtySession {
    let mut sh = Command::new("/bin/sh");
    let exec = format!("{before}exec \"$0\" -c \"$1\" {after}");
    heeding_signals(sh.args(["-c", &exec]).arg(ral_bin()).arg(script))
        .env("PATH", "/usr/bin:/bin")
        .current_dir(&dir.0);
    let mut session = PtySession::spawn_command(sh);
    let ready = dir.join("READY");
    let up = session.poll_until(Duration::from_secs(10), |_| ready.exists());
    assert!(up, "never ready: {}", session.text());
    session
}

#[test]
fn a_script_leaves_ignored_what_its_parent_ignored() {
    const GATE: &str = ": > READY; while [ ! -e GATE ]; do /bin/sleep 0.01; done";
    // `None`: the key, which reaches a pipeline's group, whose anchor hears it whatever it
    // inherited. The last sleep leaves a strike, were there one, the time to tell.
    for (name, signal) in [
        ("HUP", Some(libc::SIGHUP)),
        ("INT", Some(libc::SIGINT)),
        ("QUIT", Some(libc::SIGQUIT)),
        ("TERM", Some(libc::SIGTERM)),
        ("INT", None),
    ] {
        let dir = Scratch::new("ral_ignored");
        let script = match signal {
            Some(_) => format!("/bin/sh -c '{GATE}'; /bin/sh -c 'kill -{name} $$; echo child'"),
            None => format!("/bin/sh -c '{GATE}; /bin/sleep 0.2; echo child' | /bin/cat"),
        };
        let script = format!("{script}; echo spared");
        let mut session = under_sh(&dir, &format!("trap '' {name}; "), "", &script);
        if let Some(signal) = signal {
            session.signal(signal);
        } else {
            session.send([3]);
            session.wait_for_taken_keys(Duration::from_secs(10));
        }
        std::fs::write(dir.join("GATE"), "").unwrap();
        let status = session.wait_for_exit(Duration::from_secs(10));
        let text = session.finish();
        assert!(status.success(), "{name}: {status}: {text}");
        assert!(
            text.contains("child") && text.contains("spared"),
            "{name}: {text}"
        );
    }
}

#[test]
fn an_early_ctrl_c_ends_the_script() {
    for delay in (0..=60).step_by(2) {
        let mark = fresh_tmp_path("ral_early", "mark");
        let script = format!("/bin/sleep 5; touch '{}'", mark.display());
        let (child, _file) = spawn_script("ral_early", &[], &[], &script);
        std::thread::sleep(Duration::from_millis(delay));
        unsafe { libc::kill(child.id().cast_signed(), libc::SIGINT) };
        let out = wait_with_timeout(child, Duration::from_secs(20)).expect("ral hung");
        assert!(!mark.exists(), "after {delay} ms: {out:?}");
    }
}

/// `script`, run with `fd` a pipe that is full and unread, held open by the handle returned,
/// which never blocks. Stderr is filled once ready, for a debug build's boot writes there.
fn stalled(dir: &Scratch, fd: i32, script: &str) -> (PtySession, File) {
    mkfifo(&dir.join("full"));
    let mut both = File::options();
    both.read(true).write(true).custom_flags(libc::O_NONBLOCK);
    let pipe = both.open(dir.join("full")).unwrap();
    let fill = || {
        for chunk in [&[0; 4096][..], &[0]] {
            while (&pipe).write(chunk).is_ok() {}
        }
    };
    if fd == 1 {
        fill();
    }
    let session = under_sh(dir, "", &format!("{fd}>full"), script);
    if fd == 2 {
        fill();
    }
    (session, pipe)
}

const SLEEPER: &str = "/bin/sh -c ': > READY; exec /bin/sleep 30'";

#[test]
fn one_signal_ends_a_script_whose_readers_have_stalled() {
    const WATCHED: &str = "let w = watch 'w' { echo worker }";
    let echoing = format!("{WATCHED}; touch READY; echo main");
    let lent = format!("{WATCHED}; {SLEEPER}");
    // `None`: the key reaches the program alone, and ral learns of it by the death.
    for (signal, fd, script, status) in [
        (Some(libc::SIGINT), 2, SLEEPER, 130),
        (Some(libc::SIGINT), 1, &echoing, 130),
        (Some(libc::SIGTERM), 2, SLEEPER, 143),
        (Some(libc::SIGTERM), 1, &echoing, 143),
        (None, 2, SLEEPER, 130),
        (None, 1, &lent, 130),
    ] {
        let dir = Scratch::new("ral_stalled");
        let (mut session, _pipe) = stalled(&dir, fd, script);
        if let Some(signal) = signal {
            session.signal(signal);
        } else {
            session.send([3]);
        }
        let ended = session.wait_for_exit(Duration::from_secs(5));
        assert_eq!(ended.code(), Some(status), "{signal:?}, fd {fd}");
    }
    // A reader that is slow, not gone, gets the last words.
    let dir = Scratch::new("ral_stalled");
    let (mut session, mut pipe) = stalled(&dir, 2, SLEEPER);
    session.signal(libc::SIGTERM);
    let (mut read, deadline) = (Vec::new(), Instant::now() + Duration::from_secs(30));
    while !read.windows(10).any(|word| word == b"terminated") {
        assert!(Instant::now() < deadline, "never told");
        std::thread::sleep(Duration::from_millis(100));
        let mut piece = [0; 4096];
        let n = pipe.read(&mut piece).unwrap_or(0);
        read.extend_from_slice(&piece[..n]);
    }
    let ended = session.wait_for_exit(Duration::from_secs(5));
    assert_eq!(ended.code(), Some(143));
}

/// Two signals at once count as one, so they are sent apart; 4 s is under the cleanup's 5 s grace.
#[test]
fn the_third_signal_ends_a_script_at_once() {
    let dir = Scratch::new("ral_third");
    // The cleanup's program has the terminal, so the exit hangs it up.
    let script = format!("guard {{ () }} {{ |_| () }} {{ |_ _| {SLEEPER} }}");
    let mut session = under_sh(&dir, "", "", &script);
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut ended = None;
    while ended.is_none() && Instant::now() < deadline {
        session.signal(libc::SIGTERM);
        std::thread::sleep(Duration::from_millis(50));
        ended = session.child.try_wait().unwrap();
    }
    assert_eq!(ended.and_then(|status| status.code()), Some(143));
}
