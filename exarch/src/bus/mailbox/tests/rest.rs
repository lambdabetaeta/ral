use super::*;

#[derive(Debug)]
enum Park {
    Clean,
    Dirty,
    Settled,
    Reported,
}

#[test]
fn parking_syncs_only_a_dirty_prefix_including_a_settlement() {
    for park in [Park::Clean, Park::Dirty, Park::Settled, Park::Reported] {
        let dir = OwnDir::for_test("mailbox-park").unwrap();
        let journal = Recorder::create(&dir).unwrap();
        let mut mailbox = recorded_mailbox(Admission::Free, journal.clone());
        let address = mailbox.address();
        let _exchange = match park {
            Park::Settled | Park::Reported => Some(start(&mut mailbox)),
            Park::Clean | Park::Dirty => {
                address.command(Command::Read(Read::Context)).unwrap();
                assert!(matches!(
                    next_command(&mut mailbox),
                    Command::Read(Read::Context)
                ));
                None
            }
        };
        journal.sync().unwrap();
        let before = commits(&journal).count();
        let syncs = journal.sync_count();
        let (lines, budget) = match park {
            Park::Clean => (0, 0),
            Park::Dirty => {
                let _note = journal
                    .emit(Forensic::SystemNote {
                        text: "dirty".into(),
                    })
                    .unwrap();
                (1, 1)
            }
            Park::Settled | Park::Reported => {
                settled(&mut mailbox, false);
                assert_eq!(journal.sync_count(), syncs, "settlement does not park yet");
                if matches!(park, Park::Reported) {
                    publish(&address, ChildStatus::Stopped);
                    assert_eq!(
                        journal.sync_count() - syncs,
                        1,
                        "the report synced both lines"
                    );
                    (2, 1)
                } else {
                    (1, 1)
                }
            }
        };

        assert!(!address.status().unwrap().waiting_for_input);
        let (send, done) = mpsc::channel();
        let owner = std::thread::spawn(move || {
            send.send(matches!(mailbox.next(QUIET), Next::Ended))
                .unwrap();
        });
        let parked = wait_until(|| {
            address
                .0
                .cell
                .try_lock()
                .is_ok_and(|cell| cell.waiting_for_input)
        });
        let early = done.recv_timeout(PARK_POLL * 3);
        address.0.home.cancel(CancelCause::Cancelled);
        address.0.notify();
        assert!(parked, "{park:?}: the owner did not reach its wait");
        assert_eq!(
            early,
            Err(mpsc::RecvTimeoutError::Timeout),
            "{park:?}: the owner left its wait"
        );
        assert!(done.recv_timeout(WAIT).unwrap());
        owner.join().unwrap();
        let log: Vec<_> = commits(&journal).collect();
        assert_eq!(log.len() - before, lines, "{park:?}");
        assert_eq!(journal.sync_count() - syncs, budget, "{park:?}");
        journal.assert_synced_through(log.last().unwrap().number());
    }
}

#[test]
#[allow(
    clippy::redundant_closure_for_method_calls,
    reason = "the method item is not general enough for transact's higher-ranked lifetime"
)]
fn dirty_immediate_work_does_not_sync_before_a_ring_input_command_or_join() {
    let dir = OwnDir::for_test("mailbox-immediate-work").unwrap();
    let journal = Recorder::create(&dir).unwrap();
    let mut mailbox = recorded_mailbox(Admission::Free, journal.clone());
    let address = mailbox.address();
    address.steer("ready".into(), None).unwrap();
    address.command(Command::Read(Read::Context)).unwrap();
    let join = AgentId::new(8);
    address.queue_join(join);
    address.ring("timer".into(), ScheduleId::new(0));
    let before = commits(&journal).count();
    let syncs = journal.sync_count();
    let _note = journal
        .emit(Forensic::SystemNote {
            text: "dirty".into(),
        })
        .unwrap();
    journal.before_sync(|| Err(std::io::Error::other("immediate work must not sync")));

    assert!(matches!(mailbox.next(QUIET), Next::Rung));
    assert_eq!(address.transact(|txn| txn.rung()).unwrap().len(), 1);
    assert!(
        matches!(take_with(&mut mailbox, Then::Job).0, Input::Human { text, .. } if text == "ready")
    );
    assert!(matches!(
        next_command(&mut mailbox),
        Command::Read(Read::Context)
    ));
    assert_eq!(next_join(&mut mailbox), join);
    assert_eq!(
        commits(&journal).count() - before,
        3,
        "only the note and two take lines"
    );
    assert_eq!(journal.sync_count(), syncs);
    assert!(!journal.is_synced());
}

#[test]
fn a_failed_park_sync_ends_without_another_line_or_retry() {
    let dir = OwnDir::for_test("mailbox-failed-park").unwrap();
    let journal = Recorder::create(&dir).unwrap();
    let mut mailbox = recorded_mailbox(Admission::Free, journal.clone());
    let address = mailbox.address();
    let before = commits(&journal).count();
    let syncs = journal.sync_count();
    journal.before_sync(|| Err(std::io::Error::other("cannot sync at park")));
    let (send, done) = mpsc::channel();
    let owner = std::thread::spawn(move || {
        send.send(matches!(mailbox.next(QUIET), Next::Ended))
            .unwrap();
    });
    let ended = done.recv_timeout(WAIT);
    if ended.is_err() {
        address.0.home.cancel(CancelCause::Cancelled);
        address.0.notify();
    }
    assert!(ended.unwrap());
    owner.join().unwrap();
    assert!(!address.is_live());
    assert_eq!(commits(&journal).count(), before);
    assert_eq!(journal.sync_count() - syncs, 1);
    assert!(matches!(
        journal.check_available().unwrap_err().failure(),
        crate::failure::RecordingFailure::Recording {
            stage: crate::failure::RecordingStage::Sync,
            ..
        }
    ));
}
