use super::*;
use crate::agent::fleet::Fleet;
use crate::agent::testkit::{
    TestAgent, TestAgentSpec, drain_one, take_input_without_job, take_job, take_task, test_agent,
    trunk,
};
use crate::bus::{Input, Unit};
use crate::record::{Cause, Control, Forensic, NonEmpty, Record, Status};
use ral_core::data::FOValue;
use std::time::Duration;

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

fn message(from: &AgentAddress, to: &AgentAddress, text: &str) {
    from.message(to, text.into(), |posted| {
        assert!(posted);
        NonEmpty::one(
            Forensic::SystemNote {
                text: "fixture message".into(),
            }
            .into(),
        )
    })
    .unwrap();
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
    message(&sender, &receiver, "already said");
    fleet.registry.exit_root(parent.id(), Cause::Cancelled);
    assert!(!sender.is_live());
    assert!(
        matches!(take_input_without_job(&mut receiver.mailbox, false).expect("a queued input"), Input::Message(message)
        if message.text == "already said" && message.from == sender.id())
    );
}

#[test]
fn one_report_answers_every_parent_message_taken_up() {
    let (_, mut parent, mut helper) = family();
    take_task(&mut helper.mailbox);
    for text in ["one", "two"] {
        message(&parent, &helper, text);
        assert!(matches!(
            take_input_without_job(&mut helper.mailbox, false),
            Some(Input::Message(_))
        ));
    }
    helper
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    assert!(
        matches!(drain_one(&mut parent.mailbox), Input::Child { id, status: Status::Replied(FOValue::Unit), .. } if id == helper.id())
    );
    assert!(helper.inspect(|view| !view.working()).unwrap());
    assert_eq!(parent.queued_posts(), []);
}

#[test]
fn an_unclosed_owners_drop_cuts_its_tree_without_a_report() {
    let parent = trunk(false);
    let child = parent.fresh_child_named("helper").unwrap();
    message(parent.address(), child.address(), "follow up");
    let handle = child.address().clone();
    let before = parent.run_dir().read(crate::record::RECORD).unwrap();
    drop(child);
    assert!(!handle.is_live());
    assert!(!parent.address().is_live());
    assert!(handle.inspect(|view| view.mail().owes()).unwrap());
    assert_eq!(
        parent.run_dir().read(crate::record::RECORD).unwrap(),
        before
    );
}

#[test]
fn human_taken_up_before_stop_is_recorded_once_without_a_provider_turn() {
    use crate::agent::outcome::Outcome;
    use crate::record::{Transcript, Voice};
    let mut owner = trunk(false);
    let feed = crate::agent::testkit::observe(&owner);
    let rx = feed.rx();
    owner.address().steer("taken up".into(), None).unwrap();
    let exchange = owner.take_exchange().expect("human exchange");
    let job = owner
        .address()
        .inspect(|view| view.mail().job())
        .unwrap()
        .unwrap();
    assert_eq!(owner.address().stop(job).unwrap(), Some(Vec::new()));
    assert!(matches!(
        owner.deliberate(&exchange).unwrap(),
        Outcome::Cancelled
    ));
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
        take_job(&mut owner.mailbox, false).expect("the opening prompt starts a job");
    let result = owner.ral(&exchange, "let h = spawn \"claimed\" { 7 }\nawait $h", 10);
    assert!(!result.failed, "{}", result.text);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let mut hand = owner.mailbox.drain();
        if matches!(hand.front(), Some(Unit::Input(posts)) if matches!(&posts.first.1, Input::Surface { .. }))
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
fn a_poisoned_helper_cuts_only_its_own_root_without_a_report() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let (fleet, parent, mut helper) = family();
    let other = root(&fleet, "other");
    take_task(&mut helper.mailbox);
    let before = fleet.launch.run_dir().read(crate::record::RECORD).unwrap();
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let _result = helper.transact(|_| panic!("poison the helper"));
        }))
        .is_err()
    );
    assert!(helper.deliver_report(Status::Stopped).is_err());
    assert!(!parent.is_live());
    assert!(other.is_live());
    assert_eq!(parent.queued_posts(), []);
    assert_eq!(
        fleet.launch.run_dir().read(crate::record::RECORD).unwrap(),
        before
    );
}

#[test]
fn a_grandchild_born_during_close_discovery_is_closed_on_the_same_line() {
    let (fleet, parent, helper) = family();
    let grandchild = std::cell::OnceCell::new();
    let discovered = std::cell::Cell::new(0);
    parent
        .close(Cause::Ended, None, |id| {
            if id == helper.id() {
                discovered.set(discovered.get() + 1);
                assert!(discovered.get() <= 2, "close did not stabilize");
                grandchild.get_or_init(|| child(&fleet, &helper, "grandchild"));
            }
            Some(fleet.registry.get(id).expect("a bound descendant"))
        })
        .unwrap();
    let grandchild = grandchild
        .into_inner()
        .expect("the race created a grandchild");
    let close = fleet.log.closed_at(parent.id()).unwrap();
    assert_eq!(discovered.get(), 2, "the stale snapshot was retried");
    for address in [&*parent, &*helper, &*grandchild] {
        assert_eq!(fleet.log.closed_at(address.id()), Some(close));
        assert!(address.home().is_cancelled());
        assert_eq!(address.queued_posts(), [] as [crate::record::PostId; 0]);
    }
}

#[test]
fn unwinding_a_dismissal_cuts_the_locked_tree_in_lifo_order() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let (fleet, parent, helper) = family();
    let grandchild = child(&fleet, &helper, "grandchild");
    let sibling = child(&fleet, &parent, "unlocked");
    let other = root(&fleet, "independent");
    let dir = fleet.launch.run_dir();
    let before = dir.read(crate::record::RECORD).unwrap();
    let seam = fleet.log.emitter(parent.id());
    let syncs = seam.sync_count();
    let unwind = catch_unwind(AssertUnwindSafe(|| {
        parent.dismiss(
            &helper,
            |accepted| {
                assert!(accepted);
                panic!("while holding the dismissal cells");
            },
            |id| fleet.registry.get(id),
            || panic!("dismissal must not commit"),
        )
    }))
    .unwrap_err();
    assert_eq!(
        unwind.downcast_ref::<&str>(),
        Some(&"while holding the dismissal cells")
    );
    for address in [&*parent, &*helper, &*grandchild] {
        assert!(matches!(
            address.inspect(|_| ()),
            Err(crate::record::Unavailable::Ended)
        ));
        assert!(address.home().is_cancelled());
    }
    assert!(sibling.inspect(|view| !view.is_live()).unwrap());
    assert!(sibling.home().is_cancelled());
    assert_eq!(seam.sync_count(), syncs);
    assert_eq!(dir.read(crate::record::RECORD).unwrap(), before);
    assert!(other.is_live());
    other.steer("unrelated work".into(), None).unwrap();
}

#[test]
fn orderly_helper_close_withdraws_unread_mail_and_pays_on_the_same_line() {
    let (fleet, mut parent, helper) = family();
    message(&parent, &helper, "unread");
    let pending = helper.queued_posts();
    helper
        .close(Cause::Ended, None, |id| fleet.registry.get(id))
        .unwrap();
    assert_eq!(helper.queued_posts(), []);
    let reader = fleet.log.emitter(helper.id()).reader();
    let (_, commits) = reader.since(None, 0, None).unwrap();
    let last = commits
        .filter_map(|commit| commit.unwrap().1)
        .last()
        .unwrap();
    let tail = last.values();
    assert!(matches!(tail.as_slice(),
        [Record::Control(Control::Status { status: Status::Failed(Cause::Ended) }),
         Record::Control(Control::Withdrawn { posts }),
         Record::Control(Control::SessionClosed)]
        if posts.iter().copied().collect::<Vec<_>>() == pending));
    assert!(
        matches!(drain_one(&mut parent.mailbox), Input::Child { id, status: Status::Failed(Cause::Ended), .. } if id == helper.id())
    );
}

#[test]
fn recalling_a_roots_unread_human_post_does_not_create_a_reply() {
    let owner = trunk(true);
    let handle = owner.address().clone();
    handle.steer("unread".into(), None).unwrap();
    assert!(!handle.inspect(|view| view.mail().owes()).unwrap());
    assert_eq!(handle.recall().unwrap(), ["unread"]);
    let reader = owner.seam().reader();
    let _fleet = owner.fleet.clone();
    drop(owner);
    let (_, lines) = reader.since(None, 0, None).unwrap();
    assert!(!lines.filter_map(|line| line.unwrap().1).any(|commit| {
        commit
            .records()
            .iter()
            .any(|row| matches!(row.value(), Record::Control(Control::Status { .. })))
    }));
}
