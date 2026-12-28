use super::*;
use ral_core::data::FOValue;
use ral_core::data::Finite;
use ral_core::data::datum::Datum as _;
use ral_core::fact::{Failure, WorkerState};
use ral_core::process::CancelCause;
use ral_core::shell::runtime::Owner;
use ral_core::shell::runtime::{ErrorFact, Reason};

fn born(ids: &[u64]) -> HashSet<u64> {
    ids.iter().copied().collect()
}

fn worker_row(id: u64, title: &str, state: WorkerState) -> WorkerRow {
    WorkerRow {
        id,
        title: title.to_string(),
        owner: Owner::Session,
        state,
        started: 0,
        elapsed: Finite::from(0),
        settled: None,
        retention_left: None,
    }
}

fn running(id: u64, title: &str) -> WorkerRow {
    worker_row(id, title, WorkerState::Running)
}

const AUDIT: &str = "audit: this call had already replied; that work stands; do not repeat it.\n";

fn failure(message: &str) -> Ending {
    Ending::Err(ErrorFact::new(
        Reason::raised(std::num::NonZeroU8::MIN, message),
        "<test>".into(),
        ral_core::test_helper::site(),
    ))
}

fn ran(ending: Ending, rendered: &str) -> RunResult {
    RunResult {
        ending,
        rendered: rendered.into(),
        single_command: true,
        captured: None,
        trail: Vec::new(),
    }
}

#[test]
fn wall_composes_rendering_remedy_audit_and_orphan_in_order() {
    let walled = ran(Ending::Stopped(CancelCause::TimedOut), "error: sleep 30\n");
    let workers = [running(1, "sleep 20")];
    let (out, exit) = render(&walled, &born(&[1]), Some(AUDIT), &workers, 5);
    assert_eq!(exit, 124);
    let at = ["error: sleep 30", "timed out", "audit:", "sleep 20"].map(|part| out.find(part));
    assert!(at[0].is_some() && at.is_sorted(), "{at:?}: {out:?}");
    // To run the call anew would repeat the act.
    assert!(!out.contains("retry"), "{out:?}");
    let (out, _) = render(&walled, &born(&[1]), None, &workers, 5);
    assert!(out.contains("retry with a higher"), "{out:?}");
}

/// Only a deadline's stop earns the timeout tip; a reader-gone stop says nothing.
#[test]
fn only_a_timed_out_stop_carries_the_tip() {
    let interrupted = Ending::Stopped(CancelCause::Interrupted);
    let (out, exit) = render(
        &ran(interrupted, "error: interrupted\n"),
        &born(&[]),
        None,
        &[],
        5,
    );
    assert_eq!((out.as_str(), exit), ("error: interrupted\n", 130));

    let gone = Ending::Stopped(CancelCause::ReaderGone);
    let (out, exit) = render(&ran(gone, ""), &born(&[]), None, &[], 5);
    assert_eq!((out.as_str(), exit), ("", 141));
}

#[test]
fn a_consumed_worker_is_nobodys_orphan() {
    let ending = Ending::Exited(1);
    let births = born(&[9, 10]);
    let (out, _) = render(&ran(ending.clone(), ""), &births, None, &[], 5);
    assert!(
        !out.contains("spawn body") && !out.contains("claimed"),
        "absent from the probe means already claimed: {out:?}"
    );

    let stopping = [worker_row(9, "stopping body", WorkerState::Stopping)];
    let (out, _) = render(&ran(ending, ""), &births, None, &stopping, 5);
    assert!(
        out.contains("#9 (stopping body)"),
        "a stopping worker still outlived the call and is named: {out:?}"
    );
    assert!(
        !out.contains("!{worker"),
        "orphan guidance must not advertise ID-based handle recovery: {out:?}"
    );
}

#[test]
fn overflow_past_named_is_counted_not_dropped() {
    let births = (0..NAMED as u64 + 2).collect();
    let workers: Vec<WorkerRow> = (0..NAMED as u64 + 2).map(|id| running(id, "job")).collect();
    let (out, _) = render(&ran(Ending::Exited(1), ""), &births, None, &workers, 5);
    assert!(out.contains("2 more not named here"), "{out:?}");
}

/// Audit draws on an ending that is no value; the orphan sentence on that and
/// on a value with a note.
#[test]
fn ending_matrix_gates_audit_and_orphan_on_unshown_effects() {
    const SAID: &str = "engine rendering\n";
    let live = [running(3, "job")];
    for (ending, rendered, want_exit) in [
        (Ending::Ok(FOValue::Unit), "", 0),
        (Ending::Ok(FOValue::Unit), SAID, 0),
        (failure("boom"), SAID, 1),
        (Ending::Stopped(CancelCause::TimedOut), SAID, 124),
        (Ending::Exited(3), "", 3),
        (
            Ending::Panic("boom".into()),
            SAID,
            ral_core::fact::PANIC_CODE,
        ),
    ] {
        let value = matches!(ending, Ending::Ok(_));
        let silent = value && rendered.is_empty();
        for births in [born(&[3]), born(&[])] {
            for audit in [Some(AUDIT), None] {
                let ran = ran(ending.clone(), rendered);
                let (out, exit) = render(&ran, &births, audit, &live, 5);
                let case = format!("{ending:?} {births:?} {audit:?}: {out:?}");
                assert_eq!(exit, want_exit, "{case}");
                assert!(out.starts_with(rendered), "{case}");
                assert_eq!(out.contains("audit:"), !value && audit.is_some(), "{case}");
                assert_eq!(
                    out.contains("#3 (job)"),
                    !silent && !births.is_empty(),
                    "{case}"
                );
                assert!(!value || !out.contains("fail"), "{case}");
            }
        }
    }
    let (raised, _) = render(&ran(failure("boom"), ""), &born(&[]), None, &[], 5);
    assert!(!raised.contains("recovery:"), "{raised:?}");
}

#[test]
fn an_oversize_rejection_is_clipped_but_its_tip_survives_whole() {
    let out = rejection(&"x".repeat(OPAQUE_CAP * 4));
    assert!(out.len() < OPAQUE_CAP * 2, "the diagnostic was not clipped");
    assert!(out.ends_with(REJECTION_TIP), "{out:?}");
}

#[test]
fn a_fault_puts_the_audit_after_the_tip() {
    let audit = "\nAudit: 1 file written.\n";
    let out = fault("error: run panicked: boom\n", Some(audit));
    assert!(out.ends_with(&format!("{FAULT_TIP}{audit}")), "{out:?}");
}

#[test]
fn a_panicked_run_reads_with_the_panic_tip() {
    let ending = Ending::Panic("boom".into());
    let births = born(&[9]);
    let workers = [running(9, "job")];
    let result = tool_result(
        RunResult {
            single_command: false,
            ..ran(ending, "run panicked: boom\n")
        },
        &births,
        Some(AUDIT),
        &workers,
        5,
    );
    assert_eq!(result.exit, ral_core::fact::PANIC_CODE);
    assert!(result.value.is_none());
    let out = result.said;
    assert!(
        out.starts_with(&format!("run panicked: boom\n{PANIC_TIP}{AUDIT}")),
        "{out:?}"
    );
    assert!(out.contains("#9 (job)"), "{out:?}");
    assert!(
        out.contains("newly bound handles were rolled back"),
        "{out:?}"
    );
    assert!(
        out.contains("even those bound by completed steps"),
        "{out:?}"
    );
    assert!(out.contains("an ID cannot recover a handle"), "{out:?}");
    for contradiction in ["is still bound", "are still bound", "`await $h` reaches it"] {
        assert!(!out.contains(contradiction), "{out:?}");
    }
}

#[test]
fn only_an_external_failure_carries_the_exit_tip() {
    let record = FOValue::Map {
        entries: vec![
            ("frame".into(), "tool".to_owned().encode()),
            (
                "reason".into(),
                Reason::process("tool", Failure::Exited(3)).encode(),
            ),
            ("site".into(), ral_core::test_helper::site().encode()),
            (
                "witness".into(),
                None::<ral_core::fact::WitnessSite>.encode(),
            ),
        ]
        .into(),
    };
    let ending = Ending::Err(ErrorFact::decode(&record).unwrap());
    for single_command in [true, false] {
        let ran = RunResult {
            single_command,
            ..ran(ending.clone(), "tool: exited with status 3\n")
        };
        let (out, exit) = render(&ran, &born(&[]), None, &[], 5);
        assert_eq!(exit, 3);
        assert_eq!(
            out,
            format!("tool: exited with status 3\n{}", exit_tip(single_command))
        );
    }
}

/// A stream the engine's capture cut reaches the model as its prefix, with
/// ral's note of the total on stderr before the ending; a whole one earns none.
#[test]
fn a_cut_stream_is_noted_in_rals_voice() {
    let retained = |bytes: &[u8], total| ral_core::Retained {
        bytes: bytes.to_vec(),
        total,
        file: None,
    };
    let ran = RunResult {
        captured: Some(Box::new(ral_core::Streams {
            stdout: retained(b"abcd", 10),
            stderr: retained(b"err\n", 4),
        })),
        ..ran(failure("boom"), "error: boom\n")
    };
    let result = tool_result(ran, &born(&[]), None, &[], 5);
    assert_eq!(result.printed.stdout.bytes, b"abcd");
    let said = result.said;
    let note = "\nral: this call wrote 10 bytes to stdout; only the first 4 were kept.";
    let (noted, rendered) = (
        said.find(note).expect("the cut is noted"),
        said.find("error: boom").expect("the ending"),
    );
    assert!(noted < rendered, "{said:?}");
    assert!(!said.contains("to stderr"), "{said:?}");
}
