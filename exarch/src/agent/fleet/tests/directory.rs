use super::*;
use crate::agent::roster;
use crate::agent::testkit::{take_job, take_task};
use crate::enquiry::RosterState;
use crate::exarchate::{AgentAddress, Next};
use crate::record::{Cause, Status};
use ral_core::data::FOValue;
use ral_core::process::CancelCause;
use std::sync::Barrier;

/// The fixture fleet's own agent, which every survey shows.
const STARTER: crate::record::AgentId = crate::agent::build::FIRST_ID;

#[test]
fn a_reserved_name_counts_construction_until_it_is_dropped() {
    let fleet = Fleet::for_test();
    assert!(fleet.exarchate.nothing_reserved());
    let name = fleet.exarchate.name("building").unwrap();
    assert_eq!(name.name(), "building");
    assert!(!fleet.exarchate.nothing_reserved());
    assert_eq!(fleet.exarchate.living(), [STARTER]);
    assert!(fleet.exarchate.named("building").is_err());
    assert!(fleet.exarchate.name("building").is_err());
    drop(name);
    assert!(fleet.exarchate.nothing_reserved());
    assert!(fleet.exarchate.name("building").is_ok());
}

#[test]
fn unnamed_reserves_the_least_free_name_and_reuses_released_reservations() {
    let fleet = Fleet::for_test();
    let reserved = fleet.exarchate.name("agent-2").unwrap();
    let first = fleet.exarchate.unnamed();
    let third = fleet.exarchate.unnamed();
    assert_eq!([first.name(), third.name()], ["agent-1", "agent-3"]);
    drop((first, reserved));
    let again = [fleet.exarchate.unnamed(), fleet.exarchate.unnamed()];
    assert_eq!(
        again
            .each_ref()
            .map(crate::exarchate::NameReservation::name),
        ["agent-1", "agent-2"]
    );
}

#[test]
fn malformed_names_leave_no_reservation() {
    let fleet = Fleet::for_test();
    for name in ["", "two words", "a/b", "é", "abcdefghijklmnopqrstuvwxy"] {
        assert!(
            matches!(
                fleet.exarchate.name(name).err(),
                Some(AgentFailure::NameMalformed(_))
            ),
            "invalid name {name:?} must be refused"
        );
        assert!(fleet.exarchate.nothing_reserved());
    }
    let name = fleet.exarchate.name("Ab_9-abcdefghijklmnopqrs").unwrap();
    assert_eq!(name.name().len(), 24);
}

#[test]
fn a_refused_name_spends_no_agent_id() {
    let fleet = Fleet::for_test();
    let held = fleet.exarchate.name("held").unwrap();
    assert!(fleet.exarchate.name("held").is_err());
    assert!(fleet.exarchate.name("two words").is_err());
    assert_eq!(fleet.exarchate.unnamed().id().get(), held.id().get() + 1);
}

#[test]
fn racing_reservations_have_exactly_one_owner() {
    let fleet = Fleet::for_test();
    let start = Barrier::new(2);
    let names = std::thread::scope(|scope| {
        let reserve = || {
            start.wait();
            fleet.exarchate.name("contended")
        };
        let first = scope.spawn(reserve);
        let second = scope.spawn(reserve);
        [first.join().unwrap(), second.join().unwrap()]
    });
    assert_eq!(names.iter().filter(|name| name.is_ok()).count(), 1);
    assert_eq!(
        names.iter().find_map(|name| name.as_ref().err()),
        Some(&AgentFailure::NameTaken(
            "`contended` is taken, by an agent that is at work; choose another name".into()
        ))
    );
    drop(names);
    assert!(fleet.exarchate.name("contended").is_ok());
}

/// Neither its close nor the end of its owner frees a name, and the refusal offers the asker
/// only what the asker can do.
#[test]
fn a_name_is_never_freed() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    let child = agent(&fleet, "child", Some(&root));
    let told = |asker: Option<&TestAgent>| {
        let asker = asker.map(|asker| asker.id());
        let refused = fleet.exarchate.reserve(Some("child"), asker).unwrap();
        refused.err().expect("the name is taken").to_string()
    };
    let taken = "`child` is taken, by an agent that";
    assert_eq!(
        told(Some(&root)),
        format!("{taken} is at work; post to it to go on with it, or choose another name")
    );
    assert_eq!(
        told(None),
        format!("{taken} is at work; `/focus child` shows it, or choose another name")
    );
    // After the person's dismissal not even its parent may wake it.
    child.act(crate::exarchate::UserAction::Dismiss).unwrap();
    assert_eq!(
        told(Some(&root)),
        format!("{taken} was dismissed; choose another name")
    );
    child.mailbox.close(Cause::Ended).unwrap();
    drop(child);
    assert!(fleet.exarchate.named("child").is_err());
    assert_eq!(
        told(None),
        format!("{taken} has ended; choose another name")
    );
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
    let before = fleet.exarchate.written().unwrap();
    drop(child);
    for address in [&*root, &retained, &*grandchild, &*sibling] {
        assert!(!address.is_live());
        assert_eq!(address.home().cause(), Some(CancelCause::Cancelled));
    }
    assert!(other.is_live());
    drop((root, grandchild, sibling));
    assert_eq!(fleet.exarchate.written().unwrap(), before);
    for name in ["root", "child", "grandchild", "sibling"] {
        assert!(fleet.exarchate.named(name).is_err());
        assert!(matches!(
            fleet.exarchate.name(name),
            Err(AgentFailure::NameTaken(_))
        ));
    }
}

#[test]
fn a_cut_parent_cannot_commit_a_child_birth() {
    let root = Agent::for_test("system").unwrap();
    let fleet = &root.fleet;
    fleet.exarchate.exit_root(root.id(), Cause::Cancelled);
    let before = fleet.exarchate.written().unwrap();
    assert!(root.fresh_child_named("late").is_err());
    assert_eq!(fleet.exarchate.written().unwrap(), before);
    assert!(fleet.exarchate.named("late").is_err());
    assert!(fleet.exarchate.name("late").is_ok());
}

#[test]
fn the_summary_counts_only_quiesced_replies_to_the_reader() {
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
    child.say("a quiet human follow-up").unwrap();
    let _job = take_job(&mut child.mailbox).expect("the follow-up starts a job");
    assert_eq!(counts(&mid), (2, 0));
    let last = roster::listing(&fleet).pop().unwrap();
    assert_eq!(last.state, RosterState::Busy);
    assert!(matches!(child.mailbox.next(), Next::Settled));
    child.mailbox.deliver_report(Status::Stopped).unwrap();
    assert_eq!(counts(&mid), (2, 0));
}

#[test]
fn a_second_root_is_outside_the_first_roots_tree_but_is_listed() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    let child = agent(&fleet, "child", Some(&root));
    let branch = agent(&fleet, "branch", None);
    let names: Vec<_> = roster::listing(&fleet)
        .into_iter()
        .map(|row| row.name)
        .collect();
    assert_eq!(names[1..], ["root", "child", "branch"]);
    assert!(!branch.who().is_below(root.id()));
    assert_eq!(
        fleet.exarchate.living(),
        [STARTER, root.id(), child.id(), branch.id()]
    );
    assert_eq!(
        fleet
            .exarchate
            .roots()
            .iter()
            .map(AgentAddress::id)
            .collect::<Vec<_>>(),
        [STARTER, root.id(), branch.id()]
    );
    fleet.exarchate.exit_root(branch.id(), Cause::Cancelled);
    assert_eq!(fleet.exarchate.roots().len(), 2);
    assert!(root.is_live());
    assert!(child.is_live());
}

/// Neither a queued prompt nor an offered one ends quiescence: its take does.
#[test]
fn beginning_an_exchange_ends_quiescence_that_observation_does_not_renew() {
    let fleet = Fleet::for_test();
    let mut root = agent(&fleet, "root", None);
    let observe = |root: &TestAgent| {
        let read = root.inspect(|view| (view.quiesced_since(), view.mail().job()));
        read.unwrap()
    };
    let before = observe(&root);
    assert!(matches!(before, (Some(_), None)));
    root.say("hi").unwrap();
    drop(root.mailbox.next());
    assert_eq!(observe(&root), before);
    let _job = take_job(&mut root.mailbox).expect("the prompt starts a job");
    assert!(matches!(observe(&root), (None, Some(_))));
}
