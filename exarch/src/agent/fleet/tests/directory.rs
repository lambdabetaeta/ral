use super::*;
use crate::agent::fleet::Name;
use crate::agent::roster;
use crate::bus::View;
use crate::bus::{AgentAddress, Input, Next, Then, Unit};
use crate::enquiry::RosterState;
use crate::record::ChildStatus;
use ral_core::data::FOValue;
use ral_core::process::CancelCause;
use std::sync::Barrier;

const REST: bool = false;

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
fn ended_agents_leave_the_directory_views_but_reserve_their_names_until_drop() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    let child = agent(&fleet, "child", Some(&root));
    assert_eq!(roster::listing(&root, &fleet).len(), 2);
    child.end_life();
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
fn retained_handles_do_not_reserve_a_dropped_owners_name() {
    let fleet = Fleet::for_test();
    let owner = agent(&fleet, "reused", None);
    let retained = AgentAddress::clone(&owner);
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
fn owner_drop_ends_descendants_and_releases_only_its_own_name() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    let child = agent(&fleet, "child", Some(&root));
    let grandchild = agent(&fleet, "grandchild", Some(&child));
    let retained = AgentAddress::clone(&root);
    drop(root);
    assert!(!retained.is_live());
    assert!(!child.is_live());
    assert!(!grandchild.is_live());
    assert!(fleet.registry.name("root").is_ok());
    assert!(matches!(
        fleet.registry.name("child"),
        Err(Unborn::NameTaken(_))
    ));
    assert!(!fleet.registry.is_empty());
    drop((child, grandchild));
    assert!(fleet.registry.is_empty());
}

#[test]
fn ending_a_subtree_spares_its_parent_and_sibling() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    let child = agent(&fleet, "child", Some(&root));
    let grandchild = agent(&fleet, "grandchild", Some(&child));
    let sibling = agent(&fleet, "sibling", Some(&root));
    child.end_life();
    assert!(!child.is_live());
    assert!(!grandchild.is_live());
    assert!(root.is_live());
    assert!(sibling.is_live());
}

#[test]
fn a_child_constructed_beneath_an_ended_parent_is_born_cancelled() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    root.end_life();
    let late = agent(&fleet, "late", Some(&root));
    assert!(!late.is_live());
    assert!(fleet.registry.resolve("late").is_none());
    assert_eq!(late.mailbox.home().cause(), Some(CancelCause::Cancelled));
    drop(late);
    assert!(fleet.registry.name("late").is_ok());
}

#[test]
fn stopping_an_exchange_spares_the_helper_subtree_and_the_next_exchange() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    let mut child = agent(&fleet, "child", Some(&root));
    let grandchild = agent(&fleet, "grandchild", Some(&child));
    child.steer("work".into(), None).unwrap();
    let (_, exchange) =
        take_job(&mut child.mailbox, REST).expect("a human prompt starts an exchange");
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
    } = child.mailbox.next(REST)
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
    child
        .deliver_report(ChildStatus::Replied(FOValue::Int { value: 1 }))
        .unwrap();
    let answered = roster::summary(&mid, &fleet);
    assert_eq!(answered.live, 3, "a report does not end its owner");
    assert_eq!(answered.replied, 1);
    assert_eq!(roster::summary(&root, &fleet).replied, 0);
    child.steer("a quiet human follow-up".into(), None).unwrap();
    let (_, _exchange) = take_job(&mut child.mailbox, REST).expect("the follow-up starts a job");
    assert_eq!(roster::summary(&mid, &fleet).replied, 0);
    assert!(matches!(
        roster::listing(&mid, &fleet).last().unwrap().state,
        RosterState::Busy
    ));
    assert!(matches!(child.mailbox.next(REST), Next::Settled { .. }));
    child.deliver_report(ChildStatus::Stopped).unwrap();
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
    branch.end_life();
    assert_eq!(fleet.registry.human_children().len(), 1);
}

#[test]
fn beginning_an_exchange_stamps_its_clock_without_observation_renewing_rest() {
    let fleet = Fleet::for_test();
    let mut root = agent(&fleet, "root", None);
    let handle = root.mailbox.address();
    let resting = handle.inspect(View::rest_since).unwrap();
    assert!(handle.inspect(View::last_exchange).unwrap().is_none());
    handle.steer("hi".into(), None).unwrap();
    assert!(handle.inspect(View::last_exchange).unwrap().is_none());
    assert_eq!(handle.inspect(View::rest_since).unwrap(), resting);
    let Next::Take {
        mut hand,
        exchange: _exchange,
    } = root.mailbox.next(REST)
    else {
        panic!("the human prompt is lent");
    };
    assert!(matches!(hand.front(), Some(Unit::Input(posts))
        if matches!(&posts.first.1, Input::Human { text, .. } if text == "hi")
            && posts.rest.is_empty()));
    assert!(
        hand.address()
            .inspect(View::last_exchange)
            .unwrap()
            .is_none(),
        "lending alone does not stamp the exchange"
    );
    assert!(hand.take(Then::Job, vec![]).unwrap().is_some());
    drop(hand);
    let handle = root.mailbox.address();
    assert!(handle.inspect(View::rest_since).unwrap().is_none());
    assert!(handle.inspect(View::last_exchange).unwrap().is_some());
}
