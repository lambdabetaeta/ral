use super::wakeups::park;
use super::*;

fn last(journal: &Recorder) -> u64 {
    journal.run().written().unwrap().commit
}

#[test]
fn external_posts_commands_and_nonempty_withdrawals_sync_outside_the_cell() {
    let (_dir, journal, mut mailbox) = journaled(Admission::Free, "mailbox-sync-boundaries");
    let address = mailbox.address().clone();
    let witness = || {
        let observing = address.clone();
        journal.before_sync(move || {
            observing.inspect(|_| ()).unwrap();
            Ok(())
        });
    };
    witness();
    address.steer("first".into(), None).unwrap();
    journal.assert_synced_through(last(&journal));
    witness();
    address.command(Command::Read(Read::Resources)).unwrap();
    journal.assert_synced_through(last(&journal));
    witness();
    assert_eq!(address.recall().unwrap(), ["first"]);
    journal.assert_synced_through(last(&journal));
    assert!(matches!(
        next_command(&mut mailbox),
        Command::Read(Read::Resources)
    ));
    let exchange = start(&mut mailbox);
    address.steer("withdraw".into(), None).unwrap();
    let job = address.inspect(|view| view.mail().job()).unwrap().unwrap();
    witness();
    assert_eq!(address.stop(job).unwrap(), Some(vec!["withdraw".into()]));
    journal.assert_synced_through(last(&journal));
    assert!(exchange.is_cancelled());
    let before = journal.sync_count();
    assert_eq!(address.stop(job).unwrap(), Some(Vec::new()));
    assert_eq!(address.recall().unwrap(), [] as [std::string::String; 0]);
    assert_eq!(journal.sync_count(), before);
}

#[test]
fn post_sync_failure_is_queued_possibly_read_and_never_safe_to_resend() {
    let (_dir, journal, mailbox) = journaled(Admission::Free, "post-unsynced");
    let address = mailbox.address();
    journal.before_sync(|| Err(std::io::Error::other("injected sync failure")));
    let error = address.steer("accepted".into(), None).unwrap_err();
    assert!(matches!(error, Refused::Unsynced(_)));
    assert!(error.to_string().contains("do not automatically resend"));
    assert!(!address.is_live());
    assert_eq!(address.queued_posts().len(), 1);
    assert!(address.recall().is_err());
    assert!(address.stop(1.into()).is_err());
}

#[test]
fn recall_and_stop_do_not_swallow_failed_withdrawal_sync() {
    for stop in [false, true] {
        let (_dir, journal, mut mailbox) = journaled(Admission::Free, "withdraw-unsynced");
        let exchange = start(&mut mailbox);
        let address = mailbox.address();
        address.steer("queued".into(), None).unwrap();
        journal.before_sync(|| Err(std::io::Error::other("withdraw sync failed")));
        if stop {
            let job = address.inspect(|view| view.mail().job()).unwrap().unwrap();
            assert!(address.stop(job).is_err());
            assert!(exchange.is_cancelled());
        } else {
            assert!(address.recall().is_err());
        }
        assert_eq!(address.queued_posts(), []);
    }
}

#[test]
fn payment_has_installed_both_sides_before_its_single_sync() {
    let (_dir, journal, parent) = journaled(Admission::Free, "payment-sync");
    let mut helper = helper_of(parent.address(), "report", WAIT);
    let _task = take(&mut helper);
    let addressed_parent = parent.address().clone();
    let addressed_child = helper.address().clone();
    let written = last(&journal) + 1;
    journal.before_sync(move || {
        assert_eq!(
            addressed_child
                .inspect(|view| view.status_at().unwrap().0)
                .unwrap(),
            written
        );
        assert_eq!(addressed_parent.queued_posts().len(), 1);
        Ok(())
    });
    let boundaries = journal.sync_count();
    helper
        .address()
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    journal.assert_synced_through(written);
    assert_eq!(journal.sync_count(), boundaries + 1);
}

#[test]
fn failed_payment_sync_neither_reverses_nor_duplicates_the_notice() {
    let (_dir, journal, parent) = journaled(Admission::Free, "payment-unsynced");
    let mut helper = helper_of(parent.address(), "report", WAIT);
    let _task = take(&mut helper);
    journal.before_sync(|| Err(std::io::Error::other("payment sync failed")));
    assert!(
        helper
            .address()
            .deliver_report(Status::Replied(FOValue::Unit))
            .is_err()
    );
    assert_eq!(parent.address().queued_posts().len(), 1);
    assert!(helper.address().deliver_report(Status::Stopped).is_err());
    assert_eq!(parent.address().queued_posts().len(), 1);
}

#[test]
fn a_panic_during_a_sync_wakes_every_waiter_with_the_failure() {
    let (_dir, journal, root) = journaled(Admission::Free, "sync-panic");
    // Longer than `WAIT`, so that no expiry stands in for a wake.
    let mut helper = helper_of(root.address(), "parked", Duration::from_secs(3600));
    drop(take(&mut helper));
    helper.address().0.journal.certify().unwrap();
    let writer = helper_of(root.address(), "writer", WAIT);
    let run = root.address().0.journal.run().clone();
    let parked = [root, helper].map(|owner| park(owner, |next| matches!(next, Next::Ended)));

    let line = writer
        .address()
        .0
        .journal
        .emit(Forensic::Cancelled)
        .unwrap()
        .locus()
        .seq()
        .commit();
    let (enter, entered) = mpsc::channel();
    let (leave, left) = mpsc::channel();
    journal.before_sync(move || {
        enter.send(()).unwrap();
        left.recv_timeout(WAIT).expect("told to panic");
        panic!("injected sync panic")
    });
    let certify = || {
        let run = run.clone();
        let (send, done) = mpsc::channel();
        std::thread::spawn(move || send.send(run.certify(line)));
        done
    };
    let syncing = certify();
    entered.recv_timeout(WAIT).expect("the sync did not start");
    // Each is either waiting on the sync or yet to arrive.
    let waiting = [certify(), certify()];
    leave.send(()).unwrap();

    assert!(matches!(
        syncing.recv_timeout(WAIT),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
    for waiter in waiting {
        let Err(Unavailable::Failed(failure)) =
            waiter.recv_timeout(WAIT).expect("a certify waiter hung")
        else {
            panic!("an unsynced line must not certify");
        };
        assert!(matches!(
            failure.cause(),
            Cause::Recording(RecordingFailure::Recording {
                stage: RecordingStage::Sync,
                ..
            })
        ));
    }
    for woken in parked {
        assert!(woken().1);
    }
}
