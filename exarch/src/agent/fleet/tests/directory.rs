use super::*;
use crate::agent::roster;
use crate::agent::testkit::{take_job, take_task};
use crate::bus::{AgentAddress, Next};
use crate::enquiry::RosterState;
use crate::record::{Cause, Status};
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
    let first = fleet.registry.unnamed();
    let third = fleet.registry.unnamed();
    assert_eq!([first.name(), third.name()], ["agent-1", "agent-3"]);
    drop((first, reserved));
    let again = [fleet.registry.unnamed(), fleet.registry.unnamed()];
    assert_eq!(
        again.each_ref().map(super::super::Name::name),
        ["agent-1", "agent-2"]
    );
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
fn a_certified_close_hides_the_agent_but_reserves_its_name_until_teardown() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    let child = agent(&fleet, "child", Some(&root));
    assert_eq!(roster::listing(&root, &fleet).len(), 2);
    child.close(Cause::Ended, None).unwrap();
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
    owner.close(Cause::Ended, None).unwrap();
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
fn the_summary_counts_only_resting_replies_to_the_reader() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    let mid = agent(&fleet, "mid", Some(&root));
    let mut child = agent(&fleet, "child", Some(&mid));
    let counts = |reader: &TestAgent| {
        let summary = roster::summary(reader, &fleet);
        (summary.live.0, summary.replied.0)
    };
    assert_eq!(counts(&mid), (2, 0));
    take_task(&mut child.mailbox);
    child
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    assert_eq!((counts(&mid), counts(&root)), ((2, 1), (2, 0)));
    child.steer("a quiet human follow-up".into(), None).unwrap();
    let _job = take_job(&mut child.mailbox, false).expect("the follow-up starts a job");
    assert_eq!(counts(&mid), (2, 0));
    let last = roster::listing(&mid, &fleet).pop().unwrap();
    assert_eq!(last.state, RosterState::Busy);
    assert!(matches!(child.mailbox.next(false), Next::Settled { .. }));
    child.deliver_report(Status::Stopped).unwrap();
    assert_eq!(counts(&mid), (2, 0));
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

/// Neither a queued prompt nor a lent one stamps the exchange: its take does.
#[test]
fn beginning_an_exchange_stamps_its_clock_without_observation_renewing_rest() {
    let fleet = Fleet::for_test();
    let mut root = agent(&fleet, "root", None);
    let clock = |root: &TestAgent| {
        let read = root.inspect(|view| (view.rest_since(), view.last_exchange()));
        read.unwrap()
    };
    let resting = clock(&root);
    assert!(resting.0.is_some() && resting.1.is_none());
    root.steer("hi".into(), None).unwrap();
    drop(root.mailbox.next(false));
    assert_eq!(clock(&root), resting);
    let _job = take_job(&mut root.mailbox, false).expect("the prompt starts a job");
    let working = clock(&root);
    assert!(working.0.is_none() && working.1.is_some());
}
