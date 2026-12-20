use super::*;

fn take_task(mailbox: &mut AgentMailbox) -> Lease {
    assert!(!mailbox.address().owes());
    mailbox.address().post(task("task")).unwrap();
    assert!(mailbox.address().owes());
    let (input, exchange) = take(mailbox);
    assert!(matches!(input, Input::Task(_)));
    exchange
}

#[test]
fn human_prompts_repeatedly_create_debt_only_for_returning_agents() {
    for returns in [false, true] {
        let mut mailbox = configured_mailbox(
            Admission::Free,
            Recorder::none(),
            SessionScope::default().child(),
            None,
            returns,
        );
        let address = mailbox.address().clone();
        assert!(!address.owes());
        for prompt in ["launch prompt", "human follow up", "another prompt"] {
            address.steer(prompt.into(), None).unwrap();
            assert_eq!(address.owes(), returns);
            let (input, _exchange) = take(&mut mailbox);
            assert!(matches!(input, Input::Human { text, .. } if text == prompt));
            assert_eq!(address.owes(), returns);
            publish(&address, ChildStatus::Replied(FOValue::Unit));
            assert!(!address.owes());
        }
    }
}

#[test]
fn a_helpers_task_report_is_published_and_taken_up_in_the_parents_job() {
    for status in [
        ChildStatus::Replied(FOValue::Unit),
        ChildStatus::Failed(crate::record::ChildFailure::Cause(
            crate::failure::HelperFailure::NoReply,
        )),
        ChildStatus::Stopped,
    ] {
        let mut parent = mailbox(Admission::Free);
        let _exchange = start(&mut parent);
        let job = parent.address().inspect(|view| view.mail().job()).unwrap();
        let mut helper = helper_of(&parent);
        let _task = take_task(&mut helper);
        let address = helper.address();
        assert!(address.owes());
        let before = address.elapsed();
        publish(address, status.clone());
        let after = address.elapsed();
        address
            .inspect(|view| {
                assert_eq!(view.report(), Some(&status));
                assert!(!view.owes());
                assert!(!view.working());
            })
            .unwrap();
        assert!(
            matches!(take(&mut parent).0, Input::Child { id, name, status: received, elapsed }
            if id == AgentId::new(8) && Arc::ptr_eq(&name, address.name_arc())
                && received == status && (before..=after).contains(&elapsed))
        );
        assert_eq!(
            parent.address().inspect(|view| view.mail().job()).unwrap(),
            job
        );
        settled(&mut parent, false);
    }
}

#[test]
fn a_follow_up_crossing_a_report_keeps_owing_until_the_follow_up_reports() {
    for _ in 0..32 {
        let mut parent = mailbox(Admission::Free);
        let _exchange = start(&mut parent);
        let mut helper = helper_of(&parent);
        let _task = take_task(&mut helper);
        let _helper_exchange = start(&mut helper);
        let address = helper.address().clone();
        let barrier = Barrier::new(2);
        std::thread::scope(|scope| {
            let follow_up = scope.spawn(|| {
                barrier.wait();
                address.post(message("follow up", true)).unwrap();
            });
            barrier.wait();
            publish(&address, ChildStatus::Replied(FOValue::Unit));
            follow_up.join().unwrap();
        });
        assert!(address.owes());
        assert!(matches!(
            take(&mut parent).0,
            Input::Child {
                status: ChildStatus::Replied(_),
                ..
            }
        ));
        let (input, _exchange) = take(&mut helper);
        assert!(matches!(input, Input::Message(message) if message.text == "follow up"));
        assert!(address.owes(), "taking input does not discharge its report");
        publish(&address, ChildStatus::Stopped);
        assert!(!address.owes());
        assert!(matches!(
            take(&mut parent).0,
            Input::Child {
                status: ChildStatus::Stopped,
                ..
            }
        ));
        settled(&mut parent, false);
    }
}

#[test]
fn a_crossing_follow_up_keeps_the_parent_job_open_until_its_report_wakes_it() {
    let mut parent = mailbox(Admission::Free);
    let _exchange = start(&mut parent);
    let parent_address = parent.address().clone();
    let job = parent_address.inspect(|view| view.mail().job()).unwrap();
    let mut helper = helper_of(&parent);
    let address = helper.address().clone();
    address.post(message("follow up", true)).unwrap();
    publish(&address, ChildStatus::Replied(FOValue::Unit));
    let (_report, _exchange) = take(&mut parent);
    let (_follow_up, _exchange) = take(&mut helper);
    let next = std::thread::scope(|scope| {
        let worker = scope.spawn(|| match parent.next(address.owes()) {
            Next::Take {
                hand,
                exchange: _exchange,
            } => Some(take_input(hand, Then::Nothing)),
            _ => None,
        });
        let waiting = wait_until(|| parent_address.inspect(View::busy).unwrap());
        let still_open = parent_address.inspect(|view| view.mail().job()).unwrap() == job
            && !worker.is_finished();
        publish(&address, ChildStatus::Stopped);
        let finished = wait_until(|| worker.is_finished());
        if !finished {
            parent_address.end(CancelCause::Cancelled);
        }
        let next = worker.join().unwrap();
        assert!(waiting);
        assert!(still_open);
        assert!(finished);
        next
    });
    assert!(matches!(
        next,
        Some(Input::Child {
            status: ChildStatus::Stopped,
            ..
        })
    ));
    assert_eq!(
        parent_address.inspect(|view| view.mail().job()).unwrap(),
        job
    );
    settled(&mut parent, false);
}

#[test]
fn queued_parent_messages_keep_owing_through_multiple_reports() {
    let mut parent = mailbox(Admission::Free);
    let _exchange = start(&mut parent);
    let mut helper = helper_of(&parent);
    let address = helper.address().clone();
    assert!(!address.owes());
    address.post(message("first", true)).unwrap();
    assert!(address.owes());
    address.post(message("second", true)).unwrap();
    publish(&address, ChildStatus::Replied(FOValue::Unit));
    assert!(address.owes());
    let (_input, _exchange) = take(&mut helper);
    publish(&address, ChildStatus::Stopped);
    assert!(address.owes());
    let (_input, _exchange) = take(&mut helper);
    publish(
        &address,
        ChildStatus::Failed(crate::record::ChildFailure::Cause(
            crate::failure::HelperFailure::NoReply,
        )),
    );
    assert!(!address.owes());
    assert_eq!(depth(&parent, Source::Agent), 3);
}

#[test]
fn a_parent_waking_after_report_publication_cannot_settle_with_its_report_unread() {
    for _ in 0..32 {
        let mut parent = mailbox(Admission::Free);
        let parent_address = parent.address().clone();
        let _exchange = start(&mut parent);
        let mut helper = helper_of(&parent);
        let _task = take_task(&mut helper);
        let address = helper.address();
        let barrier = Barrier::new(2);
        let next = std::thread::scope(|scope| {
            let reporting = scope.spawn(|| {
                barrier.wait();
                publish(address, ChildStatus::Replied(FOValue::Unit));
            });
            barrier.wait();
            let owing = address.owes();
            let owner = &mut parent;
            let worker = scope.spawn(move || match owner.next(owing) {
                Next::Take {
                    hand,
                    exchange: _exchange,
                } => Some(take_input(hand, Then::Nothing)),
                _ => None,
            });
            reporting.join().unwrap();
            let finished = wait_until(|| worker.is_finished());
            if !finished {
                parent_address.end(CancelCause::Cancelled);
            }
            let next = worker.join().unwrap();
            assert!(finished, "publishing a report must wake the parent");
            next
        });
        assert!(matches!(next, Some(Input::Child { .. })));
        assert!(
            parent_address
                .inspect(|view| view.mail().job().is_some())
                .unwrap()
        );
        settled(&mut parent, false);
    }
}

#[test]
fn an_ended_helper_can_still_publish_the_failure_it_owes() {
    let mut parent = mailbox(Admission::Free);
    let _exchange = start(&mut parent);
    let mut helper = helper_of(&parent);
    let _task = take_task(&mut helper);
    let address = helper.address();
    publish(address, ChildStatus::Replied(FOValue::Unit));
    let (_input, _exchange) = take(&mut parent);
    address.post(message("queued follow up", true)).unwrap();
    address.end_life();
    let status = ChildStatus::Failed(crate::record::ChildFailure::Cause(
        crate::failure::HelperFailure::EndedBeforeReporting,
    ));
    publish(address, status.clone());
    assert!(
        matches!(take(&mut parent).0, Input::Child { status: ChildStatus::Failed(reason), .. } if reason == crate::record::ChildFailure::Cause(crate::failure::HelperFailure::EndedBeforeReporting))
    );
    address
        .inspect(|view| assert_eq!(view.report(), Some(&status)))
        .unwrap();
}

#[test]
fn a_human_resuming_a_helper_publishes_status_without_notifying_its_parent() {
    for admission in [
        Admission::Free,
        Admission::Gated,
        Admission::Parent { idle: WAIT },
    ] {
        let mut parent = mailbox(admission);
        let mut helper = helper_of(&parent);
        let _task = take_task(&mut helper);
        let address = helper.address().clone();
        publish(&address, ChildStatus::Replied(FOValue::Unit));
        let (_task_report, _exchange) = take(&mut parent);
        assert!(!address.inspect(View::working).unwrap());
        address.steer("human follow up".into(), None).unwrap();
        assert!(!address.owes());
        let (_input, _exchange) = take_with(&mut helper, Then::Job);
        assert!(address.inspect(View::working).unwrap());
        assert!(!address.owes());
        publish(&address, ChildStatus::Stopped);
        settled(&mut helper, false);
        address
            .inspect(|view| {
                assert_eq!(view.report(), Some(&ChildStatus::Stopped));
                assert!(!view.working());
            })
            .unwrap();
        assert_eq!(depth(&parent, Source::Agent), 0);
        assert!(
            parent
                .address()
                .inspect(|view| view.mail().job().is_none())
                .unwrap()
        );
    }
}

#[test]
fn peer_messages_in_a_working_helper_do_not_create_a_parent_obligation() {
    let mut parent = mailbox(Admission::Free);
    let mut helper = helper_of(&parent);
    let _task = take_task(&mut helper);
    publish(helper.address(), ChildStatus::Replied(FOValue::Unit));
    let (_input, _exchange) = take(&mut parent);
    let _exchange = start(&mut helper);
    let address = helper.address();
    address.post(message("peer", false)).unwrap();
    assert!(!address.owes());
    publish(address, ChildStatus::Stopped);
    assert_eq!(depth(&parent, Source::Agent), 0);
    address
        .inspect(|view| assert_eq!(view.report(), Some(&ChildStatus::Stopped)))
        .unwrap();
}

#[test]
fn reporting_to_an_ended_parent_still_updates_the_helpers_published_status() {
    let parent = mailbox(Admission::Free);
    let helper = helper_of(&parent);
    parent.address().end_life();
    publish(helper.address(), ChildStatus::Stopped);
    helper
        .address()
        .inspect(|view| {
            assert_eq!(view.report(), Some(&ChildStatus::Stopped));
            assert!(!view.owes());
        })
        .unwrap();
}
