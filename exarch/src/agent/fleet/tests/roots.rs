use super::*;
use crate::agent::Admission;
use crate::agent::nursery::{Joined, Teardown};
use crate::agent::testkit::{torn_down, until_died};
use crate::bus::{Command, Rewrite, Signal, WORKER_PANIC_PREFIX};
use crate::record::{AgentId, Control, PostId, Record, Unavailable};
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

/// Adopt a root whose thread runs `body`, once it has let its owner go.
fn adopt(fleet: &Arc<Fleet>, name: &str, body: impl FnOnce() -> &'static str + Send + 'static) {
    let owner = agent(fleet, name, None);
    let handle = (*owner).clone();
    let joined = Joined::new(std::thread::spawn(move || {
        drop(owner);
        Teardown {
            failures: vec![body().into()],
        }
    }));
    fleet.adopt(handle, joined);
}

/// Every root is joined once and its failures told, a panicked one's and one
/// whose name has long left included.
#[test]
fn joining_roots_collects_each_failure_and_waits_for_each_thread() {
    let fleet = Fleet::for_test();
    let (release, resume) = mpsc::channel();
    adopt(&fleet, "first", || "first");
    adopt(&fleet, "panicking", || panic!("root panic"));
    adopt(&fleet, "late", move || {
        resume.recv_timeout(TIMEOUT).unwrap();
        "late"
    });
    fleet.registry.exit_run(RootCause::Cancelled);
    std::thread::scope(|scope| {
        let joining = scope.spawn(|| fleet.join_children());
        wait_until_drained(&fleet);
        assert!(!joining.is_finished());
        release.send(()).unwrap();
        assert_eq!(
            joining.join().unwrap(),
            ["first", &format!("{WORKER_PANIC_PREFIX}root panic"), "late"]
        );
    });
    assert_eq!(fleet.join_children(), Vec::<String>::new());
    assert_eq!(Arc::strong_count(&fleet), 1);
}

/// The joiner takes the root threads before it waits on them.
fn wait_until_drained(fleet: &Fleet) {
    let drained = || fleet.human.lock_ignore_poison().children().next().is_none();
    eventually(TIMEOUT, || drained().then_some(())).expect("the joiner takes the threads");
}

#[test]
fn joining_roots_also_joins_a_root_adopted_during_the_join() {
    let fleet = Fleet::for_test();
    let (release, resume) = mpsc::channel();
    let launching = fleet.clone();
    let racing = agent(&fleet, "racing", None);
    adopt(&fleet, "initial", move || {
        resume.recv_timeout(TIMEOUT).unwrap();
        launching.adopt((*racing).clone(), torn_down(&["racing root"]));
        "initial root"
    });
    fleet.registry.exit_run(RootCause::Cancelled);
    std::thread::scope(|scope| {
        let joining = scope.spawn(|| fleet.join_children());
        wait_until_drained(&fleet);
        release.send(()).unwrap();
        assert_eq!(joining.join().unwrap(), ["initial root", "racing root"]);
    });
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
    let (before, _, failures) = until_died(rx, id);
    assert!(
        !before
            .iter()
            .any(|signal| matches!(signal, Signal::Born(..)))
    );
    let closed = recorder.closed_at();
    recorder.assert_synced_through(closed.expect("the close lands before death is told"));
    assert_eq!(failures, [] as [String; 0]);
    assert_eq!(fleet.join_children(), Vec::<String>::new());
    assert!(fleet.registry.is_empty());
    assert!(fleet.registry.resolve(handle.name()).is_none());
    assert!(fleet.registry.name(handle.name()).is_ok());
    assert!(rx.drain_pending().is_empty(), "nothing follows the death");
}
