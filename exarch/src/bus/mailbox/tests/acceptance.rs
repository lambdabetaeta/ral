use super::*;
use std::panic::{AssertUnwindSafe, catch_unwind};

fn queue_is_mail(address: &AgentAddress) {
    let queued = address.queued_posts();
    address
        .inspect(|view| assert!(view.mail().pending().map(|(id, _)| id).eq(queued)))
        .unwrap();
}

#[test]
fn queue_restoration_matches_the_fold_after_takes_recalls_and_unwinds() {
    let (_dir, journal, mut root) = journaled(Admission::Free, "mailbox-queue-oracle");
    let address = root.address().clone();
    let _exchange = start(&mut root);
    for round in 0..40 {
        address
            .steer(format!("first {round}"), Some("preface".into()))
            .unwrap();
        address.command(Command::Read(Read::Resources)).unwrap();
        address.steer(format!("later {round}"), None).unwrap();
        queue_is_mail(&address);
        let mut hand = root.drain();
        queue_is_mail(&address);
        if round % 2 == 0 {
            let _ = hand.take(Then::Nothing, Vec::new()).unwrap().unwrap();
        } else {
            address.recall().unwrap();
        }
        queue_is_mail(&address);
        drop(hand);
        drop(drain(&mut root));
        queue_is_mail(&address);
        let slices = commits(&journal);
        let replayed = ControlState::replay_for_test(slices.iter().flat_map(Commit::records));
        address
            .inspect(|view| assert_eq!(view.cell.control, replayed))
            .unwrap();
    }
}

#[test]
fn a_join_does_not_split_a_human_run() {
    let mut root = mailbox(Admission::Free);
    let address = root.address().clone();
    address.steer("first".into(), None).unwrap();
    address.queue_join(AgentId::new(19));
    address.steer("second".into(), None).unwrap();
    assert!(matches!(take(&mut root).0, Input::Human { text, .. } if text == "first\nsecond"));
    let Next::Hand(mut hand) = next(&mut root, false) else {
        panic!("expected join")
    };
    assert_eq!(hand.join().unwrap(), Some(AgentId::new(19)));
}

#[test]
fn a_poisoned_cell_cuts_its_root_without_appending() {
    let parent = mailbox(Admission::Free);
    let child = helper_of(parent.address(), "pending", WAIT);
    let child = child.address();
    let before = child.0.journal.run().written().unwrap();
    assert!(
        catch_unwind(AssertUnwindSafe(
            || child.transact(|_| panic!("cell unwind"))
        ))
        .is_err()
    );
    assert!(!parent.address().is_live());
    assert!(matches!(child.inspect(|_| ()), Err(Unavailable::Ended)));
    assert!(matches!(
        child.0.journal.fault().unwrap().cause(),
        Cause::Recording(RecordingFailure::CellPoisoned(_))
    ));
    assert_eq!(child.0.journal.run().written().unwrap(), before);
    assert!(matches!(
        parent.address().steer("refused".into(), None),
        Err(Refused::Ended)
    ));
}

#[test]
fn dismissal_reports_the_written_decision_before_sync_failure() {
    let (_dir, journal, parent) = journaled(Admission::Free, "dismiss-written-uncertain");
    let actor = parent.address();
    let child = helper_of(actor, "pending", WAIT);
    let helper = child.address();
    journal.before_sync(|| Err(std::io::Error::other("dismissal sync failed")));
    let mut committed = false;
    let result = actor.dismiss(
        helper,
        |_| rows("dismiss"),
        |_| None,
        || {
            assert!(!helper.is_live());
            assert!(helper.0.journal.closed_at().is_some());
            assert!(actor.inspect(|_| ()).is_ok());
            committed = true;
        },
    );
    assert!(committed);
    assert!(matches!(result, Err(Unavailable::Failed(_))));
}

#[test]
fn inspection_does_not_notify_but_poison_does() {
    let root = mailbox(Admission::Free);
    let address = root.address();
    let notifications = || address.0.notifications.load(Ordering::Relaxed);
    let before = notifications();
    address.inspect(|_| ()).unwrap();
    assert_eq!(notifications(), before);
    assert!(catch_unwind(AssertUnwindSafe(|| address.inspect(|_| panic!("unwind")))).is_err());
    assert!(notifications() > before);
}

#[cfg(debug_assertions)]
#[test]
fn a_locked_helper_cannot_enter_its_parent_cell() {
    let parent = mailbox(Admission::Free);
    let child = helper_of(parent.address(), "pending", WAIT);
    let entered = catch_unwind(AssertUnwindSafe(|| {
        child
            .address()
            .inspect(|_| parent.address().inspect(|_| ()))
    }));
    assert!(entered.is_err());
}

#[test]
fn acquiring_and_releasing_during_an_existing_unwind_does_not_poison() {
    struct Inspect<'a>(&'a AgentAddress);
    impl Drop for Inspect<'_> {
        fn drop(&mut self) {
            assert!(self.0.inspect(|_| ()).is_ok());
        }
    }
    let root = mailbox(Admission::Free);
    let address = root.address();
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let _inspect = Inspect(address);
            panic!("before lock");
        }))
        .is_err()
    );
    assert!(address.is_live());
}
