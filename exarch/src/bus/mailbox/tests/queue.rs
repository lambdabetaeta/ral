use super::*;

pub(super) fn model_pick() -> crate::provider::Pick {
    crate::provider::Pick::of(&crate::provider::Provider::scripted(
        "queued-model",
        crate::provider::scripted::Script::new(),
    ))
}

#[test]
fn adjacent_human_fragments_coalesce_without_crossing_other_inputs() {
    let mut mailbox = mailbox(Admission::Free);
    let address = mailbox.address();
    address.steer("first α".into(), None).unwrap();
    address.steer(String::new(), None).unwrap();
    address.steer("second β".into(), None).unwrap();
    address.post(wakeup(1, "tick")).unwrap();
    address.steer("third".into(), None).unwrap();
    assert_eq!(address.queued(), ["first α\n\nsecond β", "third"]);
    assert_eq!(depth(&mailbox, Source::User), 2);
    assert!(
        matches!(take(&mut mailbox).0, Input::Human { text, .. } if text == "first α\n\nsecond β")
    );
    assert!(matches!(take(&mut mailbox).0, Input::Wakeup { text, .. } if text == "tick"));
    assert!(matches!(take(&mut mailbox).0, Input::Human { text, .. } if text == "third"));
    assert_eq!(depth(&mailbox, Source::User), 0);
}

#[test]
fn recall_extracts_only_human_text_preserving_other_inputs() {
    let mut mailbox = mailbox(Admission::Free);
    let address = mailbox.address();
    address.steer("first".into(), None).unwrap();
    address.post(wakeup(1, "tick")).unwrap();
    address.steer("second".into(), None).unwrap();
    address.steer("third".into(), None).unwrap();
    address.command(Command::Read(Read::Resources)).unwrap();
    address.post(message("peer", false)).unwrap();
    address.steer("fourth".into(), None).unwrap();
    assert_eq!(
        address.recall().unwrap(),
        ["first", "second\nthird", "fourth"]
    );
    assert_eq!(address.queued(), ["/resources"]);
    let inputs = drain(&mut mailbox);
    assert!(matches!(
        inputs.as_slice(),
        [
            Taken::Input(Input::Wakeup { .. }),
            Taken::Command(Command::Read(Read::Resources)),
            Taken::Input(Input::Message(_))
        ]
    ));
    assert_eq!(address.recall().unwrap(), [] as [String; 0]);
}

#[test]
fn recall_preserves_an_untaken_parent_task_and_its_debt() {
    let dir = OwnDir::for_test("recall-task").unwrap();
    let journal = Recorder::create(&dir).unwrap();
    let mut mailbox = recorded_mailbox(Admission::Parent { idle: WAIT }, journal.clone());
    let address = mailbox.address();
    assert!(!address.status().unwrap().owes);
    address.post(task("first line\nsecond line")).unwrap();
    super::acceptance::replay_is_cell(&mailbox, &journal);
    let pending = address.queued_posts();
    assert_eq!(depth(&mailbox, Source::Message), 1);
    assert!(mailbox.has_input());
    assert_eq!(address.recall().unwrap(), [] as [String; 0]);
    assert_eq!(address.queued(), [] as [String; 0]);
    assert_eq!(address.queued_posts(), pending);
    super::acceptance::replay_is_cell(&mailbox, &journal);
    assert!(address.status().unwrap().owes);
    assert!(matches!(take(&mut mailbox).0,
        Input::Task(message) if message.text == "first line\nsecond line"
            && message.from == AgentId::new(7)));
    assert!(address.status().unwrap().owes);
    super::acceptance::replay_is_cell(&mailbox, &journal);
}

#[test]
fn drain_takes_messages_batches_reads_and_wakeups_until_the_first_rewrite() {
    let mut mailbox = mailbox(Admission::Free);
    let _exchange = start(&mut mailbox);
    let address = mailbox.address();
    address
        .post(message("please inspect the parser", false))
        .unwrap();
    address.post(surface()).unwrap();
    address.post(wakeup(1, "run the tests")).unwrap();
    address.command(Command::Read(Read::Resources)).unwrap();
    let pick = model_pick();
    address.command(Command::Model(pick.clone())).unwrap();
    address.steer("before".into(), None).unwrap();
    address
        .command(Command::Rewrite(Rewrite::Rewind(7)))
        .unwrap();
    address.steer("after".into(), None).unwrap();
    assert!(
        matches!(drain(&mut mailbox).as_slice(), [Taken::Input(Input::Message(message)), Taken::Input(Input::Surface { done: None }), Taken::Input(Input::Wakeup { .. }), Taken::Command(Command::Read(Read::Resources)), Taken::Command(Command::Model(model)), Taken::Input(Input::Human { text, .. })]
        if model == &pick && message.from == AgentId::new(9) && message.from_name == "review"
        && text == "before")
    );
    assert!(mailbox.drain().front().is_none());
    assert!(matches!(
        next_command(&mut mailbox),
        Command::Rewrite(Rewrite::Rewind(7))
    ));
    assert!(matches!(take(&mut mailbox).0, Input::Human { text, .. } if text == "after"));
}

#[test]
fn cancelled_exchange_drains_nothing_but_the_next_exchange_takes_queued_input() {
    let mut mailbox = mailbox(Admission::Free);
    let exchange = start(&mut mailbox);
    let address = mailbox.address();
    address.post(message("resume", false)).unwrap();
    address.post(surface()).unwrap();
    assert!(address.stop_current());
    assert_eq!(exchange.cause(), Some(CancelCause::Interrupted));
    assert!(mailbox.drain().front().is_none());
    let (input, next) = take(&mut mailbox);
    assert!(matches!(input, Input::Message(message) if message.text == "resume"));
    assert!(!next.is_cancelled());
    assert!(matches!(
        drain(&mut mailbox).as_slice(),
        [Taken::Input(Input::Surface { .. })]
    ));
}

#[test]
fn clear_and_its_fence_drop_old_engine_and_helper_inputs_but_keep_typed_input() {
    let mut mailbox = mailbox(Admission::Free);
    let address = mailbox.address();
    address.steer("old".into(), None).unwrap();
    address.post(child(ChildStatus::Stopped)).unwrap();
    address.queue_join(AgentId::new(8));
    address.post(wakeup(1, "tick")).unwrap();
    address.post(surface()).unwrap();
    address.post(message("peer", false)).unwrap();
    address.post(task("opening task")).unwrap();
    address.command(Command::Rewrite(Rewrite::Clear)).unwrap();
    address.steer("new".into(), None).unwrap();
    #[allow(
        clippy::redundant_closure_for_method_calls,
        reason = "the method item is not general enough for transact's higher-ranked lifetime"
    )]
    mailbox.transact(|txn| txn.clear()).unwrap().unwrap();
    assert_eq!(depth(&mailbox, Source::Surface), 1);
    drop(fence(&mailbox));
    assert!(
        matches!(drain(&mut mailbox).as_slice(), [Taken::Input(Input::Human { text, .. }), Taken::Input(Input::Message(message)), Taken::Input(Input::Task(task))]
        if text == "old" && message.text == "peer" && task.text == "opening task")
    );
    assert!(matches!(
        next_command(&mut mailbox),
        Command::Rewrite(Rewrite::Clear)
    ));
    assert!(matches!(take(&mut mailbox).0, Input::Human { text, .. } if text == "new"));
    assert!(address.source_depths().iter().all(|(_, count)| *count == 0));
}

#[test]
fn a_fence_withdraws_an_earlier_worker_line_and_refuses_a_later_stale_line() {
    use crate::record::{Publish, Transient};

    struct PauseLine {
        number: u64,
        reached: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
    }

    impl Publish for PauseLine {
        fn commit(&self, commit: Commit) {
            if commit.number() == self.number {
                self.reached.send(()).unwrap();
                self.release.recv_timeout(WAIT).unwrap();
            }
        }

        fn synced(&self, _: u64) {}
        fn transient(&self, _: Transient) {}
    }

    for post_first in [true, false] {
        let dir = OwnDir::for_test("surface-versus-fence").unwrap();
        let journal = Recorder::create(&dir).unwrap();
        let mailbox = recorded_mailbox(Admission::Free, journal.clone());
        let address = mailbox.address();
        address.steer("keep".into(), None).unwrap();
        let [human]: [_; 1] = address.queued_posts().try_into().unwrap();
        let boundary = commits(&journal).last().unwrap().number();
        let syncs = journal.sync_count();
        let (reached, committing) = mpsc::channel();
        let (proceed, release) = mpsc::channel();
        journal.attach(Box::new(PauseLine {
            number: boundary + 1,
            reached,
            release,
        }));

        let post = |generation, text: &str| {
            address.post_surface(
                generation,
                None,
                vec![Forensic::SystemNote { text: text.into() }.into()],
            );
        };
        let race = |posting| {
            if posting {
                post(0, "old worker");
            } else {
                assert_eq!(fence(&mailbox).1, 1);
            }
        };
        std::thread::scope(|scope| {
            scope.spawn(|| race(post_first));
            committing.recv_timeout(WAIT).unwrap();
            assert!(matches!(
                address.0.cell.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ));
            let (start, started) = mpsc::channel();
            let race = &race;
            scope.spawn(move || {
                start.send(()).unwrap();
                race(!post_first);
            });
            started.recv_timeout(WAIT).unwrap();
            proceed.send(()).unwrap();
        });
        assert_eq!(address.queued_posts(), [human]);
        post(1, "current worker");
        assert_eq!(journal.sync_count(), syncs);

        let lines: Vec<_> = commits(&journal)
            .filter(|line| line.number() > boundary)
            .collect();
        let (old, [fenced, current]) = lines.split_at(usize::from(post_first)) else {
            panic!("expected only the winning worker line, the fence, and the current worker line");
        };
        if let [old] = old {
            assert!(
                matches!(values(old).as_slice(), [Record::Control(Control::Posted(_)),
                Record::Forensic(Forensic::SystemNote { text })] if text == "old worker")
            );
            assert!(
                matches!(values(fenced).as_slice(), [Record::Control(Control::Withdrawn { posts }),
                Record::Forensic(Forensic::SystemNote { text })]
                if posts == &NonEmpty::one(PostId::of(old)) && text == "new engine")
            );
        } else {
            assert!(
                matches!(values(fenced).as_slice(), [Record::Forensic(Forensic::SystemNote { text })]
                if text == "new engine")
            );
        }
        assert!(
            matches!(values(current).as_slice(), [Record::Control(Control::Posted(_)),
            Record::Forensic(Forensic::SystemNote { text })] if text == "current worker")
        );
        assert_eq!(address.queued_posts(), [human, PostId::of(current)]);
    }
}

#[test]
fn source_depths_count_every_kind_without_changing_the_queue() {
    let mut mailbox = mailbox(Admission::Free);
    let address = mailbox.address();
    address.steer("a".into(), None).unwrap();
    address.steer("b".into(), None).unwrap();
    address.post(wakeup(1, "tick")).unwrap();
    address.post(child(ChildStatus::Stopped)).unwrap();
    address.queue_join(AgentId::new(8));
    address.post(message("peer", false)).unwrap();
    address.post(surface()).unwrap();
    address.command(Command::Read(Read::Context)).unwrap();
    address.command(Command::Model(model_pick())).unwrap();
    address.command(Command::Rewrite(Rewrite::Evict)).unwrap();
    assert_eq!(
        address.source_depths(),
        vec![
            (Source::User, 1),
            (Source::Schedule, 1),
            (Source::Agent, 2),
            (Source::Message, 1),
            (Source::Read, 1),
            (Source::Rewrite, 1),
            (Source::Surface, 1),
            (Source::Model, 1),
        ]
    );
    let snapshot = address.source_depths();
    let Next::Take {
        hand,
        exchange: _exchange,
    } = mailbox.next(QUIET)
    else {
        panic!("expected the human run");
    };
    assert_eq!(snapshot, address.source_depths());
    assert!(matches!(take_input(hand, Then::Nothing), Input::Human { text, .. } if text == "a\nb"));
}

#[test]
fn human_peer_and_child_inputs_count_as_prompting() {
    let mut mailbox = mailbox(Admission::Free);
    let address = mailbox.address();
    address.post(surface()).unwrap();
    address.post(wakeup(1, "tick")).unwrap();
    assert!(!mailbox.has_input());
    address.steer("human".into(), None).unwrap();
    assert!(mailbox.has_input());
    assert_eq!(address.recall().unwrap(), ["human"]);
    assert!(!mailbox.has_input());
    address.post(message("peer", false)).unwrap();
    assert!(mailbox.has_input());
    let _drained = drain(&mut mailbox);
    assert!(!mailbox.has_input());
    address.post(child(ChildStatus::Stopped)).unwrap();
    assert!(mailbox.has_input());
}

#[test]
fn ending_refuses_posts_and_ignores_queued_work() {
    let mut mailbox = mailbox(Admission::Free);
    let address = mailbox.address();
    address.steer("queued".into(), None).unwrap();
    address.end(CancelCause::Cancelled);
    assert!(matches!(mailbox.next(QUIET), Next::Ended));
    assert!(matches!(
        address.steer("late".into(), None),
        Err(Refused::Ended)
    ));
    assert_eq!(address.queued(), [] as [String; 0]);
    assert_eq!(address.recall().unwrap(), [] as [String; 0]);
    assert!(!address.release());
    let before = address.source_depths();
    assert_eq!(address.stop(1.into()).unwrap(), None);
    assert!(address.command(Command::Read(Read::Resources)).is_err());
    assert_eq!(address.source_depths(), before);
}

#[test]
fn dropping_the_mailbox_ends_retained_addresses_and_their_exchange() {
    let mut mailbox = mailbox(Admission::Free);
    let address = mailbox.address();
    let weak = address.transact(|txn| txn.weak()).unwrap();
    let exchange = start(&mut mailbox);
    address.steer("pending at drop".into(), None).unwrap();
    let pending = address.queued_posts();
    drop(mailbox);
    assert_eq!(address.queued_posts(), pending);
    assert_eq!(
        address
            .transact(|txn| txn.mail().pending().map(|(id, _)| id).collect::<Vec<_>>())
            .unwrap(),
        pending
    );
    assert!(!address.is_live());
    assert!(exchange.is_cancelled());
    assert!(matches!(address.post(surface()), Err(Refused::Ended)));
    assert!(weak.upgrade().is_some());
    drop(address);
    assert!(weak.upgrade().is_none());
}

#[test]
fn a_parked_owner_observes_ancestor_cancellation() {
    let root = SessionScope::default();
    let mut mailbox =
        configured_mailbox(Admission::Free, Recorder::none(), root.child(), None, false);
    let address = mailbox.address();
    let worker = std::thread::spawn(move || matches!(mailbox.next(QUIET), Next::Ended));
    root.cancel(ral_core::process::RootCause::Cancelled);
    let finished = wait_until(|| worker.is_finished());
    address.end(CancelCause::Cancelled);
    assert!(worker.join().unwrap());
    assert!(
        finished,
        "ancestor cancellation must wake a parked owner within {WAIT:?}"
    );
}
