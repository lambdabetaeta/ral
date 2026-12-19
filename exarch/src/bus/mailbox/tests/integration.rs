use super::*;
use crate::agent::testkit::{host, scripted, set_provider, trunk};
use crate::bus::Signal;
use crate::provider::scripted::{Reply, Script};
use crate::record::{Display, Transcript};

#[test]
fn run_commits_job_opened_before_the_first_prompt_record() {
    let mut root = trunk(false);
    set_provider(
        &mut root,
        scripted("test-model", Script::new().then(Reply::text("done"))),
    );
    let handle = root.handle();
    let log = handle.log_dir().path().join(RECORD);
    let host = host(root);
    // Keep the test log's scratch alive after joining.
    let _fleet = host.fleet().clone();
    handle.steer("first prompt".into(), None).unwrap();
    let deadline = Instant::now() + WAIT;
    let mut settled = false;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Ok(signal) = host.feed().recv_timeout(left) else {
            break;
        };
        if let Signal::Commit(id, commit) = signal
            && id == handle.id()
            && commit
                .records()
                .iter()
                .any(|record| matches!(record.value(), Record::Control(Control::JobSettled { .. })))
        {
            settled = true;
            break;
        }
    }
    let failures = host.end();
    assert!(settled, "the scripted exchange must settle within {WAIT:?}");
    assert!(failures.is_empty(), "{failures:?}");
    let records = read_records(&log).unwrap();
    let opened = records
        .iter()
        .position(|record| matches!(record, Record::Control(Control::JobOpened)))
        .unwrap();
    let prompt = records
        .iter()
        .position(|record| matches!(record, Record::Transcript(Transcript::UserPrompt { .. })))
        .unwrap();
    assert!(opened < prompt);
    assert_eq!(
        records
            .iter()
            .filter(|record| matches!(record, Record::Control(Control::JobOpened)))
            .count(),
        1
    );
}

#[test]
fn run_refuses_a_stale_worker_batch_at_delivery_without_opening_a_job() {
    let root = trunk(false);
    let handle = root.handle();
    let log = handle.log_dir().path().join(RECORD);
    handle.0.address.post_surface(
        u64::MAX,
        None,
        vec![
            Forensic::SystemNote {
                text: "stale worker note".into(),
            }
            .into(),
        ],
    );
    assert_eq!(handle.0.address.queued_posts(), [] as [PostId; 0]);
    let _posted = handle.command(Command::Read(Read::Context));
    let host = host(root);
    // Keep the test log's scratch alive after joining.
    let _fleet = host.fleet().clone();
    let deadline = Instant::now() + WAIT;
    let mut processed = false;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Ok(signal) = host.feed().recv_timeout(left) else {
            break;
        };
        if let Signal::Commit(id, commit) = signal
            && id == handle.id()
            && commit
                .records()
                .iter()
                .any(|record| matches!(record.value(), Record::Display(Display::Context { .. })))
        {
            processed = true;
            break;
        }
    }
    let failures = host.end();
    assert!(
        processed,
        "the owner must take up the command within {WAIT:?}"
    );
    assert!(failures.is_empty(), "{failures:?}");
    let records = read_records(&log).unwrap();
    assert!(!records.iter().any(|record| matches!(
        record,
        Record::Control(Control::JobOpened | Control::JobSettled { .. })
    )));
    assert!(!records.iter().any(|record| matches!(
        record, Record::Forensic(Forensic::SystemNote { text }) if text == "stale worker note"
    )));
}
