use super::*;
use crate::agent::fleet::Fleet;
use crate::agent::testkit::{
    TestAgent, TestAgentSpec, drain_one, take_input_without_job, take_job, test_agent, trunk,
};
use crate::bus::View;
use crate::bus::{Input, Next, Unit};
use crate::record::ChildStatus;
use ral_core::data::FOValue;
use std::time::Duration;

const REST: bool = false;

fn root(fleet: &Arc<Fleet>, name: &str) -> TestAgent {
    test_agent(fleet, TestAgentSpec::new(name)).unwrap()
}

fn child(fleet: &Arc<Fleet>, parent: &TestAgent, name: &str) -> TestAgent {
    test_agent(
        fleet,
        TestAgentSpec::child(name, parent, parent.mailbox.home().child()),
    )
    .unwrap()
}

fn family() -> (Arc<Fleet>, TestAgent, TestAgent) {
    let fleet = Fleet::for_test();
    let parent = root(&fleet, "parent");
    let helper = child(&fleet, &parent, "helper");
    (fleet, parent, helper)
}

fn empty(owner: &TestAgent) -> bool {
    owner
        .mailbox
        .address()
        .source_depths()
        .iter()
        .all(|(_, depth)| *depth == 0)
}

fn report(parent: &mut TestAgent, helper: &TestAgent, status: &ChildStatus) {
    helper.deliver_report(status.clone()).unwrap();
    let Input::Child {
        id, status: actual, ..
    } = take_input_without_job(&mut parent.mailbox, REST).expect("a queued input")
    else {
        panic!("a helper report")
    };
    assert_eq!(id, helper.id());
    assert_eq!(&actual, status);
}

#[test]
fn the_scope_climb_refuses_self_and_non_descendants() {
    let (fleet, parent, branch) = family();
    let sibling = child(&fleet, &parent, "sibling");
    let grandchild = child(&fleet, &branch, "grandchild");
    for target in [&branch, &sibling, &parent] {
        assert!(branch.descendant(target).is_none());
    }
    assert_eq!(
        parent.descendant(&grandchild).unwrap().id(),
        grandchild.id()
    );
    assert_eq!(grandchild.root().id(), parent.id());
    assert_eq!(parent.root().id(), parent.id());
}

#[test]
fn an_accepted_message_survives_its_senders_end() {
    let (fleet, parent, sender) = family();
    let mut receiver = root(&fleet, "receiver");
    receiver.message(&sender, "already said".into()).unwrap();
    parent.end_life();
    assert!(!sender.is_live());
    assert!(
        matches!(take_input_without_job(&mut receiver.mailbox, REST).expect("a queued input"), Input::Message(message)
        if message.text == "already said" && message.from == sender.id())
    );
}

#[test]
fn one_report_answers_every_parent_message_taken_up() {
    let (_fleet, mut parent, mut helper) = family();
    for text in ["one", "two"] {
        helper.message(&parent, text.into()).unwrap();
        assert!(matches!(
            take_input_without_job(&mut helper.mailbox, REST).expect("a queued input"),
            Input::Message(_)
        ));
    }
    report(&mut parent, &helper, &ChildStatus::Replied(FOValue::Unit));
    assert!(!helper.inspect(View::working).unwrap());
    assert!(empty(&parent));
}

#[test]
fn owner_drop_reports_failure_for_a_queued_parent_follow_up() {
    let mut parent = trunk(false);
    let child = parent.fresh_child_named("helper").unwrap();
    child
        .address()
        .message(parent.address(), "follow up".into())
        .unwrap();
    let handle = child.address().clone();
    let home = child.mailbox.home();
    handle.after_report_commit(move || assert!(home.is_cancelled()));
    drop(child);
    assert!(!handle.is_live());
    assert!(
        handle
            .inspect(|view| view.report()
                == Some(&ChildStatus::Failed(crate::record::ChildFailure::Cause(
                    crate::failure::HelperFailure::EndedBeforeReporting
                ))))
            .unwrap()
    );
    assert!(!handle.inspect(View::owes).unwrap());
    assert_eq!(handle.queued_posts(), Vec::<crate::record::PostId>::new());
    assert!(
        matches!(drain_one(&mut parent.mailbox), Input::Child { status: ChildStatus::Failed(reason), .. }
        if reason == crate::record::ChildFailure::Cause(crate::failure::HelperFailure::EndedBeforeReporting))
    );
}

#[test]
fn human_taken_up_before_stop_is_recorded_once_without_a_provider_turn() {
    use crate::agent::outcome::Outcome;
    use crate::record::{Forensic, Record, Transcript, Voice};
    let mut owner = trunk(false);
    let feed = crate::agent::testkit::observe(&owner);
    let rx = feed.rx();
    owner.address().steer("taken up".into(), None).unwrap();
    let exchange = owner.take_exchange().expect("human exchange");
    assert_eq!(
        owner
            .address()
            .stop(
                owner
                    .address()
                    .inspect(|view| view.mail().job())
                    .unwrap()
                    .unwrap()
            )
            .unwrap(),
        Some(Vec::new())
    );
    let outcome = owner.deliberate(&exchange).unwrap();
    assert!(matches!(outcome, Outcome::Cancelled));
    let records = crate::bus::drain_records(rx);
    assert_eq!(records.iter().filter(|record| matches!(record,
        Record::Transcript(Transcript::UserPrompt { text, voice: Voice::Human, .. }) if text == "taken up")).count(), 1);
    assert!(
        !records
            .iter()
            .any(|record| matches!(record, Record::Forensic(Forensic::TurnStarted { .. })))
    );
    assert!(
        records
            .iter()
            .any(|record| matches!(record, Record::Forensic(Forensic::Cancelled)))
    );
    assert!(owner.is_ready());
}

#[test]
fn a_claimed_surface_declines_without_cancelling_the_current_exchange() {
    let mut owner = trunk(false);
    owner.address().steer("opening".into(), None).unwrap();
    let (_, exchange) =
        take_job(&mut owner.mailbox, REST).expect("the opening prompt starts a job");
    let result = owner.ral(&exchange, "let h = spawn \"claimed\" { 7 }\nawait $h", 10);
    assert!(!result.failed, "{}", result.text);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let mut hand = owner.mailbox.drain();
        if matches!(hand.front(), Some(Unit::Input(posts))
            if matches!(&posts.first.1, Input::Surface { .. }))
        {
            assert!(
                !crate::agent::attend::take_input(&mut hand, &mut owner.body, &owner.state)
                    .unwrap()
            );
            break;
        }
        drop(hand);
        assert!(
            std::time::Instant::now() < deadline,
            "the claimed worker never surfaced"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!exchange.is_cancelled());
    assert!(
        owner
            .address()
            .inspect(|view| view.mail().job())
            .unwrap()
            .is_some()
    );
}

#[test]
fn a_poisoned_helpers_report_delivers_its_failure_once_and_the_parent_settles() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let (_fleet, mut parent, mut helper) = family();
    crate::agent::testkit::take_task(&mut helper.mailbox);
    parent.steer("go".into(), None).unwrap();
    let (_, _exchange) =
        take_job(&mut parent.mailbox, REST).expect("the human prompt starts the parent's job");
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let _result = helper.transact(|_| panic!("poison the helper"));
        }))
        .is_err()
    );
    let unavailable = helper.deliver_report(ChildStatus::Stopped).unwrap_err();
    assert!(
        matches!(take_input_without_job(&mut parent.mailbox, REST).expect("a queued input"), Input::Child { id, status: ChildStatus::Failed(reason), .. }
        if id == helper.id() && reason == crate::record::ChildFailure::Cause(crate::failure::HelperFailure::Recording(unavailable.failure())))
    );
    assert_eq!(
        parent.mailbox.address().queued_posts(),
        Vec::<crate::record::PostId>::new()
    );
    assert!(matches!(
        parent.mailbox.next(REST),
        Next::Settled { stopped: false, .. }
    ));
}

#[test]
fn an_ended_helper_commits_status_and_withdrawal_in_the_same_line() {
    use crate::record::{Control, RECORD, Record, read_records};
    let mut parent = trunk(false);
    let helper = parent.fresh_child_named("ended-helper").unwrap();
    let handle = helper.address();
    handle.message(parent.address(), "unread".into()).unwrap();
    let pending = handle.queued_posts();
    let mut nursery = crate::agent::nursery::Nursery::default();
    nursery.adopt(
        handle.clone(),
        crate::agent::nursery::Joined::new(std::thread::spawn(|| {
            crate::agent::nursery::Teardown { failures: vec![] }
        })),
    );
    assert!(nursery.owing());
    handle.end_life();
    handle
        .deliver_report(ChildStatus::Failed(crate::record::ChildFailure::Cause(
            crate::failure::HelperFailure::EndedBeforeReporting,
        )))
        .unwrap();
    assert!(!handle.inspect(View::owes).unwrap());
    assert_eq!(handle.queued_posts(), Vec::<crate::record::PostId>::new());
    assert!(
        handle
            .inspect(|view| view.report()
                == Some(&ChildStatus::Failed(crate::record::ChildFailure::Cause(
                    crate::failure::HelperFailure::EndedBeforeReporting
                ))))
            .unwrap()
    );
    let records = read_records(&handle.log_dir().path().join(RECORD)).unwrap();
    assert!(matches!(&records[records.len()-2..],
        [Record::Control(Control::Status { status: ChildStatus::Failed(reason) }),
         Record::Control(Control::Withdrawn { posts })]
        if reason == &crate::record::ChildFailure::Cause(crate::failure::HelperFailure::EndedBeforeReporting) && posts.iter().copied().collect::<Vec<_>>() == pending));
    let commits = crate::record::commits(helper.body.log.seam());
    assert_eq!(commits.last().unwrap().records().iter().count(), 2);
    assert!(!nursery.owing());
    assert!(matches!(drain_one(&mut parent.mailbox),
        Input::Child { status: ChildStatus::Failed(reason), .. } if reason == crate::record::ChildFailure::Cause(crate::failure::HelperFailure::EndedBeforeReporting)));
    parent.mailbox.address().queue_join(handle.id());
    assert!(!nursery.owing(), "a queued join cannot resurrect paid debt");
    assert_eq!(nursery.dismiss_all(), Vec::<String>::new());
}

#[test]
fn recalling_a_returning_roots_unread_text_leaves_no_teardown_report() {
    use crate::record::{Control, RECORD, Record, read_records};
    let owner = trunk(true);
    let handle = owner.address().clone();
    let fleet = owner.fleet.clone();
    handle.steer("unread".into(), None).unwrap();
    assert!(handle.inspect(View::owes).unwrap());
    assert_eq!(handle.recall().unwrap(), ["unread"]);
    assert!(!handle.inspect(View::owes).unwrap());
    drop(owner);
    assert!(
        !read_records(&handle.log_dir().path().join(RECORD))
            .unwrap()
            .iter()
            .any(|record| matches!(record, Record::Control(Control::Status { .. })))
    );
    drop(fleet);
}
