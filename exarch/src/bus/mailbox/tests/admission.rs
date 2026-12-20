use super::*;

#[test]
fn a_gated_root_holds_text_but_runs_commands_before_release() {
    let mut mailbox = mailbox(Admission::Gated);
    let address = mailbox.address().clone();
    address.steer("held".into(), None).unwrap();
    address.command(Command::Read(Read::Resources)).unwrap();
    assert!(matches!(
        next_command(&mut mailbox),
        Command::Read(Read::Resources)
    ));
    assert_eq!(address.queued(), ["held"]);
    assert!(address.inspect(|view| view.mail().job().is_none()).unwrap());
    assert!(address.release());
    assert!(
        matches!(take_with(&mut mailbox, Then::Job).0, Input::Human { text, .. } if text == "held")
    );
    settled(&mut mailbox, false);
    address.steer("second job".into(), None).unwrap();
    let (send, recv) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let input = match mailbox.next(QUIET) {
            Next::Take {
                hand,
                exchange: _exchange,
            } => Some(take_input(hand, Then::Nothing)),
            _ => None,
        };
        send.send(input).unwrap();
    });
    let parked = wait_until(|| address.inspect(View::waiting_for_input).unwrap());
    let held = recv.try_recv();
    let released = address.release();
    let next = recv.recv_timeout(WAIT);
    address.end(CancelCause::Cancelled);
    worker.join().unwrap();
    assert!(parked, "the held owner must park awaiting a release");
    assert!(matches!(held, Err(mpsc::TryRecvError::Empty)));
    assert!(released);
    assert!(matches!(next.unwrap(), Some(Input::Human { text, .. }) if text == "second job"));
}

#[test]
fn release_cannot_revive_an_ended_gated_root() {
    let mut mailbox = mailbox(Admission::Gated);
    let address = mailbox.address();
    address.steer("held".into(), None).unwrap();
    address.end(CancelCause::Cancelled);

    assert!(!address.release());
    assert!(matches!(mailbox.next(QUIET), Next::Ended));
}

#[test]
fn quiet_inputs_bypass_every_admission_without_consuming_release_or_opening_jobs() {
    for admission in [
        Admission::Free,
        Admission::Gated,
        Admission::Parent { idle: WAIT },
    ] {
        let mut mailbox = mailbox(admission);
        let address = mailbox.address().clone();
        address
            .post(wakeup(1, "held for parent admission"))
            .unwrap();
        address.post(child(ChildStatus::Stopped)).unwrap();
        address.queue_join(AgentId::new(8));
        address.command(Command::Rewrite(Rewrite::Evict)).unwrap();
        if admission == Admission::Free {
            assert!(matches!(take(&mut mailbox).0, Input::Wakeup { .. }));
        }
        assert!(matches!(take(&mut mailbox).0, Input::Child { .. }));
        assert_eq!(next_join(&mut mailbox), AgentId::new(8));
        assert!(matches!(
            next_command(&mut mailbox),
            Command::Rewrite(Rewrite::Evict)
        ));
        assert!(address.inspect(|view| view.mail().job().is_none()).unwrap());
        if admission != Admission::Free {
            assert_eq!(depth(&mailbox, Source::Schedule), 1);
        }
    }
}

#[test]
fn quiet_inputs_leave_an_existing_gate_release_for_the_next_accepted_prompt() {
    let mut mailbox = mailbox(Admission::Gated);
    let address = mailbox.address().clone();
    assert!(address.release());
    address.post(child(ChildStatus::Stopped)).unwrap();
    assert!(matches!(take(&mut mailbox).0, Input::Child { .. }));
    address.steer("accepted".into(), None).unwrap();
    assert!(
        matches!(take_with(&mut mailbox, Then::Job).0, Input::Human { text, .. } if text == "accepted")
    );
    settled(&mut mailbox, false);
    assert!(!address.inspect(|view| view.cell.released).unwrap());
}

#[test]
fn resting_helpers_refuse_peers_and_resume_on_their_parent_or_the_human() {
    for parent in [false, true] {
        let mut mailbox = helper();
        let address = mailbox.address().clone();
        publish(&address, ChildStatus::Replied(FOValue::Unit));
        assert!(!address.inspect(View::working).unwrap());
        assert!(matches!(
            address.post(message("peer", false)),
            Err(Refused::Resting)
        ));
        address.post(wakeup(1, "held")).unwrap();
        if parent {
            address.post(message("parent", true)).unwrap();
            assert!(address.owes());
        } else {
            address.steer("human".into(), None).unwrap();
            assert!(!address.owes());
        }
        let Next::Take {
            hand,
            exchange: _exchange,
        } = mailbox.next(QUIET)
        else {
            panic!("expected input")
        };
        assert!(address.inspect(|view| view.mail().job().is_none()).unwrap());
        let input = take_input(hand, Then::Job);
        assert!(matches!(
            (parent, input),
            (true, Input::Message(_)) | (false, Input::Human { .. })
        ));
        assert!(address.inspect(View::working).unwrap());
        assert!(address.post(message("peer while working", false)).is_ok());
        assert!(matches!(take(&mut mailbox).0, Input::Wakeup { .. }));
        assert!(
            matches!(take(&mut mailbox).0, Input::Message(message) if message.from == AgentId::new(9))
        );
        settled(&mut mailbox, false);
        assert!(matches!(
            address.post(message("resting peer", false)),
            Err(Refused::Resting)
        ));
    }
}

#[test]
fn a_resting_helper_times_out_and_refuses_later_input() {
    let idle = Duration::from_millis(25);
    let started = Instant::now();
    let mut mailbox = mailbox(Admission::Parent { idle });
    let address = mailbox.address().clone();
    address.post(wakeup(1, "held")).unwrap();
    let worker = std::thread::spawn(move || matches!(mailbox.next(QUIET), Next::Ended));
    let finished = wait_until(|| worker.is_finished());
    let cause = address.home().cause();
    address.end(CancelCause::Cancelled);
    assert!(worker.join().unwrap());
    assert!(finished, "a resting helper must enforce its idle deadline");
    assert!(started.elapsed() >= idle);
    assert_eq!(cause, Some(CancelCause::TimedOut));
    assert!(matches!(
        address.post(message("too late", true)),
        Err(Refused::Ended)
    ));
}

#[test]
fn idle_expiry_does_not_end_an_open_job_before_it_settles() {
    let mut mailbox = mailbox(Admission::Parent {
        idle: Duration::ZERO,
    });
    let _exchange = start(&mut mailbox);
    settled(&mut mailbox, false);
    assert!(mailbox.address().is_live());
    assert!(matches!(mailbox.next(QUIET), Next::Ended));
    assert_eq!(
        mailbox.address().home().cause(),
        Some(CancelCause::TimedOut)
    );
}

#[test]
fn a_parent_message_racing_the_idle_limit_is_taken_or_refused_ended() {
    for _ in 0..32 {
        let mut mailbox = mailbox(Admission::Parent {
            idle: Duration::ZERO,
        });
        let address = mailbox.address().clone();
        let barrier = Barrier::new(2);
        let (posted, next) = std::thread::scope(|scope| {
            let post = scope.spawn(|| {
                barrier.wait();
                address.post(message("at the deadline", true))
            });
            barrier.wait();
            let next = mailbox.next(QUIET);
            (post.join().unwrap(), next)
        });
        match (posted, next) {
            (Ok(()), Next::Take { hand, exchange }) => {
                assert!(
                    matches!(take_input(hand, Then::Job), Input::Message(message) if message.text == "at the deadline")
                );
                assert!(!exchange.is_cancelled());
                assert!(address.inspect(|view| view.mail().job().is_some()).unwrap());
            }
            (Err(Refused::Ended), Next::Ended) => {
                assert_eq!(address.home().cause(), Some(CancelCause::TimedOut));
            }
            _ => panic!("idle expiry and posting must linearize under the same lock"),
        }
    }
}

#[test]
fn waiting_for_input_and_busy_distinguish_human_wait_from_pending_helpers() {
    for (pending, schedules) in [(false, false), (true, false), (false, true)] {
        let mut mailbox = configured_mailbox(
            Admission::Free,
            Recorder::none(),
            SessionScope::default().child(),
            None,
            schedules,
        );
        if schedules {
            mailbox
                .transact(|txn| {
                    txn.commit(
                        NonEmpty::one(Control::Scheduled {
                            label: "waiting".into(),
                            schedule: Schedule {
                                prompt: "wake".into(),
                                trigger: "after 1h".into(),
                                cron: None,
                                next_unix_ms: 3_600_000,
                                fires: 0,
                                origin: ScheduleOrigin::Agent,
                            },
                        }),
                        Vec::new(),
                    )
                    .map(drop)
                })
                .unwrap()
                .unwrap();
        }
        let address = mailbox.address().clone();
        let _exchange = start(&mut mailbox);
        let job = address.inspect(|view| view.mail().job()).unwrap();
        if !pending && !schedules {
            settled(&mut mailbox, false);
        }
        let worker = std::thread::spawn(move || {
            let input = match mailbox.next(pending) {
                Next::Take {
                    hand,
                    exchange: _exchange,
                } => Some(take_input(hand, Then::Nothing)),
                _ => None,
            };
            (input, mailbox)
        });
        let waiting = wait_until(|| {
            address
                .inspect(|view| {
                    view.busy() == pending && view.waiting_for_input() == (!pending && !schedules)
                })
                .unwrap()
        });
        address.steer("resume".into(), None).unwrap();
        let finished = wait_until(|| worker.is_finished());
        address.end(CancelCause::Cancelled);
        let (next, _mailbox) = worker.join().unwrap();
        assert!(waiting);
        assert!(finished);
        assert!(matches!(next, Some(Input::Human { text, .. }) if text == "resume"));
        if pending || schedules {
            assert_eq!(address.inspect(|view| view.mail().job()).unwrap(), job);
        }
    }
}
