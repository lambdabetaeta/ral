use super::*;
use crate::agent::roster;
use crate::agent::testkit::{take_job, take_task};
use crate::bus::{AgentAddress, Next};
use crate::enquiry::RosterState;
use crate::record::{Cause, Status};
use ral_core::data::FOValue;
use ral_core::process::CancelCause;
use std::sync::Barrier;

/// The fixture fleet's own agent, which every survey shows.
const FOUNDER: crate::record::AgentId = crate::agent::build::FIRST_ID;

#[test]
fn a_reserved_name_counts_construction_until_it_is_dropped() {
    let fleet = Fleet::for_test();
    assert!(fleet.log.all_names_free());
    let name = fleet.log.name("building").unwrap();
    assert_eq!(name.name(), "building");
    assert!(!fleet.log.all_names_free());
    assert_eq!(fleet.log.living(), [FOUNDER]);
    assert!(fleet.log.named("building").is_err());
    assert_eq!(
        fleet.log.name("building").err(),
        Some(AgentFailure::NameTaken("building".into()))
    );
    drop(name);
    assert!(fleet.log.all_names_free());
    assert!(fleet.log.name("building").is_ok());
}

#[test]
fn unnamed_reserves_the_least_free_name_and_reuses_released_reservations() {
    let fleet = Fleet::for_test();
    let reserved = fleet.log.name("agent-2").unwrap();
    let first = fleet.log.unnamed();
    let third = fleet.log.unnamed();
    assert_eq!([first.name(), third.name()], ["agent-1", "agent-3"]);
    drop((first, reserved));
    let again = [fleet.log.unnamed(), fleet.log.unnamed()];
    assert_eq!(
        again.each_ref().map(crate::bus::Name::name),
        ["agent-1", "agent-2"]
    );
}

#[test]
fn malformed_names_leave_no_reservation() {
    let fleet = Fleet::for_test();
    for name in ["", "two words", "a/b", "é", "abcdefghijklmnopqrstuvwxy"] {
        assert!(
            matches!(
                fleet.log.name(name).err(),
                Some(AgentFailure::NameMalformed(_))
            ),
            "invalid name {name:?} must be refused"
        );
        assert!(fleet.log.all_names_free());
    }
    let name = fleet.log.name("Ab_9-abcdefghijklmnopqrs").unwrap();
    assert_eq!(name.name().len(), 24);
}

#[test]
fn a_refused_name_spends_no_agent_id() {
    let fleet = Fleet::for_test();
    let held = fleet.log.name("held").unwrap();
    assert!(fleet.log.name("held").is_err());
    assert!(fleet.log.name("two words").is_err());
    assert_eq!(fleet.log.unnamed().id().get(), held.id().get() + 1);
}

#[test]
fn racing_reservations_have_exactly_one_owner() {
    let fleet = Fleet::for_test();
    let start = Barrier::new(2);
    let names = std::thread::scope(|scope| {
        let reserve = || {
            start.wait();
            fleet.log.name("contended")
        };
        let first = scope.spawn(reserve);
        let second = scope.spawn(reserve);
        [first.join().unwrap(), second.join().unwrap()]
    });
    assert_eq!(names.iter().filter(|name| name.is_ok()).count(), 1);
    assert_eq!(
        names.iter().find_map(|name| name.as_ref().err()),
        Some(&AgentFailure::NameTaken("contended".into()))
    );
    drop(names);
    assert!(fleet.log.name("contended").is_ok());
}

#[test]
fn a_certified_close_hides_the_agent_but_reserves_its_name_until_teardown() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    let child = agent(&fleet, "child", Some(&root));
    assert_eq!(roster::listing(&root, &fleet).len(), 2);
    child.mailbox.close(Cause::Ended, None).unwrap();
    assert!(fleet.log.emitter(child.id()).is_synced());
    assert!(fleet.log.named("child").is_err());
    assert_eq!(roster::listing(&root, &fleet).len(), 1);
    assert_eq!(fleet.log.living(), [FOUNDER, root.id()]);
    assert!(!fleet.log.all_names_free());
    assert_eq!(
        fleet.log.name("child").err(),
        Some(AgentFailure::NameTaken("child".into()))
    );
    drop(child);
    assert!(fleet.log.name("child").is_ok());
}

#[test]
fn retained_handles_do_not_reserve_a_closed_and_retired_owners_name() {
    let fleet = Fleet::for_test();
    let owner = agent(&fleet, "reused", None);
    let retained = AgentAddress::clone(&owner);
    owner.mailbox.close(Cause::Ended, None).unwrap();
    drop(owner);
    assert!(!retained.is_live());
    assert!(fleet.log.all_names_free());
    let replacement = agent(&fleet, "reused", None);
    assert_ne!(retained.id(), replacement.id());
    drop(retained);
    assert_eq!(fleet.log.named("reused").unwrap().id(), replacement.id());
    assert!(matches!(
        fleet.log.name("reused"),
        Err(AgentFailure::NameTaken(_))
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
        assert!(fleet.log.named(name).is_err());
        assert!(matches!(
            fleet.log.name(name),
            Err(AgentFailure::NameTaken(_))
        ));
    }
}

#[test]
fn a_cut_parent_cannot_commit_a_child_birth() {
    let root = Agent::for_test("system").unwrap();
    let fleet = &root.fleet;
    fleet.log.exit_root(root.id(), Cause::Cancelled);
    let before = fleet.log.written().unwrap();
    assert!(root.fresh_child_named("late").is_err());
    assert_eq!(fleet.log.written().unwrap(), before);
    assert!(fleet.log.named("late").is_err());
    assert!(fleet.log.name("late").is_ok());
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
        .mailbox
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    assert_eq!((counts(&mid), counts(&root)), ((2, 1), (2, 0)));
    child.steer("a quiet human follow-up".into(), None).unwrap();
    let _job = take_job(&mut child.mailbox).expect("the follow-up starts a job");
    assert_eq!(counts(&mid), (2, 0));
    let last = roster::listing(&mid, &fleet).pop().unwrap();
    assert_eq!(last.state, RosterState::Busy);
    assert!(matches!(child.mailbox.next(), Next::Settled { .. }));
    child.mailbox.deliver_report(Status::Stopped).unwrap();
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
    assert!(!branch.who().is_below(root.id()));
    assert_eq!(
        fleet.log.living(),
        [FOUNDER, root.id(), child.id(), branch.id()]
    );
    assert_eq!(
        fleet
            .log
            .roots()
            .iter()
            .map(AgentAddress::id)
            .collect::<Vec<_>>(),
        [FOUNDER, root.id(), branch.id()]
    );
    fleet.log.exit_root(branch.id(), Cause::Cancelled);
    assert_eq!(fleet.log.roots().len(), 2);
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
    drop(root.mailbox.next());
    assert_eq!(clock(&root), resting);
    let _job = take_job(&mut root.mailbox).expect("the prompt starts a job");
    let working = clock(&root);
    assert!(working.0.is_none() && working.1.is_some());
}
