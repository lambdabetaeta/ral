use super::*;
use crate::agent::testkit::{HeldWorker, replying};
use crate::agent_directory::commits;

#[test]
fn headless_recording_failure_ends_the_run_in_both_formats() {
    for format in [OutputFormat::Text, OutputFormat::Json] {
        let root = frontend_root(Script::new(), true);
        let root_id = root.id();
        let recorder = root.emitter().clone();
        let seed = stage(&root, "please work");
        recorder.fail_after(0);
        let host = testkit::host(root);
        let shown = run_frontend(&host, seed, format);
        let failure = recorder.check_available().unwrap_err().to_string();
        assert_eq!(shown.verdict, Err(failure.clone()));
        match format {
            OutputFormat::Json => {
                let result: serde_json::Value = serde_json::from_str(&shown.out).unwrap();
                assert_eq!(result["type"], "result");
                assert_eq!(result["is_error"], true);
                assert_eq!(result["error"], failure);
            }
            OutputFormat::Text => assert_eq!(shown.out, "", "there is no reply to print"),
        }
        assert!(host.directory().selected(root_id).is_none());
        assert!(host.fleet().log.address(root_id).is_err());
        assert_eq!(host.end(), [failure]);
    }
}

#[test]
fn a_late_recording_fault_keeps_the_already_published_report() {
    let root = frontend_root(reply_script("42"), true);
    let recorder = root.emitter().clone();
    let address = root.address().clone();
    let id = root.id();
    let seed = stage(&root, "finish first");
    let host = testkit::host(root);
    let commits = until_run(&host, |commits, _| {
        has_fact(commits, id, |record| {
            matches!(record, Record::Control(Control::Status { .. }))
        })
    });
    let line = commits.iter().map(Commit::number).max().unwrap();
    host.directory().certify(line).unwrap();
    recorder.fail_after(0);
    let text = "late display".into();
    let failure = recorder.emit(ViewEvent::Thinking { text }).unwrap_err();
    let directory = host.directory();
    let (_, failures) = (directory.live())
        .wait(Some(Instant::now() + WAIT), |state| {
            state.agents.death(id).cloned()
        })
        .expect("the root died");
    assert!(failures.contains(&failure.to_string()));
    assert!(address.say("no next job").is_err());
    let shown = run_frontend(&host, seed, OutputFormat::Text);
    assert_eq!((shown.verdict, shown.out.as_str()), (Ok(()), "42\n"));
    assert_eq!(host.end(), [failure.to_string()]);
}

#[test]
fn a_helpers_failed_teardown_reaches_the_host_but_neither_the_verdict_nor_the_log() {
    let worker = HeldWorker::new("headless-held-worker");
    let release = worker.release_on_drop();
    let builtins = worker.builtins();
    let definition = testkit::dressed(move |runtime| runtime.install_captured_builtins(&builtins));
    let mut root = Agent::for_test_with(crate::agent::TestLaunch {
        definition,
        ..crate::agent::TestLaunch::new("system")
    })
    .unwrap();
    set_provider(&mut root, replying(&["42"]));
    testkit::dress_next_shell(|shell| shell.set_worker_drain_grace(Duration::from_millis(20)));
    let mut child = root.fresh_child_named("helper").unwrap();
    let recorder = child.emitter().clone();
    let setup = child.ral(
        &child.mailbox.home().child(),
        "let h = spawn \"held\" { headless-held-worker }",
        5,
    );
    assert!(!setup.failed, "{}", setup.text);
    worker.wait_entered();
    testkit::take_task(&mut child.mailbox);
    let helper = child.address().clone();
    let seed = stage(&root, "please work");
    let fleet = root.fleet.clone();
    testkit::launch_child(&mut root, child, None);
    let host = testkit::host(root);
    assert_eq!(
        run_frontend(&host, seed, OutputFormat::Text).verdict,
        Ok(())
    );
    assert!(helper.is_live(), "the report does not end the helper");
    let failures = host.end();
    drop(release);
    assert!(!helper.is_live());
    assert!(!fleet.log.all_names_free(), "a cut releases no name");
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(!commits(&recorder).iter().any(|commit| {
        let failed =
            |row: &&Record| matches!(row, Record::Forensic(Forensic::TeardownFailed { .. }));
        commit.values().iter().any(failed)
    }));
}
