//! What a batch run leaves behind: a halt, a `cancel` or a failed sibling
//! takes a worker's whole external tree down, and a returning script waits for
//! its loose workers.

#![cfg(unix)]

use crate::common::{Output, diagnostics, executable, mkfifo, ral, ral_bin, run_with_timeout};
use ral_core::test_helper::eventually;
use std::process::Command;
use std::time::{Duration, Instant};

/// The cleanup grace a cancelled worker is drained within.
const GRACE: Duration = Duration::from_secs(5);

/// Is `pid` still a process?  An orphan is init's child, so no zombie answers.
fn alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Run `script`, `TREE` standing for a command and `GATE` for a pipe that a
/// reader finds at its end once the tree is up.  The tree is the `sh` program
/// `body`, `BLOCK` in it being a pipe no one writes, which must publish its
/// pids with `up <pid>…` and then block.  Assert that ral exits with 0 inside
/// the grace and leaves none of those pids; return its stdout.
fn nothing_survives(body: &str, script: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name).display().to_string();
    mkfifo(&dir.path().join("gate"));
    mkfifo(&dir.path().join("block"));
    executable(
        &dir.path().join("tree"),
        &format!(
            "#!/bin/sh\nup() {{ echo \"$@\" > {}; : > {}; }}\n{}\n",
            at("pids"),
            at("gate"),
            body.replace("BLOCK", &at("block")),
        ),
    );
    let script = script
        .replace("TREE", &at("tree"))
        .replace("GATE", &at("gate"));
    let started = Instant::now();
    let out = run_with_timeout("ral_worker", &[], &script, Duration::from_secs(30));
    let elapsed = started.elapsed();
    let pids: Vec<i32> = std::fs::read_to_string(dir.path().join("pids"))
        .unwrap_or_default()
        .split_whitespace()
        .map(|pid| pid.parse().unwrap())
        .collect();
    // The drain ends before ral does; the margin is a loaded machine's.
    let gone = eventually(Duration::from_secs(2), || {
        (!pids.iter().any(|&pid| alive(pid))).then_some(())
    });
    for &pid in pids.iter().filter(|&&pid| alive(pid)) {
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
    let out = out.unwrap_or_else(|| panic!("ral hung: {script}"));
    assert!(!pids.is_empty(), "the tree never came up: {out:?}");
    assert!(
        gone.is_some(),
        "ral left some of {pids:?} running: {script}"
    );
    assert_eq!(out.status, 0, "{script}: {out:?}");
    assert!(
        elapsed < GRACE + Duration::from_secs(1),
        "took {elapsed:?}: {script}"
    );
    out.stdout
}

const SLEEPING: &str = "sleep 300 & up $$ $!; wait";

/// `cancel` takes the entry out of the registry at once, so then only the
/// worker's thread still attests to a child being killed.
#[test]
fn a_halt_a_cancel_and_a_gathers_exit_reap_a_workers_external_tree() {
    for end in ["exit 0", "cancel $job"] {
        nothing_survives(
            SLEEPING,
            &format!("let job = watch \"t\" {{ TREE; return () }}\ncat GATE\n{end}"),
        );
    }
    nothing_survives(
        SLEEPING,
        "gather { let h = spawn \"slow\" { TREE }; cat GATE; cancel $h; return () }",
    );
}

/// `par` raises the first failure in time, not in input order, and its
/// sibling's tree is gone by then.
#[test]
fn par_raises_the_first_failure_at_once_with_its_siblings_reaped() {
    let stdout = nothing_survives(
        SLEEPING,
        "try { par { |x| if $[$x == 1] { cat GATE; fail x } else { TREE; return () } } [0, 1] 2 } \
         { |_| echo caught; return [] }",
    );
    assert_eq!(stdout, "caught\n");
}

/// A stage's own kill addresses its pid, so its group must be signalled too,
/// and killed when the grace expires under whatever ignores that.
#[test]
fn a_cancelled_pipeline_stage_leaves_no_process_that_ignores_sigterm() {
    for body in [
        SLEEPING,
        // `read` is a builtin: `sh` itself ignores the signal and blocks.
        "trap '' TERM; up $$; read x < BLOCK",
        "trap '' TERM; sh -c 'read x < BLOCK' & trap - TERM; up $$ $!; wait",
    ] {
        nothing_survives(
            body,
            "let job = watch \"t\" { TREE | cat; return () }\ncat GATE\ncancel $job",
        );
    }
}

/// A worker's `exit` is the host's: it ends the run that awaits it, and `poll`
/// reads it as data.
#[test]
fn an_exit_in_a_worker_is_polled_as_data_and_ends_the_run_that_awaits_it() {
    let exited = "let h = spawn { exit 3 }; let _i = first-settled [$h]";
    let out = ral(&[
        "-c",
        &format!(
            "{exited}; case !{{poll $h}} [`ready: {{ |r| case $r[outcome] [\
             `ok: {{ |_| echo ok }}, `err: {{ |_| echo err }}, `exited: {{ |n| echo $n }}, \
             `stopped: {{ |_| echo stopped }}] }}, `running: {{ |_| echo running }}, \
             `stopping: {{ |_| echo stopping }}, `consumed: {{ |_| echo consumed }}]; cancel $h"
        ),
    ]);
    assert_eq!((out.status, out.stdout.as_str()), (0, "3\n"), "{out:?}");
    let out = ral(&["-c", &format!("{exited}; await $h; echo after")]);
    assert_eq!((out.status, out.stdout.as_str()), (3, ""), "{out:?}");
}

fn loose(script: &str) -> Output {
    let out = ral(&["-c", script]);
    assert_eq!(diagnostics(&out.stderr), "", "{out:?}");
    out
}

#[test]
fn a_returning_script_waits_for_its_loose_worker() {
    let out = loose("let h = spawn \"late\" { ^sleep 0.2; echo late }; echo end");
    assert_eq!(
        (out.status, out.stdout.as_str()),
        (0, "end\nlate\n"),
        "{out:?}"
    );
}

const NOTE: &str = "note: worker 'build' failed: boom (-c:1); nothing awaited it";

/// A worker that writes to stderr and then fails.
const FAILING: &str = r#"let h = spawn "build" { ^sh -c "echo oops >&2"; fail "boom" }"#;

#[test]
fn a_failing_loose_worker_is_told_after_its_bytes() {
    let out = ral(&["-c", &format!("{FAILING}; echo end")]);
    assert_eq!(
        (
            out.status,
            out.stdout.as_str(),
            diagnostics(&out.stderr).as_str()
        ),
        (0, "end\n", &*format!("oops\n{NOTE}")),
        "{out:?}"
    );
}

#[test]
fn a_failing_script_tells_of_its_failed_worker_first() {
    let out = ral(&[
        "-c",
        &format!("{FAILING}; let _i = first-settled [$h]; fail \"own\""),
    ]);
    let stderr = diagnostics(&out.stderr);
    let rest = stderr.strip_prefix(NOTE);
    assert!(rest.is_some_and(|rest| rest.contains("own")), "{out:?}");
    assert_eq!(out.status, 1, "{out:?}");
}

#[test]
fn a_closed_stderr_leaves_the_status_alone() {
    for (end, status) in [("echo end", 0), ("let _i = first-settled [$h]; exit 3", 3)] {
        let script = format!(r#"let h = spawn {{ fail "boom" }}; {end}"#);
        let out = Command::new("sh")
            .args(["-c", r#"exec "$0" -c "$1" 2>&-"#])
            .arg(ral_bin())
            .arg(&script)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(status), "{script}: {out:?}");
    }
}

#[test]
fn an_exit_takes_a_running_loose_worker_down() {
    let start = Instant::now();
    let out = loose("let h = spawn \"t\" { ^sleep 30; echo never }; exit 3");
    assert_eq!((out.status, out.stdout.as_str()), (3, ""), "{out:?}");
    assert!(start.elapsed() < Duration::from_secs(10));
}
