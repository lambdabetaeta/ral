use super::*;
use crate::agent::Admission;
use crate::agent::nursery::{Joined, Teardown};
use crate::bus::{AgentAddress, Command, Rewrite, Signal, WORKER_PANIC_PREFIX};
use crate::record::{AgentId, Cause, Control, PostId, Record, Transient, Unavailable};
use ral_core::process::{CancelCause, RootCause};
use ral_core::sync::LockExt;
use ral_core::test_helper::eventually;
use std::sync::mpsc;

const TIMEOUT: Duration = Duration::from_secs(5);

#[test]
fn a_run_cut_ends_every_tree_and_refuses_new_roots_without_writing() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    let child = agent(&fleet, "child", Some(&root));
    let other = agent(&fleet, "other", None);
    let before = fleet.log.written().unwrap();
    fleet.registry.exit_run(RootCause::Terminated);
    for owner in [&root, &child, &other] {
        assert!(!owner.is_live());
        assert_eq!(owner.mailbox.home().cause(), Some(CancelCause::Terminated));
    }
    assert!(matches!(fleet.log.allocate(), Err(Unavailable::Ended)));
    assert!(fleet.registry.live().is_empty());
    assert!(fleet.registry.human_children().is_empty());
    drop((root, child, other));
    assert_eq!(fleet.log.written().unwrap(), before);
    assert!(
        !fleet.registry.is_empty(),
        "teardown cannot reclaim cut names"
    );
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
    fleet.registry.exit_run(RootCause::Cancelled);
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
    owner.close(Cause::Ended, None).unwrap();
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
    fleet.registry.exit_run(RootCause::Cancelled);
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
    let racing = agent(&fleet, "racing", None);
    fleet.adopt(
        (*initial).clone(),
        Joined::new(std::thread::spawn(move || {
            drop(initial);
            resume.recv_timeout(TIMEOUT).unwrap();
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
    fleet.registry.exit_run(RootCause::Cancelled);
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
    let cursor = fleet.log.written().unwrap();
    let feed = fleet.take_feed().expect("the fleet's first feed claim");
    assert!(fleet.take_feed().is_none());
    let rx = feed.rx();
    let id = handle.id();
    assert_eq!(id, AgentId::new(0));
    let Signal::Born(agent, born) = rx.try_recv().unwrap() else {
        panic!("the founding root attaches before any other signal");
    };
    assert_eq!(agent, id);
    assert_eq!(born.parent, None);
    assert_eq!(born.cursor, cursor);
    let recorder = fleet.log.emitter(id);
    recorder.assert_synced_through(cursor.commit);
    assert!(rx.drain_pending().is_empty(), "nothing follows the birth");
    let post = handle.steer("first input".into(), None).unwrap();
    let Signal::Commit(slices) = rx.try_recv().unwrap() else {
        panic!("the first input is posted after birth");
    };
    assert!(slices.rest.is_empty());
    let posted = &slices.first;
    assert_eq!(posted.agent(), id);
    assert_eq!(posted.prev(), cursor.commit);
    assert_eq!(PostId::of(posted), post);
    assert!(matches!(posted.values().as_slice(),
        [Record::Control(Control::Posted(post))] if post.text == "first input"
    ));
    recorder.assert_synced_through(posted.number());
    crate::agent::spawn::launch_test(root).unwrap();
    handle.command(Command::Rewrite(Rewrite::Close)).unwrap();
    loop {
        match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Signal::Born(agent, _) if agent == id => panic!("the root attaches only once"),
            Signal::Transient(agent, Transient::Died { failures, .. }) if agent == id => {
                recorder.assert_synced_through(
                    recorder
                        .closed_at()
                        .expect("the close lands before death is announced"),
                );
                assert_eq!(failures, [] as [std::string::String; 0]);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(fleet.join_children(), Vec::<String>::new());
    assert!(fleet.registry.is_empty());
    assert!(fleet.registry.resolve(handle.name()).is_none());
    assert!(fleet.registry.name(handle.name()).is_ok());
    assert!(
        !rx.drain_pending().iter().any(|signal| matches!(
            signal,
            Signal::Born(agent, _) | Signal::Transient(agent, Transient::Died { .. })
                if *agent == id
        )),
        "one birth and one death"
    );
}
