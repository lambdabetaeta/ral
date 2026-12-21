use super::*;
use crate::agent::fleet::Name;
use crate::agent::roster;
use crate::agent::testkit::{take_job, take_task};
use crate::bus::{AgentAddress, Input, Next, Then, Unit};
use crate::enquiry::RosterState;
use crate::record::{AgentId, Cause, Status};
use ral_core::data::FOValue;
use ral_core::process::CancelCause;
use std::sync::Barrier;

#[test]
fn a_reserved_name_counts_construction_until_it_is_dropped() {
    let fleet = Fleet::for_test();
    assert!(fleet.registry.is_empty());
    let name = fleet.registry.name("building").unwrap();
    assert_eq!(name.name(), "building");
    assert!(!fleet.registry.is_empty());
    assert!(fleet.registry.live().is_empty());
    assert!(fleet.registry.human_children().is_empty());
    assert!(fleet.registry.resolve("building").is_none());
    assert_eq!(
        fleet.registry.name("building").err(),
        Some(Unborn::NameTaken("building".into()))
    );
    drop(name);
    assert!(fleet.registry.is_empty());
    assert!(fleet.registry.name("building").is_ok());
}

#[test]
fn unnamed_reserves_the_least_free_name_and_reuses_released_reservations() {
    let fleet = Fleet::for_test();
    let reserved = fleet.registry.name("agent-2").unwrap();
    assert!(fleet.registry.live().is_empty());
    let first = fleet.registry.unnamed();
    let third = fleet.registry.unnamed();
    assert_eq!(first.name(), "agent-1");
    assert_eq!(third.name(), "agent-3");
    assert!(matches!(
        fleet.registry.name("agent-1"),
        Err(Unborn::NameTaken(_))
    ));
    drop(first);
    let reused = fleet.registry.unnamed();
    assert_eq!(reused.name(), "agent-1");
    drop(reserved);
    let second = fleet.registry.unnamed();
    assert_eq!(second.name(), "agent-2");
}

#[test]
fn racing_unnamed_reservations_have_distinct_owners() {
    let fleet = Fleet::for_test();
    let start = Barrier::new(2);
    let names = std::thread::scope(|scope| {
        let reserve = || {
            start.wait();
            fleet.registry.unnamed()
        };
        let first = scope.spawn(reserve);
        let second = scope.spawn(reserve);
        [first.join().unwrap(), second.join().unwrap()]
    });
    let mut spellings = names.iter().map(Name::name).collect::<Vec<_>>();
    spellings.sort_unstable();
    assert_eq!(spellings, ["agent-1", "agent-2"]);
    drop(names);
    assert!(fleet.registry.is_empty());
}

#[test]
fn malformed_names_leave_no_reservation() {
    let fleet = Fleet::for_test();
    for name in ["", "two words", "a/b", "é", "abcdefghijklmnopqrstuvwxy"] {
        assert!(
            matches!(
                fleet.registry.name(name).err(),
                Some(Unborn::NameMalformed(_))
            ),
            "invalid name {name:?} must be refused"
        );
        assert!(fleet.registry.is_empty());
    }
    let name = fleet.registry.name("Ab_9-abcdefghijklmnopqrs").unwrap();
    assert_eq!(name.name().len(), 24);
}

#[test]
fn racing_reservations_have_exactly_one_owner() {
    let fleet = Fleet::for_test();
    let start = Barrier::new(2);
    let names = std::thread::scope(|scope| {
        let reserve = || {
            start.wait();
            fleet.registry.name("contended")
        };
        let first = scope.spawn(reserve);
        let second = scope.spawn(reserve);
        [first.join().unwrap(), second.join().unwrap()]
    });
    assert_eq!(names.iter().filter(|name| name.is_ok()).count(), 1);
    assert_eq!(
        names.iter().find_map(|name| name.as_ref().err()),
        Some(&Unborn::NameTaken("contended".into()))
    );
    drop(names);
    assert!(fleet.registry.name("contended").is_ok());
}

#[test]
fn a_name_does_not_retain_its_fleet() {
    let fleet = Fleet::for_test();
    let name = fleet.registry.name("reserved").unwrap();
    let weak = Arc::downgrade(&fleet);
    drop(fleet);
    assert!(weak.upgrade().is_none());
    drop(name);
}

#[test]
fn a_certified_close_hides_the_agent_but_reserves_its_name_until_teardown() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    let child = agent(&fleet, "child", Some(&root));
    assert_eq!(roster::listing(&root, &fleet).len(), 2);
    child
        .close(Cause::Ended, None, |id| fleet.registry.get(id))
        .unwrap();
    assert!(fleet.log.name_releasable(child.id()));
    assert!(fleet.registry.resolve("child").is_none());
    assert_eq!(roster::listing(&root, &fleet).len(), 1);
    assert_eq!(fleet.registry.live().len(), 1);
    assert!(!fleet.registry.is_empty());
    assert_eq!(
        fleet.registry.name("child").err(),
        Some(Unborn::NameTaken("child".into()))
    );
    drop(child);
    assert!(fleet.registry.name("child").is_ok());
}

#[test]
fn retained_handles_do_not_reserve_a_closed_and_retired_owners_name() {
    let fleet = Fleet::for_test();
    let owner = agent(&fleet, "reused", None);
    let retained = AgentAddress::clone(&owner);
    owner
        .close(Cause::Ended, None, |id| fleet.registry.get(id))
        .unwrap();
    drop(owner);
    assert!(!retained.is_live());
    assert!(fleet.registry.is_empty());
    let replacement = agent(&fleet, "reused", None);
    assert_ne!(retained.id(), replacement.id());
    drop(retained);
    assert_eq!(
        fleet.registry.resolve("reused").unwrap().id(),
        replacement.id()
    );
    assert!(matches!(
        fleet.registry.name("reused"),
        Err(Unborn::NameTaken(_))
    ));
}

#[test]
fn dropping_an_open_helper_cuts_exactly_its_root_tree_without_reclaiming_names() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    let child = agent(&fleet, "child", Some(&root));
    let grandchild = agent(&fleet, "grandchild", Some(&child));
    let sibling = agent(&fleet, "sibling", Some(&root));
    let other = agent(&fleet, "other", None);
    let retained = AgentAddress::clone(&child);
    let before = fleet.log.written().unwrap();
    drop(child);
    for address in [&*root, &retained, &*grandchild, &*sibling] {
        assert!(!address.is_live());
        assert_eq!(address.home().cause(), Some(CancelCause::Cancelled));
    }
    assert!(other.is_live());
    drop((root, grandchild, sibling));
    assert_eq!(fleet.log.written().unwrap(), before);
    for name in ["root", "child", "grandchild", "sibling"] {
        assert!(fleet.registry.resolve(name).is_none());
        assert!(matches!(
            fleet.registry.name(name),
            Err(Unborn::NameTaken(_))
        ));
    }
}

#[test]
fn closing_a_subtree_spares_its_parent_and_sibling() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    let child = agent(&fleet, "child", Some(&root));
    let grandchild = agent(&fleet, "grandchild", Some(&child));
    let sibling = agent(&fleet, "sibling", Some(&root));
    child
        .close(Cause::Ended, None, |id| fleet.registry.get(id))
        .unwrap();
    let line = fleet.log.closed_at(child.id()).unwrap();
    assert_eq!(fleet.log.closed_at(grandchild.id()), Some(line));
    assert!(!child.is_live());
    assert!(!grandchild.is_live());
    assert!(root.is_live());
    assert!(sibling.is_live());
}

#[test]
fn a_cut_parent_cannot_commit_a_child_birth() {
    let root = Agent::for_test("system").unwrap();
    let fleet = &root.fleet;
    fleet.registry.exit_root(root.id(), Cause::Cancelled);
    let before = fleet.log.written().unwrap();
    assert!(root.fresh_child_named("late").is_err());
    assert_eq!(fleet.log.written().unwrap(), before);
    assert!(fleet.registry.resolve("late").is_none());
    assert!(fleet.registry.name("late").is_ok());
}

#[test]
fn stopping_an_exchange_spares_the_helper_subtree_and_the_next_exchange() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    let mut child = agent(&fleet, "child", Some(&root));
    let grandchild = agent(&fleet, "grandchild", Some(&child));
    let (input, exchange) =
        take_job(&mut child.mailbox, false).expect("the birth task starts an exchange");
    assert!(matches!(input, Input::Task(_)));
    child.steer("queued".into(), None).unwrap();
    assert!(child.stop_current());
    assert_eq!(child.queued(), ["queued"]);
    assert_eq!(exchange.cause(), Some(CancelCause::Interrupted));
    assert!(root.is_live());
    assert!(child.is_live());
    assert!(grandchild.is_live());
    child.steer("next".into(), None).unwrap();
    let Next::Take {
        mut hand,
        exchange: next,
    } = child.mailbox.next_with(false, |id| fleet.registry.get(id))
    else {
        panic!("the next prompt starts a fresh exchange");
    };
    assert!(hand.take(Then::Nothing, vec![]).unwrap().is_some());
    assert!(!next.is_cancelled());
}

#[test]
fn the_summary_counts_only_resting_replies_to_the_reader() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    let mid = agent(&fleet, "mid", Some(&root));
    let _sibling = agent(&fleet, "sibling", Some(&root));
    let mut child = agent(&fleet, "child", Some(&mid));
    let before = roster::summary(&mid, &fleet);
    assert_eq!(before.live, 3);
    assert_eq!(before.replied, 0);
    take_task(&mut child.mailbox);
    child
        .deliver_report(Status::Replied(FOValue::Int { value: 1 }))
        .unwrap();
    let answered = roster::summary(&mid, &fleet);
    assert_eq!(answered.live, 3, "a report does not end its owner");
    assert_eq!(answered.replied, 1);
    assert_eq!(roster::summary(&root, &fleet).replied, 0);
    child.steer("a quiet human follow-up".into(), None).unwrap();
    let (_, _exchange) = take_job(&mut child.mailbox, false).expect("the follow-up starts a job");
    assert_eq!(roster::summary(&mid, &fleet).replied, 0);
    assert!(matches!(
        roster::listing(&mid, &fleet).last().unwrap().state,
        RosterState::Busy
    ));
    assert!(matches!(
        child.mailbox.next_with(false, |id| fleet.registry.get(id)),
        Next::Settled { .. }
    ));
    child.deliver_report(Status::Stopped).unwrap();
    assert_eq!(roster::summary(&mid, &fleet).replied, 0);
}

#[test]
fn a_second_root_is_outside_the_first_roots_tree_and_roots_are_sorted() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    let child = agent(&fleet, "child", Some(&root));
    let branch = agent(&fleet, "branch", None);
    let names: Vec<_> = roster::listing(&root, &fleet)
        .into_iter()
        .map(|row| row.name)
        .collect();
    assert_eq!(names, ["root", "child"]);
    assert!(root.descendant(&branch).is_none());
    assert_eq!(
        fleet
            .registry
            .live()
            .iter()
            .map(AgentAddress::id)
            .collect::<Vec<_>>(),
        [root.id(), child.id(), branch.id()]
    );
    assert_eq!(
        fleet
            .registry
            .human_children()
            .iter()
            .map(AgentAddress::id)
            .collect::<Vec<_>>(),
        [root.id(), branch.id()]
    );
    fleet.registry.exit_root(branch.id(), Cause::Cancelled);
    assert_eq!(fleet.registry.human_children().len(), 1);
    assert!(root.is_live());
    assert!(child.is_live());
}

#[test]
fn each_run_allocates_its_own_agent_ids() {
    let left = Fleet::for_test();
    let right = Fleet::for_test();
    for fleet in [&left, &right] {
        let root = agent(fleet, "root", None);
        let helper = agent(fleet, "helper", Some(&root));
        assert_eq!(
            root.id(),
            AgentId::new(1),
            "ID 0 belongs to the fixture founder"
        );
        assert_eq!(helper.id(), AgentId::new(2));
    }
}

#[test]
fn beginning_an_exchange_stamps_its_clock_without_observation_renewing_rest() {
    let fleet = Fleet::for_test();
    let mut root = agent(&fleet, "root", None);
    let handle = root.mailbox.address();
    let (resting, last_exchange) = handle
        .inspect(|view| (view.rest_since(), view.last_exchange()))
        .unwrap();
    assert!(last_exchange.is_none());
    handle.steer("hi".into(), None).unwrap();
    assert_eq!(
        handle
            .inspect(|view| (view.rest_since(), view.last_exchange()))
            .unwrap(),
        (resting, None)
    );
    let Next::Take {
        mut hand,
        exchange: _exchange,
    } = root.mailbox.next_with(false, |id| fleet.registry.get(id))
    else {
        panic!("the human prompt is lent");
    };
    assert!(matches!(hand.front(), Some(Unit::Input(posts))
        if matches!(&posts.first.1, Input::Human { text, .. } if text == "hi")
            && posts.rest.is_empty()));
    assert!(
        hand.address()
            .inspect(|view| view.last_exchange().is_none())
            .unwrap(),
        "lending alone does not stamp the exchange"
    );
    assert!(hand.take(Then::Job, vec![]).unwrap().is_some());
    drop(hand);
    let handle = root.mailbox.address();
    let (resting, last_exchange) = handle
        .inspect(|view| (view.rest_since(), view.last_exchange()))
        .unwrap();
    assert!(resting.is_none());
    assert!(last_exchange.is_some());
}
