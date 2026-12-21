use super::*;
use crate::agent::testkit::{host, scripted, set_provider, trunk};
use crate::bus::Signal;
use crate::provider::scripted::{Reply, Script};
use crate::record::Transcript;

#[test]
fn run_commits_job_opened_before_the_first_prompt_record() {
    let mut root = trunk(false);
    set_provider(
        &mut root,
        scripted("test-model", Script::new().then(Reply::text("done"))),
    );
    let address = root.address().clone();
    let host = host(root);
    address.steer("first prompt".into(), None).unwrap();
    let deadline = Instant::now() + WAIT;
    let mut settled = false;
    let mut records = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Ok(signal) = host.feed().recv_timeout(left) else {
            break;
        };
        if let Signal::Commit(line) = signal {
            records.extend(
                line.into_iter()
                    .filter(|slice| slice.agent() == address.id())
                    .flat_map(Commit::into_records)
                    .map(crate::record::Recorded::into_value),
            );
            if records
                .iter()
                .any(|record| matches!(record, Record::Control(Control::JobSettled { .. })))
            {
                settled = true;
                break;
            }
        }
    }
    let failures = host.end();
    assert!(settled, "the scripted exchange must settle within {WAIT:?}");
    assert!(failures.is_empty(), "{failures:?}");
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
