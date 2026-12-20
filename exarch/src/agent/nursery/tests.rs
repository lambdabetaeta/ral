use super::*;
use crate::agent::testkit::{TestAgentSpec, test_agent, trunk};
use crate::record::ChildStatus;
use ral_core::data::FOValue;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[test]
fn joined_waits_on_drop_even_during_unwind() {
    let completed = Arc::new(AtomicBool::new(false));
    let done = completed.clone();
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _owned = Joined::new(std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            done.store(true, Ordering::Release);
        }));
        panic!("unwind the owner");
    }));
    assert!(result.is_err());
    assert!(completed.load(Ordering::Acquire));
}

#[test]
fn ended_helpers_without_debt_are_not_pending_and_failures_are_taken_once() {
    let parent = trunk(false);
    let mut helper = test_agent(
        &parent.fleet,
        TestAgentSpec::child("helper", parent.address(), parent.mailbox.home().child()),
    )
    .unwrap();
    let handle = (*helper).clone();
    crate::agent::testkit::take_task(&mut helper.mailbox);
    let mut nursery = Nursery::default();
    let (release, receiver) = std::sync::mpsc::channel();
    nursery.adopt(
        handle.clone(),
        Joined::new(std::thread::spawn(move || {
            receiver.recv_timeout(Duration::from_secs(10)).unwrap();
            drop(helper);
            Teardown {
                failures: vec!["helper teardown failed".into()],
            }
        })),
    );
    assert!(nursery.owing(), "the taken task owes a report");
    handle
        .deliver_report(ChildStatus::Replied(FOValue::Unit))
        .unwrap();
    assert!(!nursery.owing(), "a live resting helper owes nothing");
    handle.end_life();
    assert!(
        !nursery.owing(),
        "an ended helper without debt is not pending"
    );
    assert!(nursery.holds(handle.id()));
    release.send(()).unwrap();
    assert_eq!(nursery.join(handle.id()), vec!["helper teardown failed"]);
    assert!(!nursery.holds(handle.id()));
    assert!(!nursery.owing());
    assert_eq!(nursery.join(handle.id()), Vec::<String>::new());
    assert_eq!(nursery.dismiss_all(), Vec::<String>::new());
}

#[test]
fn dismiss_all_ends_every_helper_before_joining_any() {
    let parent = trunk(false);
    let first = test_agent(
        &parent.fleet,
        TestAgentSpec::child("first", parent.address(), parent.mailbox.home().child()),
    )
    .unwrap();
    let second = test_agent(
        &parent.fleet,
        TestAgentSpec::child("second", parent.address(), parent.mailbox.home().child()),
    )
    .unwrap();
    let first_handle = (*first).clone();
    let second_handle = (*second).clone();
    let (first_id, second_id) = (first_handle.id(), second_handle.id());
    let wait_for_both = [first_handle.clone(), second_handle.clone()];
    let mut nursery = Nursery::default();
    nursery.adopt(
        first_handle,
        Joined::new(std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while wait_for_both.iter().any(crate::bus::AgentAddress::is_live) {
                assert!(
                    Instant::now() < deadline,
                    "all helpers must be ended before the first join"
                );
                std::thread::sleep(Duration::from_millis(2));
            }
            drop(first);
            Teardown {
                failures: vec!["first failure".into()],
            }
        })),
    );
    nursery.adopt(
        second_handle,
        Joined::new(std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while second.is_live() {
                assert!(
                    Instant::now() < deadline,
                    "dismiss must end the second helper before joining the first"
                );
                std::thread::sleep(Duration::from_millis(2));
            }
            drop(second);
            Teardown {
                failures: vec!["second failure".into()],
            }
        })),
    );
    assert_eq!(
        nursery.dismiss_all(),
        vec!["first failure", "second failure"]
    );
    assert!(!nursery.holds(first_id));
    assert!(!nursery.holds(second_id));
    assert!(!nursery.owing());
    assert_eq!(nursery.dismiss_all(), Vec::<String>::new());
}

#[test]
fn newest_name_remains_discoverable_after_join() {
    let parent = trunk(false);
    let mut nursery = Nursery::default();
    let old = test_agent(
        &parent.fleet,
        TestAgentSpec::child("helper", parent.address(), parent.mailbox.home().child()),
    )
    .unwrap();
    let old_id = old.id();
    nursery.adopt(
        old.mailbox.address().clone(),
        Joined::new(std::thread::spawn(move || {
            drop(old);
            Teardown { failures: vec![] }
        })),
    );
    assert_eq!(nursery.join(old_id), Vec::<String>::new());
    let new = test_agent(
        &parent.fleet,
        TestAgentSpec::child("helper", parent.address(), parent.mailbox.home().child()),
    )
    .unwrap();
    let new_id = new.id();
    nursery.adopt(
        new.mailbox.address().clone(),
        Joined::new(std::thread::spawn(move || {
            drop(new);
            Teardown { failures: vec![] }
        })),
    );
    assert_eq!(nursery.named("helper").unwrap().id(), new_id);
    assert_eq!(nursery.join(new_id), Vec::<String>::new());
    assert_eq!(nursery.named("helper").unwrap().id(), new_id);
    assert!(nursery.named("missing").is_none());
}

#[test]
fn report_commit_holds_the_helper_cell_until_its_parent_notice_is_posted() {
    use crate::record::{Control, RECORD, Record, Voice, read_records};
    use std::sync::mpsc;
    const WAIT: Duration = Duration::from_secs(5);
    for crossing_message in [false, true] {
        let parent = trunk(false);
        let mut helper = parent.fresh_child_named("barrier-helper").unwrap();
        crate::agent::testkit::take_task(&mut helper.mailbox);
        let handle = helper.address();
        let mut nursery = Nursery::default();
        let (finish, finishing) = mpsc::channel();
        nursery.adopt(
            handle.clone(),
            Joined::new(std::thread::spawn(move || {
                finishing.recv_timeout(WAIT).unwrap();
                Teardown { failures: vec![] }
            })),
        );
        let (paused, pausing) = mpsc::channel();
        let (resume, resuming) = mpsc::channel();
        handle.after_report_commit(move || {
            paused.send(()).unwrap();
            resuming.recv_timeout(WAIT).unwrap();
        });
        nursery = std::thread::scope(|scope| {
            let report = scope.spawn(|| {
                handle
                    .deliver_report(ChildStatus::Replied(FOValue::Unit))
                    .unwrap();
            });
            pausing.recv_timeout(WAIT).unwrap();
            let records = read_records(&handle.log_dir().path().join(RECORD)).unwrap();
            assert!(matches!(
                records.last(),
                Some(Record::Control(Control::Status { .. }))
            ));
            assert_eq!(
                parent.address().queued_posts(),
                Vec::<crate::record::PostId>::new()
            );
            let (started, starting) = mpsc::channel();
            let (status_done, status_finished) = mpsc::channel();
            let (owing_done, owing_finished) = mpsc::channel();
            let (post_done, post_finished) = mpsc::channel();
            let started_status = started.clone();
            let parent_address = parent.address();
            let status = scope.spawn(move || {
                started_status.send(()).unwrap();
                let (replied, owes) = handle
                    .inspect(|view| {
                        (
                            view.report() == Some(&ChildStatus::Replied(FOValue::Unit)),
                            view.owes(),
                        )
                    })
                    .unwrap();
                status_done.send(()).unwrap();
                (replied, owes, parent_address.queued_posts().len())
            });
            let started_owing = started.clone();
            let owing_parent = parent.address();
            let owing = scope.spawn(move || {
                started_owing.send(()).unwrap();
                let pending = nursery.owing();
                owing_done.send(()).unwrap();
                (nursery, pending, owing_parent.queued_posts().len())
            });
            let post = crossing_message.then(|| {
                scope.spawn(move || {
                    started.send(()).unwrap();
                    handle
                        .message(parent_address, "crossing follow up".into())
                        .unwrap();
                    post_done.send(()).unwrap();
                })
            });
            for _ in 0..(2 + usize::from(crossing_message)) {
                starting.recv_timeout(WAIT).unwrap();
            }
            for finished in [&status_finished, &owing_finished] {
                assert!(matches!(
                    finished.recv_timeout(Duration::from_millis(50)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ));
            }
            if crossing_message {
                assert!(matches!(
                    post_finished.recv_timeout(Duration::from_millis(50)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ));
            }
            resume.send(()).unwrap();
            report.join().unwrap();
            let (replied, owed, delivered) = status.join().unwrap();
            assert!(replied);
            assert_eq!(
                delivered, 1,
                "status cannot observe payment before delivery"
            );
            let (nursery, pending, delivered) = owing.join().unwrap();
            assert_eq!(delivered, 1, "owing cannot observe payment before delivery");
            if !crossing_message {
                assert!(!pending);
                assert!(!owed);
            }
            if let Some(post) = post {
                post.join().unwrap();
            }
            nursery
        });
        assert_eq!(
            handle.inspect(crate::bus::View::owes).unwrap(),
            crossing_message
        );
        if crossing_message {
            let records = read_records(&handle.log_dir().path().join(RECORD)).unwrap();
            let status = records
                .iter()
                .position(|record| matches!(record, Record::Control(Control::Status { .. })))
                .unwrap();
            let message = records
                .iter()
                .position(|record| {
                    matches!(record, Record::Control(Control::Posted(post))
                if post.voice == Some(Voice::Peer) && post.text.contains("crossing follow up"))
                })
                .unwrap();
            assert!(
                status < message,
                "the crossing message records after the report"
            );
        }
        finish.send(()).unwrap();
        assert_eq!(nursery.dismiss_all(), Vec::<String>::new());
    }
}
