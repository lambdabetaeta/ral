use super::*;
use crate::agent::Admission;
use crate::agent::nursery::{Joined, Teardown};
use crate::bus::AgentAddress;
use crate::bus::{Input, Signal, WORKER_PANIC_PREFIX};
use crate::record::{Born, Control, Record, Transient};
use ral_core::process::{CancelCause, RootCause};
use ral_core::sync::LockExt;
use ral_core::test_helper::eventually;
use std::sync::mpsc;

const TIMEOUT: Duration = Duration::from_secs(5);

#[test]
fn fleet_end_ends_every_agent_and_future_roots_are_born_cancelled() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    let child = agent(&fleet, "child", Some(&root));
    let other = agent(&fleet, "other", None);
    fleet.registry.end(RootCause::Terminated);
    for owner in [&root, &child, &other] {
        assert!(!owner.is_live());
        assert_eq!(owner.mailbox.home().cause(), Some(CancelCause::Terminated));
    }
    let late = agent(&fleet, "late", None);
    assert!(!late.is_live());
    assert_eq!(late.mailbox.home().cause(), Some(CancelCause::Terminated));
    assert!(fleet.registry.live().is_empty());
    assert!(fleet.registry.human_children().is_empty());
    assert!(fleet.registry.resolve("late").is_none());
    assert!(!fleet.registry.is_empty(), "ending is not teardown");
    drop((root, child, other, late));
    assert!(fleet.registry.is_empty());
}

#[test]
fn joining_roots_collects_each_failure_and_drains_only_once() {
    let fleet = Fleet::for_test();
    for failure in ["first", "second"] {
        let owner = agent(&fleet, failure, None);
        fleet.adopt(
            (*owner).clone(),
            Joined::new(std::thread::spawn(move || {
                drop(owner);
                Teardown {
                    failures: vec![failure.into()],
                }
            })),
        );
    }
    let owner = agent(&fleet, "panicking", None);
    fleet.adopt(
        (*owner).clone(),
        Joined::new(std::thread::spawn(move || {
            drop(owner);
            panic!("root panic");
        })),
    );
    fleet.registry.end(RootCause::Cancelled);
    assert_eq!(
        fleet.join_children(),
        [
            "first",
            "second",
            &format!("{WORKER_PANIC_PREFIX}root panic")
        ]
    );
    assert_eq!(fleet.join_children(), Vec::<String>::new());
    assert!(fleet.human.lock_ignore_poison().children().next().is_none());
}

#[test]
fn joining_waits_for_a_root_after_its_last_name_leaves() {
    let fleet = Fleet::for_test();
    let owner = agent(&fleet, "departing", None);
    let retained = AgentAddress::clone(&owner);
    let (left, departed) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    fleet.adopt(
        retained.clone(),
        Joined::new(std::thread::spawn(move || {
            drop(owner);
            left.send(()).unwrap();
            resume.recv_timeout(TIMEOUT).unwrap();
            Teardown {
                failures: vec!["late teardown".into()],
            }
        })),
    );
    departed.recv_timeout(TIMEOUT).unwrap();
    assert!(fleet.registry.is_empty());
    assert!(!retained.is_live());
    fleet.registry.end(RootCause::Cancelled);
    let (done, finished) = mpsc::channel();
    std::thread::scope(|scope| {
        let joining = scope.spawn(|| {
            done.send(fleet.join_children()).unwrap();
        });
        assert!(
            eventually(TIMEOUT, || fleet
                .human
                .lock_ignore_poison()
                .children()
                .next()
                .is_none()
                .then_some(()))
            .is_some(),
            "the joiner takes the root thread before waiting on it"
        );
        assert!(matches!(
            finished.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        release.send(()).unwrap();
        assert_eq!(finished.recv_timeout(TIMEOUT).unwrap(), ["late teardown"]);
        joining.join().unwrap();
    });
    assert_eq!(Arc::strong_count(&fleet), 1);
}

#[test]
fn joining_roots_also_joins_a_root_adopted_during_the_join() {
    let fleet = Fleet::for_test();
    let (release, resume) = mpsc::channel();
    let launching = fleet.clone();
    let initial = agent(&fleet, "initial", None);
    fleet.adopt(
        (*initial).clone(),
        Joined::new(std::thread::spawn(move || {
            drop(initial);
            resume.recv_timeout(TIMEOUT).unwrap();
            let racing = agent(&launching, "racing", None);
            launching.adopt(
                (*racing).clone(),
                Joined::new(std::thread::spawn(move || {
                    drop(racing);
                    Teardown {
                        failures: vec!["racing root".into()],
                    }
                })),
            );
            Teardown {
                failures: vec!["initial root".into()],
            }
        })),
    );
    fleet.registry.end(RootCause::Cancelled);
    std::thread::scope(|scope| {
        let joining = scope.spawn(|| fleet.join_children());
        assert!(
            eventually(TIMEOUT, || fleet
                .human
                .lock_ignore_poison()
                .children()
                .next()
                .is_none()
                .then_some(()))
            .is_some(),
            "adopt the racing root only after the first drain"
        );
        release.send(()).unwrap();
        assert_eq!(joining.join().unwrap(), ["initial root", "racing root"]);
    });
    assert_eq!(fleet.join_children(), Vec::<String>::new());
}

#[test]
fn a_launched_root_announces_birth_input_and_death_on_the_original_feed() {
    let mut launch = TestLaunch::new("system");
    launch.policy.admission = Admission::Gated;
    launch.policy.returns = false;
    let root = Agent::for_test_with(launch).unwrap();
    let handle = root.address().clone();
    let fleet = root.fleet.clone();
    let born = Born {
        log_dir: root.log_dir().clone(),
        name: handle.name().to_owned(),
        parent: None,
        resumed: None,
        reader: root.seam().reader(),
    };
    let through = born.reader.since(None).unwrap().1;
    let feed = fleet.take_feed().expect("the fleet's first feed claim");
    assert!(fleet.take_feed().is_none());
    let rx = feed.rx();
    let first = Input::Human {
        text: "first input".into(),
        preface: None,
    };
    let thread = root.launch(born, Some(first)).expect("a root thread");
    fleet.adopt(handle.clone(), thread);
    let id = handle.id();
    assert!(
        matches!(rx.try_recv().unwrap(), Signal::Born(agent, born) if agent == id && born.parent.is_none())
    );
    assert!(
        matches!(rx.try_recv().unwrap(), Signal::Synced { agent, through: synced } if agent == id && synced == through)
    );
    let Signal::Commit(agent, posted) = rx.try_recv().unwrap() else {
        panic!("the first input is posted after the initial watermark");
    };
    assert_eq!(agent, id);
    assert!(matches!(posted.values().as_slice(),
        [Record::Control(Control::Posted(post))] if post.text == "first input"
    ));
    fleet.registry.end(RootCause::Cancelled);
    assert_eq!(fleet.join_children(), Vec::<String>::new());
    assert!(fleet.registry.is_empty());
    assert!(fleet.registry.resolve(handle.name()).is_none());
    assert!(fleet.registry.name(handle.name()).is_ok());
    let mut deaths = 0;
    for signal in rx.drain_pending() {
        assert!(!matches!(signal, Signal::Born(agent, _) if agent == id));
        if matches!(signal, Signal::Transient(agent, Transient::Died { .. }) if agent == id) {
            deaths += 1;
        }
    }
    assert_eq!(deaths, 1);
}
