use super::*;

fn take_task(mailbox: &mut AgentMailbox) -> Lease {
    assert!(!mailbox.address().status().unwrap().owes);
    mailbox.address().post(task("task")).unwrap();
    assert!(mailbox.address().status().unwrap().owes);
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
        let address = mailbox.address();
        assert!(!address.status().unwrap().owes);
        for prompt in ["launch prompt", "human follow up", "another prompt"] {
            address.steer(prompt.into(), None).unwrap();
            assert_eq!(address.status().unwrap().owes, returns);
            let (input, _exchange) = take(&mut mailbox);
            assert!(matches!(input, Input::Human { text, .. } if text == prompt));
            assert_eq!(address.status().unwrap().owes, returns);
            publish(&address, ChildStatus::Replied(FOValue::Unit));
            assert!(!address.status().unwrap().owes);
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
        let job = parent.address().status().unwrap().job;
        let mut helper = helper_of(&parent);
        let _task = take_task(&mut helper);
        let address = helper.address();
        assert!(address.status().unwrap().owes);
        publish(&address, status.clone());
        assert_eq!(address.status().unwrap().report, Some(status.clone()));
        assert!(!address.status().unwrap().owes);
        assert!(!address.status().unwrap().working());
        assert!(
            matches!(take(&mut parent).0, Input::Child { id, name, status: received, elapsed }
            if id == AgentId::new(8) && &*name == "helper" && received == status && elapsed == Duration::from_secs(2))
        );
        assert_eq!(parent.address().status().unwrap().job, job);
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
        let address = helper.address();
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
        assert!(address.status().unwrap().owes);
        assert!(matches!(
            take(&mut parent).0,
            Input::Child {
                status: ChildStatus::Replied(_),
                ..
            }
        ));
        let (input, _exchange) = take(&mut helper);
        assert!(matches!(input, Input::Message(message) if message.text == "follow up"));
        assert!(
            address.status().unwrap().owes,
            "taking input does not discharge its report"
        );
        publish(&address, ChildStatus::Stopped);
        assert!(!address.status().unwrap().owes);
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
    let parent_address = parent.address();
    let job = parent_address.status().unwrap().job;
    let mut helper = helper_of(&parent);
    let address = helper.address();
    address.post(message("follow up", true)).unwrap();
    publish(&address, ChildStatus::Replied(FOValue::Unit));
    let (_report, _exchange) = take(&mut parent);
    let (_follow_up, _exchange) = take(&mut helper);
    let next = std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            match parent.next(Rest {
                pending: address.status().unwrap().owes,
            }) {
                Next::Take {
                    hand,
                    exchange: _exchange,
                } => Some(take_input(hand, Then::Nothing)),
                _ => None,
            }
        });
        let waiting = wait_until(|| parent_address.status().unwrap().busy);
        let still_open = parent_address.status().unwrap().job == job && !worker.is_finished();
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
    assert_eq!(parent_address.status().unwrap().job, job);
    settled(&mut parent, false);
}

#[test]
fn queued_parent_messages_keep_owing_through_multiple_reports() {
    let mut parent = mailbox(Admission::Free);
    let _exchange = start(&mut parent);
    let mut helper = helper_of(&parent);
    let address = helper.address();
    assert!(!address.status().unwrap().owes);
    address.post(message("first", true)).unwrap();
    assert!(address.status().unwrap().owes);
    address.post(message("second", true)).unwrap();
    publish(&address, ChildStatus::Replied(FOValue::Unit));
    assert!(address.status().unwrap().owes);
    let (_input, _exchange) = take(&mut helper);
    publish(&address, ChildStatus::Stopped);
    assert!(address.status().unwrap().owes);
    let (_input, _exchange) = take(&mut helper);
    publish(
        &address,
        ChildStatus::Failed(crate::record::ChildFailure::Cause(
            crate::failure::HelperFailure::NoReply,
        )),
    );
    assert!(!address.status().unwrap().owes);
    assert_eq!(depth(&parent, Source::Agent), 3);
}

#[test]
fn a_parent_waking_after_report_publication_cannot_settle_with_its_report_unread() {
    for _ in 0..32 {
        let mut parent = mailbox(Admission::Free);
        let parent_address = parent.address();
        let _exchange = start(&mut parent);
        let mut helper = helper_of(&parent);
        let _task = take_task(&mut helper);
        let address = helper.address();
        let barrier = Barrier::new(2);
        let next = std::thread::scope(|scope| {
            let reporting = scope.spawn(|| {
                barrier.wait();
                publish(&address, ChildStatus::Replied(FOValue::Unit));
            });
            barrier.wait();
            let owing = address.status().unwrap().owes;
            let owner = &mut parent;
            let worker = scope.spawn(move || match owner.next(Rest { pending: owing }) {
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
        assert!(parent_address.status().unwrap().job.is_some());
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
    publish(&address, ChildStatus::Replied(FOValue::Unit));
    let (_input, _exchange) = take(&mut parent);
    address.post(message("queued follow up", true)).unwrap();
    address.end(CancelCause::Cancelled);
    publish(
        &address,
        ChildStatus::Failed(crate::record::ChildFailure::Cause(
            crate::failure::HelperFailure::EndedBeforeReporting,
        )),
    );
    assert!(
        matches!(take(&mut parent).0, Input::Child { status: ChildStatus::Failed(reason), .. } if reason == crate::record::ChildFailure::Cause(crate::failure::HelperFailure::EndedBeforeReporting))
    );
    assert_eq!(
        address.status().unwrap().report,
        Some(ChildStatus::Failed(crate::record::ChildFailure::Cause(
            crate::failure::HelperFailure::EndedBeforeReporting
        )))
    );
}

#[test]
fn a_human_resuming_a_helper_publishes_status_without_notifying_its_parent() {
    for admission in [
        Admission::Free,
        Admission::Gated,
        Admission::Parent { idle: WAIT },
    ] {
        let mut parent = mailbox(admission);
        let parent_address = parent.address();
        let mut helper = helper_of(&parent);
        let _task = take_task(&mut helper);
        let address = helper.address();
        publish(&address, ChildStatus::Replied(FOValue::Unit));
        let (_task_report, _exchange) = take(&mut parent);
        assert!(!address.status().unwrap().working());
        address.steer("human follow up".into(), None).unwrap();
        assert!(!address.status().unwrap().owes);
        let (_input, _exchange) = take_with(&mut helper, Then::Job);
        assert!(address.status().unwrap().working());
        assert!(!address.status().unwrap().owes);
        publish(&address, ChildStatus::Stopped);
        settled(&mut helper, false);
        assert_eq!(address.status().unwrap().report, Some(ChildStatus::Stopped));
        assert!(!address.status().unwrap().working());
        assert_eq!(depth(&parent, Source::Agent), 0);
        assert!(parent_address.status().unwrap().job.is_none());
    }
}

#[test]
fn peer_messages_in_a_working_helper_do_not_create_a_parent_obligation() {
    let mut parent = mailbox(Admission::Free);
    let mut helper = helper_of(&parent);
    let _task = take_task(&mut helper);
    let address = helper.address();
    publish(&address, ChildStatus::Replied(FOValue::Unit));
    let (_input, _exchange) = take(&mut parent);
    let _exchange = start(&mut helper);
    address.post(message("peer", false)).unwrap();
    assert!(!address.status().unwrap().owes);
    publish(&address, ChildStatus::Stopped);
    assert_eq!(depth(&parent, Source::Agent), 0);
    assert_eq!(address.status().unwrap().report, Some(ChildStatus::Stopped));
}

#[test]
fn reporting_to_an_ended_parent_still_updates_the_helpers_published_status() {
    let parent = mailbox(Admission::Free);
    let helper = helper_of(&parent);
    parent.address().end(CancelCause::Cancelled);
    publish(&helper.address(), ChildStatus::Stopped);
    assert_eq!(
        helper.address().status().unwrap().report,
        Some(ChildStatus::Stopped)
    );
    assert!(!helper.address().status().unwrap().owes);
}
