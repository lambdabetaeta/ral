use super::*;
use crate::agent::testkit::{owes, take_task, trunk};
use crate::record::{Cause, Forensic, NonEmpty, Status};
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
            // Long enough for an owner that does not wait to be seen.
            std::thread::sleep(Duration::from_millis(10));
            done.store(true, Ordering::Release);
            Vec::new()
        }));
        panic!("unwind the owner");
    }));
    assert!(result.is_err());
    assert!(completed.load(Ordering::Acquire));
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
            vec![owner.address().name().into()]
        }))
    };
    parent.fleet.log.exit_root(parent.id(), Cause::Cancelled);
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
    old.mailbox.close(Cause::Ended, None).unwrap();
    drop(old);
    let new = parent.fresh_child_named("helper").unwrap();
    let mut nursery = Nursery::default();
    nursery.retain(old_address.clone());
    nursery.retain(new.address().clone());
    assert!(nursery.children().any(|a| a.id() == old_address.id()));
    assert_eq!(nursery.named("helper").unwrap().id(), new.id());
    assert_eq!(nursery.unjoined_names(), [] as [std::string::String; 0]);
    assert!(nursery.named("missing").is_none());
}

/// A follow-up sent while a payment syncs waits for nothing: it lands on the
/// line after the payment and its notice, and is owed anew.
#[test]
fn an_uncertified_payment_and_its_notice_precede_a_racing_follow_up() {
    use std::sync::mpsc;
    const WAIT: Duration = Duration::from_secs(5);
    let parent = trunk(false);
    let mut helper = parent.fresh_child_named("helper").unwrap();
    take_task(&mut helper.mailbox);
    let (actor, child) = (parent.address().clone(), helper.address().clone());
    let seam = helper.seam().clone();
    let (sent, sending) = mpsc::channel();
    parent.seam().before_sync(move || {
        let paid = child.inspect(|view| view.status_at().unwrap().0).unwrap();
        let (author, authored) = mpsc::channel();
        let (from, to) = (actor.clone(), child.clone());
        std::thread::spawn(move || {
            let outcome = from
                .as_owner()
                .message(&to, "follow up during payment", |_| {
                    author.send(()).unwrap();
                    let text = "racing follow-up".into();
                    NonEmpty::one(Forensic::SystemNote { text }.into())
                });
            let _ = sent.send(outcome.is_ok());
        });
        let blocked = "the follow-up must not wait for the sync";
        authored.recv_timeout(WAIT).expect(blocked);
        let lines = |posts: Vec<crate::record::PostId>| {
            posts.iter().map(|post| post.get()).collect::<Vec<_>>()
        };
        assert_eq!(lines(child.queued_posts()), [paid + 1]);
        assert_eq!(lines(actor.queued_posts()), [paid]);
        assert!(owes(&child) && !seam.is_synced());
        Ok(())
    });
    let reply = Status::Replied(ral_core::data::FOValue::Unit);
    helper.mailbox.deliver_report(reply).unwrap();
    assert!(sending.recv_timeout(WAIT).expect("the message returns"));
}
