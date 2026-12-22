//! A stop's path from the key (or the closed stdout) to the top of a batch
//! run: `try` does not see it, and a `guard`'s acquisition and release are
//! shielded under it.

#![cfg(unix)]

use crate::common::{
    Output, diagnostics, fresh_tmp_path, mkfifo, ral_command, spawn_script, wait_with_timeout,
};
use ral_core::test_helper::eventually;
use std::io::{BufRead as _, Write as _};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

const SIGINT_STATUS: i32 = 130;
const SIGPIPE_STATUS: i32 = 141;

/// Run `script`, `READY` standing for a file it makes once it is where the
/// SIGINT should find it; strike ral alone, call `struck`, and return its end.
fn strike(script: &str, struck: impl FnOnce()) -> Output {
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
    unsafe { libc::kill(child.id().cast_signed(), libc::SIGINT) };
    struck();
    let out = wait_with_timeout(child, Duration::from_secs(10));
    out.unwrap_or_else(|| panic!("did not end after SIGINT: {script}"))
}

#[test]
fn sigint_is_not_caught_by_try() {
    let out = strike(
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
        // ... and one writing to an edge the first line has all but filled.
        "let big = repeat 60 !{repeat 1000 x}; !{ echo $big; touch READY; echo $big; echo $big } | sleep 60",
    ] {
        let out = strike(script, || ());
        assert_eq!(out.status, SIGINT_STATUS, "{script}: {out:?}");
    }
}

#[test]
fn sigint_runs_a_guards_cleanup_pipelines_included() {
    let out = strike(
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
        "with-temp-dir { |d| echo $d; touch READY; /bin/sleep 30 }",
        || (),
    );
    assert_eq!(out.status, SIGINT_STATUS, "{out:?}");
    let dir = Path::new(out.stdout.trim());
    assert!(dir.is_absolute() && !dir.exists(), "{out:?}");
}

/// A ral loop writing lines of its own: an external's SIGPIPE death would be
/// its own.
const WRITER: &str = "let go = { |_| echo tick; go () }; go ()";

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
    assert_eq!(line, "tick\n");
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
