use crate::agent::fleet::ChildThread;
use crate::agent::testkit::{owes, post, take_task, trunk};
use crate::record::Status;
use ral_core::test_helper::eventually;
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
        let (from, to) = (actor.clone(), child.clone());
        std::thread::spawn(move || {
            post(&from.as_owner(), &to, "follow up during payment");
            let _ = sent.send(());
        });
        let blocked = "the follow-up must not wait for the sync";
        eventually(WAIT, || (!child.queued_posts().is_empty()).then_some(())).expect(blocked);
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
    sending.recv_timeout(WAIT).expect("the post returns");
}
