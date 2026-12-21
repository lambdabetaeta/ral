use super::*;
use crate::agent::testkit::{TestAgentSpec, take_task, test_agent, trunk};
use crate::record::{Cause, Control, Record, Sender, Status};
use ral_core::data::FOValue;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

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
fn a_join_collects_failures_once_and_keeps_epoch_membership() {
    let parent = trunk(false);
    let mut helper = test_agent(
        &parent.fleet,
        TestAgentSpec::child("helper", parent.address(), parent.mailbox.home().child()),
    )
    .unwrap();
    let handle = helper.mailbox.address().clone();
    take_task(&mut helper.mailbox);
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
    assert!(nursery.owing());
    handle
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    assert!(!nursery.owing());
    handle
        .close(Cause::Ended, None, |id| parent.fleet.registry.get(id))
        .unwrap();
    assert!(!nursery.owing());
    assert!(nursery.holds(handle.id()));
    release.send(()).unwrap();
    assert_eq!(nursery.join(handle.id()), ["helper teardown failed"]);
    assert!(!nursery.holds(handle.id()));
    assert!(nursery.contains(handle.id()));
    assert_eq!(nursery.join_all(), [] as [std::string::String; 0]);
}

#[test]
fn the_root_cut_cancels_both_helpers_before_the_first_join() {
    let parent = trunk(false);
    let first = parent.fresh_child_named("first").unwrap();
    let second = parent.fresh_child_named("second").unwrap();
    let first_address = first.address().clone();
    let second_address = second.address().clone();
    let sibling = second_address.clone();
    let mut nursery = Nursery::default();
    let run = |owner: crate::agent::Agent, other: crate::bus::AgentAddress| {
        Joined::new(std::thread::spawn(move || {
            assert!(owner.address().home().is_cancelled());
            assert!(other.home().is_cancelled());
            Teardown {
                failures: vec![owner.address().name().into()],
            }
        }))
    };
    parent
        .fleet
        .registry
        .exit_root(parent.id(), Cause::Cancelled);
    nursery.adopt(first_address.clone(), run(first, sibling));
    nursery.adopt(second_address, run(second, first_address));
    assert_eq!(nursery.join_all(), ["first", "second"]);
    assert_eq!(nursery.join_all(), [] as [std::string::String; 0]);
}

#[test]
fn newest_name_shadows_retained_old_members() {
    let parent = trunk(false);
    let old = parent.fresh_child_named("helper").unwrap();
    let old_address = old.address().clone();
    old_address
        .close(Cause::Ended, None, |id| parent.fleet.registry.get(id))
        .unwrap();
    drop(old);
    let new = parent.fresh_child_named("helper").unwrap();
    let mut nursery = Nursery::default();
    nursery.retain(old_address.clone());
    nursery.retain(new.address().clone());
    assert!(nursery.contains(old_address.id()));
    assert_eq!(nursery.named("helper").unwrap().id(), new.id());
    assert!(!nursery.holds(new.id()));
    assert!(nursery.named("missing").is_none());
}

#[test]
fn an_uncertified_payment_and_its_notice_precede_a_racing_follow_up() {
    use std::sync::mpsc;
    const WAIT: Duration = Duration::from_secs(5);
    let parent = trunk(false);
    let mut helper = parent.fresh_child_named("helper").unwrap();
    take_task(&mut helper.mailbox);
    let (paused, pausing) = mpsc::channel();
    let (release, released) = mpsc::channel();
    parent.seam().before_sync(move || {
        paused.send(()).unwrap();
        released.recv_timeout(WAIT).unwrap();
        Ok(())
    });
    let (posted, paid) = std::thread::scope(|scope| {
        let payment = scope.spawn(|| {
            helper
                .address()
                .deliver_report(Status::Replied(FOValue::Unit))
                .unwrap();
        });
        pausing.recv_timeout(WAIT).unwrap();
        let pending = parent.address().queued_posts();
        let Some((paid, Status::Replied(FOValue::Unit))) = helper
            .address()
            .inspect(|view| {
                view.status_at()
                    .map(|(line, report)| (line, report.clone()))
            })
            .unwrap()
        else {
            panic!("paid helper")
        };
        let [posted] = pending.as_slice() else {
            panic!("one parent notice")
        };
        assert_eq!(posted.get(), paid);
        assert!(!helper.seam().is_synced());

        let (authoring, authored) = mpsc::channel();
        let (actor, child) = (parent.address(), helper.address());
        let message = scope.spawn(move || {
            actor
                .message(child, "follow up during payment".into(), |accepted| {
                    assert!(accepted);
                    authoring.send(()).unwrap();
                    crate::record::NonEmpty::one(
                        crate::record::Forensic::SystemNote {
                            text: "racing follow-up".into(),
                        }
                        .into(),
                    )
                })
                .unwrap();
        });
        authored.recv_timeout(WAIT).unwrap();
        let queued = child.queued_posts();
        let [follow_up] = queued.as_slice() else {
            panic!("one queued follow-up");
        };
        assert_eq!(follow_up.get(), paid + 1);
        assert!(child.owes());
        assert_eq!(actor.queued_posts(), [*posted]);
        assert!(!helper.seam().is_synced());
        release.send(()).unwrap();
        payment.join().unwrap();
        message.join().unwrap();
        (*posted, paid)
    });
    let reader = parent.seam().reader();
    let (_, commits) = reader.since(None, 0, Some(paid)).unwrap();
    let commit = commits
        .filter_map(|commit| commit.unwrap().1)
        .last()
        .unwrap();
    assert_eq!(commit.number(), posted.get());
    assert!(
        matches!(commit.records().first.value(), Record::Control(Control::Posted(post))
        if matches!(post.sender, Sender::Report { child } if child == helper.id()))
    );
}
