use super::*;

#[test]
fn begin_records_one_job_before_its_exchange_records_and_settles_the_same_id() {
    let (dir, record, mut mailbox) = journaled(Admission::Free, "mailbox-job-records");
    let _first = start(&mut mailbox);
    let id = mailbox
        .address()
        .inspect(|view| view.mail().job())
        .unwrap()
        .unwrap();
    let _recorded = record
        .emit(Forensic::SystemNote {
            text: "first exchange".into(),
        })
        .unwrap();
    mailbox.address().steer("mid-job".into(), None).unwrap();
    let (_input, _second) = take_with(&mut mailbox, Then::Job);
    assert_eq!(
        mailbox.address().inspect(|view| view.mail().job()).unwrap(),
        Some(id)
    );
    settled(&mut mailbox, false);
    let records = read_records(&dir.path().join(RECORD)).unwrap();
    let jobs: Vec<_> = records
        .iter()
        .filter(|record| {
            matches!(
                record,
                Record::Control(Control::JobOpened | Control::JobSettled { .. })
                    | Record::Forensic(Forensic::SystemNote { .. })
            )
        })
        .collect();
    assert!(matches!(jobs.as_slice(), [
        Record::Control(Control::JobOpened),
        Record::Forensic(Forensic::SystemNote { text }),
        Record::Control(Control::JobSettled { job, stopped: false }),
    ] if text == "first exchange" && *job == id));
    let opened = commits(&record)
        .into_iter()
        .find(|commit| {
            commit
                .records()
                .iter()
                .any(|record| matches!(record.value(), Record::Control(Control::JobOpened)))
        })
        .unwrap();
    assert_eq!(id, JobId::from(opened.number()));
    assert!(matches!(
        opened.values().as_slice(),
        [
            Record::Control(Control::JobOpened),
            Record::Control(Control::Taken { .. })
        ]
    ));
}

#[test]
fn stop_with_a_stale_id_leaves_the_job_exchange_and_queued_text_unchanged() {
    let mut mailbox = mailbox(Admission::Free);
    let address = mailbox.address().clone();
    let _first = start(&mut mailbox);
    let stale = address.inspect(|view| view.mail().job()).unwrap().unwrap();
    settled(&mut mailbox, false);
    let current = start(&mut mailbox);
    let id = address.inspect(|view| view.mail().job()).unwrap().unwrap();
    assert_ne!(id, stale);
    address.steer("keep".into(), None).unwrap();
    assert_eq!(address.stop(stale).unwrap(), None);
    assert!(!current.is_cancelled());
    assert_eq!(address.queued(), ["keep"]);
    assert_eq!(address.stop(id).unwrap(), Some(vec!["keep".into()]));
    settled(&mut mailbox, true);
}

#[test]
fn stop_winning_or_losing_a_take_syncs_one_line_and_interrupts_its_exchange() {
    for stop_first in [true, false] {
        let (_dir, journal, mut mailbox) = journaled(Admission::Free, "stop-versus-take");
        let address = mailbox.address().clone();
        let first = start(&mut mailbox);
        address.steer("next".into(), None).unwrap();
        let [post]: [_; 1] = address.queued_posts().try_into().unwrap();
        let before = commits(&journal).len();
        let syncs = journal.sync_count();
        let Next::Take { mut hand, exchange } = mailbox.next(QUIET) else {
            panic!("expected input")
        };
        let id = address.inspect(|view| view.mail().job()).unwrap().unwrap();
        if stop_first {
            assert_eq!(address.stop(id).unwrap(), Some(vec!["next".into()]));
            assert!(hand.take(Then::Job, Vec::new()).unwrap().is_none());
        } else {
            let (_, Unit::Input(inputs)) = hand.take(Then::Job, Vec::new()).unwrap().unwrap()
            else {
                panic!("expected taken input")
            };
            assert!(matches!(combined(inputs), Input::Human { text, .. } if text == "next"));
            assert_eq!(journal.sync_count(), syncs);
            assert_eq!(address.stop(id).unwrap(), Some(Vec::new()));
        }
        assert!(hand.front().is_none());
        assert_eq!(address.queued_posts(), [] as [PostId; 0]);
        assert_eq!(exchange.cause(), Some(CancelCause::Interrupted));
        assert!(!first.is_cancelled(), "Stop names the latest exchange only");
        assert_eq!(journal.sync_count() - syncs, 1);
        let lines = commits(&journal).split_off(before);
        let [line] = lines.as_slice() else {
            panic!("expected only the winner's line");
        };
        assert!(matches!((stop_first, line.values().as_slice()),
            (true, [Record::Control(Control::Withdrawn { posts })])
            | (false, [Record::Control(Control::Taken { posts })]) if posts == &NonEmpty::one(post)
        ));
        journal.assert_synced_through(line.number());
        drop(hand);
        settled(&mut mailbox, true);
    }
}

#[test]
fn stop_at_rest_including_after_a_pop_before_begin_is_refused() {
    let mut mailbox = mailbox(Admission::Free);
    let address = mailbox.address().clone();
    assert!(!address.stop_current());
    address.steer("first".into(), None).unwrap();
    let Next::Take { hand, exchange } = mailbox.next(QUIET) else {
        panic!("expected input")
    };
    address.steer("queued".into(), None).unwrap();
    assert!(!address.stop_current());
    assert!(!exchange.is_cancelled());
    assert!(address.inspect(|view| view.mail().job().is_none()).unwrap());
    assert!(
        matches!(take_input(hand, Then::Nothing), Input::Human { text, .. } if text == "first")
    );
    assert_eq!(address.queued(), ["queued"]);
}

#[test]
fn stop_recalls_only_human_text_and_preserves_helpers_and_the_job() {
    let mut mailbox = mailbox(Admission::Free);
    let exchange = start(&mut mailbox);
    let address = mailbox.address().clone();
    let helper_life = address.home().child();
    let helper_exchange = Lease::under(&helper_life);
    let job = address.inspect(|view| view.mail().job()).unwrap();
    let id = job.unwrap();
    address.steer("first".into(), None).unwrap();
    address.post(surface()).unwrap();
    address.steer("second".into(), None).unwrap();
    address.steer("third".into(), None).unwrap();
    address.post(message("peer", false)).unwrap();
    address.post(task("opening task")).unwrap();
    address.post(wakeup(1, "tick")).unwrap();
    assert_eq!(
        address.stop(id).unwrap(),
        Some(vec!["first".into(), "second\nthird".into()])
    );
    assert_eq!(exchange.cause(), Some(CancelCause::Interrupted));
    assert!(address.is_live());
    assert!(!helper_life.is_cancelled());
    assert!(!helper_exchange.is_cancelled());
    assert_eq!(address.inspect(|view| view.mail().job()).unwrap(), job);
    let (_batch, _exchange) = take(&mut mailbox);
    assert!(matches!(
        drain(&mut mailbox).as_slice(),
        [
            Taken::Input(Input::Message(_)),
            Taken::Input(Input::Task(_)),
            Taken::Input(Input::Wakeup { .. })
        ]
    ));
    address
        .post(child(ChildStatus::Replied(FOValue::Unit)))
        .unwrap();
    assert!(matches!(take(&mut mailbox).0, Input::Child { .. }));
    assert_eq!(address.inspect(|view| view.mail().job()).unwrap(), job);
    settled(&mut mailbox, true);
}

#[test]
fn queued_input_after_stop_runs_a_live_exchange_but_settlement_stays_stopped() {
    let mut mailbox = helper();
    let first = start(&mut mailbox);
    let address = mailbox.address().clone();
    let job = address.inspect(|view| view.mail().job()).unwrap();
    address.post(message("follow up", true)).unwrap();
    assert_eq!(address.stop(job.unwrap()).unwrap(), Some(Vec::new()));
    let (input, exchange) = take_with(&mut mailbox, Then::Job);
    assert!(matches!(input, Input::Message(message) if message.from == AgentId::new(7)));
    assert!(first.is_cancelled());
    assert!(!exchange.is_cancelled());
    assert_eq!(address.inspect(|view| view.mail().job()).unwrap(), job);
    settled(&mut mailbox, true);
}

#[test]
fn peer_message_racing_settlement_is_taken_in_the_job_or_refused_at_rest() {
    for _ in 0..32 {
        let mut mailbox = helper();
        let _exchange = start(&mut mailbox);
        let address = mailbox.address().clone();
        let job = address.inspect(|view| view.mail().job()).unwrap();
        let barrier = Barrier::new(2);
        let (posted, next) = std::thread::scope(|scope| {
            let post = scope.spawn(|| {
                barrier.wait();
                address.post(message("peer", false))
            });
            barrier.wait();
            let next = match mailbox.next(QUIET) {
                Next::Take {
                    hand,
                    exchange: _exchange,
                } => Some(take_input(hand, Then::Nothing)),
                Next::Settled { stopped: false, .. } => None,
                _ => panic!("expected take or settlement"),
            };
            (post.join().unwrap(), next)
        });
        match (posted, next) {
            (Ok(()), Some(Input::Message(message))) => {
                assert_eq!(message.text, "peer");
                assert_eq!(address.inspect(|view| view.mail().job()).unwrap(), job);
                settled(&mut mailbox, false);
            }
            (Err(Refused::Resting), None) => {
                assert!(address.inspect(|view| view.mail().job().is_none()).unwrap());
            }
            _ => panic!("a peer post and settlement must linearize under the same lock"),
        }
    }
}

#[test]
fn every_post_kind_racing_settlement_is_taken_in_the_job_or_opens_the_next() {
    type Post = fn(&AgentAddress);
    type Expect = fn(&Input) -> bool;
    let posts: [(Post, Expect); 3] = [
        (
            |address| address.steer("x".into(), None).unwrap(),
            |input| matches!(input, Input::Human { text, .. } if text == "x"),
        ),
        (
            |address| address.post(wakeup(1, "tick")).unwrap(),
            |input| matches!(input, Input::Wakeup { .. }),
        ),
        (
            |address| address.post(surface()).unwrap(),
            |input| matches!(input, Input::Surface { .. }),
        ),
    ];
    for (post, expected) in posts {
        for _ in 0..32 {
            let mut mailbox = mailbox(Admission::Free);
            let _exchange = start(&mut mailbox);
            let address = mailbox.address().clone();
            let job = address.inspect(|view| view.mail().job()).unwrap().unwrap();
            let barrier = Barrier::new(2);
            let next = std::thread::scope(|scope| {
                let poster = scope.spawn(|| {
                    barrier.wait();
                    post(&address);
                });
                barrier.wait();
                let next = match mailbox.next(QUIET) {
                    Next::Take {
                        hand,
                        exchange: _exchange,
                    } => Some(take_input(hand, Then::Job)),
                    Next::Settled { stopped: false, .. } => None,
                    _ => panic!("a post and settlement must linearize under the same lock"),
                };
                poster.join().unwrap();
                next
            });
            if let Some(input) = next {
                assert!(expected(&input));
                assert_eq!(
                    address.inspect(|view| view.mail().job()).unwrap(),
                    Some(job)
                );
                settled(&mut mailbox, false);
            } else {
                let (input, _exchange) = take_with(&mut mailbox, Then::Job);
                assert!(expected(&input), "a post racing settlement is not lost");
                assert_ne!(
                    address.inspect(|view| view.mail().job()).unwrap(),
                    Some(job)
                );
            }
        }
    }
}

#[test]
fn helper_and_parent_traffic_in_both_directions_never_deadlocks() {
    let (done, finished) = mpsc::channel();
    std::thread::spawn(move || {
        for _ in 0..200 {
            let parent = mailbox(Admission::Free);
            let helper = helper_of(&parent);
            let (up, down) = (parent.address(), helper.address());
            let barrier = Barrier::new(4);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    barrier.wait();
                    publish(down, ChildStatus::Replied(FOValue::Unit));
                });
                scope.spawn(|| {
                    barrier.wait();
                    down.end(CancelCause::Cancelled);
                    publish(
                        down,
                        ChildStatus::Failed(crate::record::ChildFailure::Cause(
                            crate::failure::HelperFailure::EndedBeforeReporting,
                        )),
                    );
                });
                scope.spawn(|| {
                    barrier.wait();
                    let _ = down.post(message("follow up", true));
                });
                scope.spawn(|| {
                    barrier.wait();
                    let _ = up.post(child(ChildStatus::Stopped));
                    assert!(up.inspect(|_| ()).is_ok());
                });
            });
        }
        done.send(()).unwrap();
    });
    assert!(
        finished.recv_timeout(Duration::from_secs(30)).is_ok(),
        "report, end and post across a parent and helper lock must not deadlock"
    );
}

#[test]
fn stop_racing_settlement_has_the_same_verdict_as_the_settled_record() {
    for _ in 0..32 {
        let mut mailbox = mailbox(Admission::Free);
        let _exchange = start(&mut mailbox);
        let address = mailbox.address().clone();
        let id = address.inspect(|view| view.mail().job()).unwrap().unwrap();
        let barrier = Barrier::new(2);
        let (stop, next) = std::thread::scope(|scope| {
            let stop = scope.spawn(|| {
                barrier.wait();
                address.stop(id).unwrap()
            });
            barrier.wait();
            let next = mailbox.next(QUIET);
            (stop.join().unwrap(), next)
        });
        assert!(matches!(next, Next::Settled { stopped, .. } if stopped == stop.is_some()));
        assert!(address.inspect(|view| view.mail().job().is_none()).unwrap());
        assert_eq!(address.stop(id).unwrap(), None);
    }
}

#[test]
fn a_failed_job_open_or_settlement_ends_the_bound_life() {
    for fail_on_open in [false, true] {
        let (dir, record, mut mailbox) = journaled(Admission::Free, "mailbox-writer-failure");
        let address = mailbox.address().clone();
        if fail_on_open {
            address.steer("opening input".into(), None).unwrap();
            let pending = address.queued_posts();
            let Next::Take {
                mut hand,
                exchange: _exchange,
            } = mailbox.next(QUIET)
            else {
                panic!("expected input")
            };
            record.fail_after(0);
            assert!(hand.take(Then::Job, Vec::new()).is_err());
            assert!(address.inspect(|view| view.mail().job().is_none()).unwrap());
            assert_eq!(address.queued_posts(), pending);
        } else {
            let _exchange = start(&mut mailbox);
            record.fail_after(0);
        }
        assert!(matches!(mailbox.next(QUIET), Next::Ended));
        assert!(!mailbox.address().is_live());
        assert!(record.check_available().is_err());
        assert!(
            !read_records(&dir.path().join(RECORD))
                .unwrap()
                .iter()
                .any(|record| { matches!(record, Record::Control(Control::JobSettled { .. })) })
        );
    }
}
