//! Pipelines of real processes: what a stage's end, a dead edge and a failed
//! launch do to the others, and whose status the pipeline's is (SPEC §9.2).
//! What a program can say of itself is in `tests/run/unix/pipeline-stages.ral`
//! and `tests/run/lang/pipeline-values.ral`.

#![cfg(unix)]

use crate::common::{Output, fresh_tmp_path, run_with_timeout};
use std::os::unix::fs::PermissionsExt as _;
use std::time::Duration;

mod terminal;

/// Below the 5 s a cleanup may take: a run that waits out the grace has hung.
const PROMPTLY: Duration = Duration::from_secs(4);

fn run(script: &str) -> Output {
    run_with_timeout("ral_pipeline", &[], script, PROMPTLY)
        .unwrap_or_else(|| panic!("hung, or waited out the grace: {script}"))
}

#[cfg(feature = "ripgrep")]
#[test]
fn external_pipeline_bundled_rg() {
    let o = run("/bin/echo hello | rg hello");
    assert_eq!((o.status, o.stdout.as_str()), (0, "hello\n"), "{o:?}");
}

/// A producer is cut at its first write to an edge whose reader has ended,
/// forgiven that death, and otherwise keeps the ending it made.
#[test]
fn a_pipeline_ends_as_its_stages_ended_not_as_they_were_cut() {
    for (script, status, stdout) in [
        ("yes | head -1", 0, "y\n"),
        ("let n = !{ yes | !{ return 5 } }; echo $n", 0, "5\n"),
        ("!{ yes | cat } | head -1", 0, "y\n"),
        // The cut asks nothing of the producer's disposition to SIGPIPE ...
        (
            r#"sh -c 'trap "" PIPE; while :; do echo x; done' | head -1"#,
            0,
            "x\n",
        ),
        // ... and lands before whatever the stage would have done next.
        ("!{ yes; exit 5 } | head -1", 0, "y\n"),
        // One that writes nothing is never cut.
        ("sh -c 'exit 3' | !{ return 5 }", 3, ""),
        // An exit outranks an error, and waits for no sibling.
        ("!{ exit 3 } | !{ fail [status: 1, message: x] }", 3, ""),
        ("!{ exit 3 } | !{ /bin/sleep 30 }", 3, ""),
        // A cleanup's own ending is a verdict, at any depth.
        (
            "!{ guard { () } { |_| yes } { |_ _| exit 3 } } | head -1",
            3,
            "y\n",
        ),
        (
            "!{ !{ guard { () } { |_| yes } { |_ _| fail [status: 1, message: x] } } | cat } | head -1",
            1,
            "y\n",
        ),
        (
            "!{ !{ fail [status: 1, message: x] } | !{ yes } } | head -1 > /dev/null",
            1,
            "",
        ),
    ] {
        let o = run(script);
        assert_eq!(
            (o.status, o.stdout.as_str()),
            (status, stdout),
            "{script}: {o:?}"
        );
    }
}

/// How far a producer or its cleanup got, by whether it touched `F`.
#[test]
fn a_stage_runs_on_until_it_writes_to_a_dead_edge() {
    // More than any pipe holds: `head` may grow its own to 1 MiB.
    const PAST_ANY_PIPE: &str = "/bin/sh -c 'head -c 8000000 /dev/zero'";
    for (script, status, touched) in [
        (
            "sh -c 'echo a; sleep 0.1; : > F; exit 4' | head -1",
            4,
            true,
        ),
        (
            "sh -c 'echo a; sleep 0.3; echo b; sleep 1 > /dev/null 2>&1; : > F; exit 4' | head -1",
            0,
            false,
        ),
        ("!{ echo x > F; echo hello } | !{ return () }", 0, true),
        // `try` does not see the stop.
        (
            "!{ try { let go = { |_| echo t; go () }; go () } { |e| touch F } } | head -1",
            0,
            false,
        ),
        // A cleanup runs, up to a write of its own to the dead edge.
        (
            "!{ guard { () } { |_| yes } { |_ _| touch F; fail [status: 1, message: x] } } | head -1",
            1,
            true,
        ),
        (
            "!{ guard { () } { |_| yes } { |_ _| touch F; echo t } } | head -1",
            0,
            true,
        ),
        (
            "!{ guard { () } { |_| yes } { |_ _| echo t; touch F } } | head -1",
            0,
            false,
        ),
        // A cleanup's command writes on, whoever has left and however.
        (
            "!{ guard { () } { |_| /bin/sleep 0.1 } { |_ _| BIG; touch F; fail [status: 1, message: x] } } | !{ return () }",
            1,
            true,
        ),
        (
            "!{ guard { () } { |_| /bin/sleep 30 } { |_ _| BIG; touch F } } | !{ /bin/sleep 0.1; exit 3 }",
            3,
            true,
        ),
        // The edge of a stage the teardown killed is read, not dead.
        (
            "let big = repeat $[60] !{repeat $[1000] x}; !{ guard { () } { |_| /bin/sleep 30 } { |_ _| echo $big; echo $big; echo $big; touch F } } \
             | /bin/sleep 30 | !{ /bin/sleep 0.1; exit 3 }",
            3,
            true,
        ),
    ] {
        let mark = fresh_tmp_path("ral_pipeline", "mark");
        let o = run(&script
            .replace("BIG", PAST_ANY_PIPE)
            .replace('F', &mark.display().to_string()));
        let ran = mark.exists();
        let _ = std::fs::remove_file(&mark);
        assert_eq!((o.status, ran), (status, touched), "{script}: {o:?}");
    }
}

/// A missing program starts no stage, whether its own would have been a
/// process or, under a redirect or an audit, a thread.
#[test]
fn a_missing_program_starts_no_stage() {
    for script in [
        "echo first > F | ral-no-such-command",
        "let p = 'x'; echo first > F | ral-no-such-command \"$p\" 2>\"$p\"",
        "touch F | ral-no-such-command 2>/dev/null",
        "ral-no-such-command 2>&1 | touch F",
        "let t = audit { ral-no-such-command | touch F }; exit 127",
        "let x = !{ touch F | ral-no-such-command }; echo $x",
        "/bin/echo a | ral-no-such-command !{ touch F; return b }",
        "^false | ral-no-such-command",
        "^false | ral-no-such-command 2>&1",
        "grant [exec: [allow: [`absolute /bin/echo]]] { echo x > F | /bin/cat 2>&1 }",
    ] {
        let mark = fresh_tmp_path("ral_pipeline", "mark");
        let o = run(&script.replace('F', &mark.display().to_string()));
        let ran = mark.exists();
        let _ = std::fs::remove_file(&mark);
        let status = if script.starts_with("grant") {
            125
        } else {
            127
        };
        assert_eq!(
            (o.status, o.stdout.as_str(), ran),
            (status, "", false),
            "{script}: {o:?}"
        );
    }
}

/// A launch can still fail once stages run, at `execve`. The first may not have
/// acquired; if it did, its release writes on though no reader ever took the edge.
#[test]
fn a_rolled_back_stages_cleanup_does_not_block_on_the_edge_its_reader_never_took() {
    let dir = tempfile::tempdir().unwrap();
    let (acquired, released) = (dir.path().join("acquired"), dir.path().join("released"));
    let script = dir.path().join("no-interpreter");
    std::fs::write(&script, "#!/no/such/interpreter\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let o = run(&format!(
        "!{{ guard {{ touch '{}' }} {{ |_| /bin/sleep 30 }} \
         {{ |_ _| /bin/sh -c 'head -c 8000000 /dev/zero'; touch '{}' }} }} | {}",
        acquired.display(),
        released.display(),
        script.display(),
    ));
    assert_eq!(o.status, 126, "{o:?}");
    assert_eq!(acquired.exists(), released.exists(), "{o:?}");
}

/// The reader drains past the pipe's capacity and leaves the writer blocked:
/// what frees that write must be no SIGPIPE to the whole shell.
#[test]
fn a_killed_producer_blocked_in_a_full_edge_does_not_take_the_shell() {
    let o = run(
        "let big = repeat $[60] !{repeat $[1000] x}; !{ let go = { |_| echo $big; go () }; go () } | sh -c 'head -c 200000 >/dev/null'",
    );
    assert_eq!(o.status, 0, "{o:?}");
}

/// A `sh` body writing `pgid:<tag>=… tcpgrp:<tag>=…` to stderr in one line,
/// the tty's foreground group being `0` or `-1` when there is none.  The tag
/// goes through `$t` because a pty echoes the typed line, which must not
/// itself match.  Needs a `ps` with `tpgid` (procps, BSD); busybox has none.
fn report(tag: &str) -> String {
    format!("t={tag}; set -- $(ps -o pgid=,tpgid= -p $$); echo \"pgid:$t=$1 tcpgrp:$t=$2\" >&2")
}

/// A stage that [`report`]s, then drains its stdin: a reader exiting before
/// its writer is done makes ral end that writer.
fn probe(tag: &str) -> String {
    format!("sh -c '{}; cat >/dev/null'", report(tag))
}

/// The number a [`report`] gave under `key`.
fn tagged(text: &str, key: &str) -> Option<i32> {
    let (_, rest) = text.split_once(&format!("{key}="))?;
    rest.split_whitespace().next()?.parse().ok()
}

/// Direct stages, and those of a pipeline run inside a stage, share one group.
#[test]
fn a_nested_pipeline_joins_its_stages_group() {
    let o = run(&format!(
        "{} | !{{ {} | {} }} | sh -c 'cat >/dev/null; {}'",
        probe("first"),
        probe("inner1"),
        probe("inner2"),
        report("last"),
    ));
    assert_eq!(o.status, 0, "{o:?}");
    let groups = ["first", "inner1", "inner2", "last"].map(|tag| {
        tagged(&o.stderr, &format!("pgid:{tag}")).unwrap_or_else(|| panic!("no {tag}: {o:?}"))
    });
    assert!(groups.iter().all(|&g| g == groups[0]), "{groups:?}: {o:?}");
}
