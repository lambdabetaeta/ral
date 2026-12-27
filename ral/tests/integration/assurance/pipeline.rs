//! Confinement of pipeline stages: a grant's stdio, the signals that reach a
//! confined stage, and the `PATH` its exec keys are decoded under.

#![cfg(unix)]

use crate::common::{Scratch, executable, mkfifo, places, run, run_with_timeout};
use ral_core::test_helper::confinement::admitted;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(10);

#[test]
fn a_confined_stage_reads_its_upstream_and_feeds_its_downstream() {
    let proof = ral_core::require_confinement!();
    let o = run(
        "confined_stdio",
        "let x = /bin/echo piped | grant [allow: [read: [`absolute /tmp]]] { /bin/cat } | cat; echo \"<$x>\"",
    );
    admitted(&proof, &o, "<piped>");
}

/// Rolled back as soon as it has spawned, since the next stage cannot launch.
#[test]
fn a_confined_stage_rolled_back_at_once_does_not_outlive_its_launch() {
    let _proof = ral_core::require_confinement!();
    let o = run_with_timeout(
        "confined_rollback",
        &[],
        "grant [deny: [net: [`any]]] { /bin/sleep 30 | ral-no-such-command }",
        WAIT,
    )
    .expect("the confined sleep outlived its pipeline's failed launch");
    assert_eq!(o.status, 127, "{o:?}");
}

/// The envelope's monitor joins the pipeline's group and the payload does not,
/// so the stage's own group must be signalled too.  The trap exits 0: only
/// what it writes tells that a signal came.
#[test]
fn a_cancelled_confined_pipeline_stage_gets_its_grace_signal() {
    let _proof = ral_core::require_confinement!();
    let d = Scratch::new("confined_grace");
    let (gate, block, trapped) = (d.join("gate"), d.join("block"), d.join("trapped"));
    mkfifo(&gate);
    mkfifo(&block);
    // `sh` defers a trap while a foreground child runs, but not in `wait`.
    executable(
        &d.join("stage"),
        &format!(
            "#!/bin/sh\ntrap 'echo GRACE > {}; exit 0' TERM\nread x < {} &\n: > {}\nwait\n",
            trapped.display(),
            block.display(),
            gate.display(),
        ),
    );
    let all = places(&[&d.0]);
    let o = run_with_timeout(
        "confined_grace",
        &[],
        &format!(
            "let job = watch \"tests\" {{ grant [allow: [read: [{all}], write: [{all}]]] {{ {} | cat }}; return () }}\n\
             cat {}\ncancel $job\n",
            d.join("stage").display(),
            gate.display(),
        ),
        WAIT,
    )
    .expect("ral never exited");
    assert_eq!(o.status, 0, "{o:?}");
    let said = std::fs::read_to_string(&trapped).expect("the TERM trap never ran");
    assert_eq!(said, "GRACE\n");
}

/// An envelope spawned inside a stage thread leads its payload's group, which
/// only the stage's own waiter can reach: it hears the one SIGINT once.
#[cfg(target_os = "linux")]
#[test]
fn a_struck_frame_signals_an_enveloped_stage_member_once() {
    use crate::common::{ral_command, wait_with_timeout};
    use ral_core::test_helper::eventually;
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    let _proof = ral_core::require_confinement!();
    let d = Scratch::new("confined_strike");
    let (hits, ready) = (d.join("hits"), d.join("ready"));
    let all = places(&[&d.0]);
    // A group of its own, so that the strike is ral's frame's and no one else's.
    let mut child = ral_command()
        .args([
            "-c",
            &format!(
                "grant [allow: [read: [{all}], write: [{all}]]] {{ !{{ sh -c 'trap \"echo x >> {}\" INT TERM; : > {}; while :; do sleep 0.05; done' }} | cat }}",
                hits.display(),
                ready.display(),
            ),
        ])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if eventually(WAIT, || ready.exists().then_some(())).is_none() {
        child.kill().unwrap();
        child.wait().unwrap();
        panic!("the confined trapper never set its trap");
    }
    unsafe { libc::kill(-child.id().cast_signed(), libc::SIGINT) };
    wait_with_timeout(child, WAIT).expect("ral outlived SIGINT");
    assert_eq!(std::fs::read_to_string(&hits).unwrap(), "x\n");
}

/// `name git` is resolved on the `PATH` in force where the grant is written,
/// and a `PATH` scoped in its body does not redirect it.
#[test]
fn an_exec_name_is_decoded_on_the_path_scoped_around_its_grant() {
    let _proof = ral_core::require_confinement!();
    let d = Scratch::new("confined_path");
    executable(&d.join("git"), "#!/bin/sh\necho spoofed\n");
    let grant = format!(
        "grant [allow: [read: [{}], run: [`name git, `absolute /bin/sh]]]",
        places(&[&d.0])
    );
    let path = format!("within [env: [:, PATH: '{}']]", d.0.display());
    let o = run("confined_path", &format!("{path} {{ {grant} {{ git }} }}"));
    assert_eq!((o.status, o.stdout.as_str()), (0, "spoofed\n"), "{o:?}");
    let o = run("confined_path", &format!("{grant} {{ {path} {{ git }} }}"));
    assert_eq!((o.status, o.stdout.as_str()), (125, ""), "{o:?}");
    assert!(o.stderr.contains("denied by active grant"), "{o:?}");
}
