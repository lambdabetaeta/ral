use crate::agent::Agent;
use crate::agent::fleet::ChildThread;
use crate::agent::testkit::{owes, take_task, trunk};
use crate::record::{Cause, Forensic, Status};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[test]
fn joined_waits_on_drop_even_during_unwind() {
    let completed = Arc::new(AtomicBool::new(false));
    let done = completed.clone();
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _owned = ChildThread::new(std::thread::spawn(move || {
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
fn helper_of_finds_the_newest_of_a_name_ended_or_not_and_none_from_before_a_clear() {
    let parent = trunk(false);
    let found = |parent: &Agent| {
        let log = &parent.fleet.log;
        log.helper(parent.id(), "helper", |_, live| live).unwrap()
    };
    let old = parent.fresh_child_named("helper").unwrap();
    old.mailbox.close(Cause::Ended, None).unwrap();
    drop(old);
    let new = parent.fresh_child_named("helper").unwrap();
    assert_eq!(found(&parent), Some((new.id(), true)));
    new.mailbox.close(Cause::Ended, None).unwrap();
    assert_eq!(found(&parent), Some((new.id(), false)));
    // A rebind begins an epoch as a clear does.
    let mut parent = parent;
    (parent.mailbox.rebound(String::new(), &mut parent.body.log)).unwrap();
    assert_eq!(found(&parent), None);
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
    let emitter = helper.emitter().clone();
    let (sent, sending) = mpsc::channel();
    parent.emitter().before_sync(move || {
        let paid = child.inspect(|view| view.status_at().unwrap().0).unwrap();
        let (author, authored) = mpsc::channel();
        let (from, to) = (actor.clone(), child.clone());
        std::thread::spawn(move || {
            let outcome = from
                .as_owner()
                .message(&to, "follow up during payment", |_| {
                    author.send(()).unwrap();
                    let text = "racing follow-up".into();
                    Forensic::SystemNote { text }.into()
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
        assert!(owes(&child) && !emitter.is_synced());
        Ok(())
    });
    let reply = Status::Replied(ral_core::data::FOValue::Unit);
    helper.mailbox.deliver_report(reply).unwrap();
    assert!(sending.recv_timeout(WAIT).expect("the message returns"));
}
