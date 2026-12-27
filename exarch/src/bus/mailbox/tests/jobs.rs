use super::*;
use crate::bus::AgentLog;
use crate::record::{LocalTranscript, Transcript, Voice};

#[test]
fn opening_and_taking_the_prompt_name_one_job_before_the_transcript() {
    let (dir, journal, mut mailbox) = journaled("mailbox-job-records");
    let first = commits(&journal).remove(0);
    let mut log = AgentLog::born(journal.clone(), &dir, &started("root"), &first, None);
    let address = mailbox.address().clone();
    let posted = address.say("human").unwrap();
    let Next::Take {
        mut taken_items,
        exchange,
    } = mailbox.next()
    else {
        panic!("expected input")
    };
    let turn = log.context().next_id();
    let (taken, _) = taken_items
        .take(
            FollowUp::Job,
            vec![
                LocalTranscript::UserPrompt {
                    turn,
                    text: "human".into(),
                    voice: Voice::Human,
                }
                .into(),
            ],
            Some(log.context_mut()),
        )
        .unwrap()
        .unwrap();
    assert!(
        matches!(taken.values().as_slice(), [Record::Control(Control::JobOpened), Record::Control(Control::Taken { posts }), Record::Transcript(Transcript::UserPrompt { .. })] if posts == &NonEmpty::one(posted))
    );
    drop(taken_items);
    drop(exchange);
    settled(&mut mailbox, false);
    assert!(
        matches!(commits(&journal).last().unwrap().values().as_slice(), [Record::Control(Control::JobSettled { job, stopped: false })] if *job == JobId::from(taken.number()))
    );
}

#[test]
fn a_stale_job_id_neither_stops_nor_withdraws_input() {
    let (_dir, mut mailbox) = mailbox();
    let exchange = start(&mut mailbox);
    let address = mailbox.address();
    let post = address.say("keep").unwrap();
    assert!(address.stop(0.into()).unwrap().is_none());
    assert!(!exchange.is_cancelled());
    assert_eq!(address.queued_posts(), [post]);
}

#[test]
fn a_stop_before_or_after_a_take_preserves_the_recorded_race() {
    for stop_first in [false, true] {
        let (_dir, journal, mut mailbox) = journaled("stop-versus-take");
        let _ = start(&mut mailbox);
        let address = mailbox.address().clone();
        let job = address.inspect(|view| view.mail().job()).unwrap().unwrap();
        address.say("racing").unwrap();
        let before = journal.sync_count();
        let written = commits(&journal).len();
        let Next::Take {
            mut taken_items,
            exchange,
        } = mailbox.next()
        else {
            panic!("expected input")
        };
        if stop_first {
            assert_eq!(address.stop(job).unwrap(), Some(vec!["racing".into()]));
            assert!(
                taken_items
                    .take(FollowUp::Job, Vec::new(), None)
                    .unwrap()
                    .is_none()
            );
        } else {
            assert!(
                taken_items
                    .take(FollowUp::Job, Vec::new(), None)
                    .unwrap()
                    .is_some()
            );
            assert_eq!(address.stop(job).unwrap(), Some(Vec::new()));
        }
        assert!(exchange.is_cancelled());
        assert_eq!(journal.sync_count() - before, 1);
        // The Stop takes the prompt back only while it has not been taken.
        let withdrawn = commits(&journal).split_off(written).iter().any(|commit| {
            commit
                .values()
                .iter()
                .any(|row| matches!(row, Record::Control(Control::Withdrawn { .. })))
        });
        assert_eq!(withdrawn, stop_first);
        drop(taken_items);
        settled(&mut mailbox, true);
    }
}

#[test]
fn lending_a_prompt_does_not_open_a_stoppable_job() {
    let (_dir, mut root) = mailbox();
    let address = root.address().clone();
    address.say("first").unwrap();
    let Next::Take { taken_items, .. } = root.next() else {
        panic!("expected input")
    };
    assert!(!address.stop_current());
    drop(taken_items);
    assert_eq!(address.queued(), ["first"]);
}

#[test]
fn a_failed_job_open_cuts_the_run_without_installing_the_fold() {
    let (_dir, journal, mut root) = journaled("job-append-failed");
    let address = root.address().clone();
    address.say("first").unwrap();
    let Next::Take {
        mut taken_items,
        exchange: _exchange,
    } = root.next()
    else {
        panic!("expected input")
    };
    journal.fail_after(0);
    assert!(taken_items.take(FollowUp::Job, Vec::new(), None).is_err());
    drop(taken_items);
    assert!(address.inspect(|view| view.mail().job().is_none()).unwrap());
    assert_eq!(address.queued_posts().len(), 1);
    assert!(matches!(root.next(), Next::Ended));
}
