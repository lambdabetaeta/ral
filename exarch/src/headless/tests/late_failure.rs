use super::*;
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::ty::{Binders, Ty};
use ral_core::typecheck::builtins::{pure, thunk};
use std::borrow::Cow;
use std::sync::{Arc, Mutex, mpsc};

#[test]
fn headless_recording_failure_ends_the_run_in_both_formats() {
    for format in [OutputFormat::Text, OutputFormat::Json] {
        let root = frontend_root(Script::new(), true);
        let root_id = root.id();
        let recorder = root.seam().clone();
        let seed = stage(&root, "please work");
        recorder.fail_after(0);
        let host = testkit::host(root);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let why = Headless::new(root_id, &mut out, &mut err)
            .run(
                &host.port(),
                host.feed(),
                &SessionInfo {
                    system_size: 0,
                    system_files: &[],
                    profile: "dangerous",
                    extend: None,
                    restrict_files: &[],
                    cwd: &ral_core::host::cwd().unwrap(),
                },
                &Provider::scripted("test-model", Script::new()),
                host.run_dir(),
                seed,
                format,
            )
            .expect_err("a failed writer is not a clean finish");
        assert_eq!(why, recorder.check_available().unwrap_err().to_string());
        match format {
            OutputFormat::Json => {
                let result: serde_json::Value = serde_json::from_slice(&out).unwrap();
                assert_eq!(result["type"], "result");
                assert_eq!(result["is_error"], true);
                assert_eq!(result["error"], why);
            }
            OutputFormat::Text => assert!(out.is_empty(), "there is no reply to print"),
        }
        assert!(!host.port().is_live(root_id));
        assert!(host.port().submit(root_id, "later".into(), None).is_err());
        assert_eq!(
            host.end(),
            [recorder.check_available().unwrap_err().to_string()],
            "recording loss travels through the terminal outcome"
        );
    }
}

#[test]
fn a_late_recording_fault_keeps_the_already_published_report() {
    for script in [reply_script("42"), no_reply_script()] {
        let root = frontend_root(script, true);
        let recorder = root.seam().clone();
        let root_handle = root.address().clone();
        let root_id = root.id();
        let seed = stage(&root, "finish first");
        let host = testkit::host(root);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut headless = Headless::new(root_id, &mut out, &mut err);
        headless.seed = Some(Seed::Pending(seed));
        let signals = receive_until(&host, |signal| {
            has_fact(signal, root_id, |record| {
                matches!(record, Record::Control(Control::Status { .. }))
            })
        });
        for signal in signals {
            headless.accept(signal);
        }
        let Some(Seed::Settled(through, report)) = &headless.seed else {
            panic!("the taken seed settled")
        };
        let (through, report) = (*through, report.clone());
        for signal in receive_until(
            &host,
            |signal| matches!(signal, Signal::Synced { through: synced } if *synced >= through),
        ) {
            headless.accept(signal);
        }
        assert!(headless.finished());
        recorder.fail_after(0);
        let failure = recorder
            .emit(Display::Answer {
                text: "late display".into(),
            })
            .unwrap_err();
        let tail = receive_until(
            &host,
            |signal| matches!(signal, Signal::Transient(id, Transient::Died { .. }) if *id == root_id),
        );
        for signal in tail {
            headless.accept(signal);
        }
        assert!(
            matches!(&headless.seed, Some(Seed::Settled(line, status)) if *line == through && *status == report)
        );
        assert!(
            headless
                .death
                .as_ref()
                .is_some_and(|(_, failures)| failures.contains(&failure.to_string()))
        );
        assert!(recorder.check_available().is_err());
        assert!(root_handle.steer("no next job".into(), None).is_err());

        assert_eq!(host.end(), [failure.to_string()]);
    }
}

fn unit_thunk(_: &mut Binders) -> Ty {
    thunk(pure(Ty::unit()))
}

#[test]
fn headless_reply_is_not_clean_when_its_helpers_engine_teardown_fails() {
    let (entered, working) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let held = Arc::new(Mutex::new(held));
    let definitions = testkit::dressed(move |runtime| {
        let entries: Arc<[BuiltinEntry]> = vec![
            BuiltinEntry::new(
                Cow::Borrowed("headless-short-drain"),
                unit_thunk,
                "test-only: bound worker teardown wait.",
                BuiltinBody::Captured(Arc::new(|_, _, shell| {
                    shell.set_worker_drain_grace(Duration::from_millis(20));
                    Ok(ral_core::Value::UNIT)
                })),
            ),
            BuiltinEntry::new(
                Cow::Borrowed("headless-held-worker"),
                unit_thunk,
                "test-only: ignore cancellation until released.",
                BuiltinBody::Captured(Arc::new(move |_, _, _| {
                    entered.send(()).unwrap();
                    held.lock().unwrap().recv_timeout(WAIT).unwrap();
                    Ok(ral_core::Value::UNIT)
                })),
            ),
        ]
        .into();
        runtime.install_captured_builtins(&entries);
    });
    let mut root = Agent::for_test_with(crate::agent::TestLaunch {
        definitions,
        ..crate::agent::TestLaunch::new("system")
    })
    .unwrap();
    set_provider(&mut root, scripted("test-model", reply_script("42")));
    let mut child = testkit::marshalled_child(&root, "helper", "`inherit");
    let child_recorder = child.seam().clone();
    let setup = child.ral(
        &child.mailbox.home().child(),
        "headless-short-drain\nlet h = spawn \"held helper worker\" { headless-held-worker }",
        5,
    );
    assert!(setup.text.contains("EXIT: 0"), "{}", setup.text);
    working
        .recv_timeout(WAIT)
        .expect("helper worker really started");
    testkit::take_task(&mut child.mailbox);
    let helper = child.address().clone();
    let seed = stage(&root, "please work");
    let fleet = root.fleet.clone();
    testkit::launch_child(&mut root, child, None);
    let host = testkit::host(root);
    run_frontend(&host, seed, OutputFormat::Json).expect("root deliberately replied");
    assert!(
        helper.is_live(),
        "the report does not end the helper's life"
    );
    let failures = host.end();
    release.send(()).unwrap();
    assert!(!helper.is_live());
    assert!(
        !fleet.registry.is_empty(),
        "a cut keeps names reserved without a certified close"
    );
    assert_eq!(failures.len(), 1, "{failures:?}");
    let recorded = crate::record::commits(&child_recorder)
        .into_iter()
        .flat_map(Commit::into_records)
        .find_map(|record| match record.into_value() {
            Record::Forensic(Forensic::TeardownFailed { failure }) => Some(failure),
            _ => None,
        });
    assert_eq!(
        recorded, None,
        "post-seal teardown failures are not recorded"
    );
}
