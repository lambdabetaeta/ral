use super::*;
use crate::agent::fleet::ChildThread;
use crate::agent::testkit::{here, only_commit, seen, torn_down, until_died};
use crate::exarchate::UserAction;
use crate::failure::WORKER_PANIC_PREFIX;
use crate::record::{AgentCommand, AgentId, Control, PostId, Record, Unavailable};
use ral_core::process::{CancelCause, RootCause};
use ral_core::test_helper::eventually;
use std::sync::mpsc;

const TIMEOUT: Duration = Duration::from_secs(5);

#[test]
fn an_exarchate_cut_ends_every_tree_and_refuses_new_roots_without_writing() {
    let fleet = Fleet::for_test();
    let root = agent(&fleet, "root", None);
    let child = agent(&fleet, "child", Some(&root));
    let other = agent(&fleet, "other", None);
    let before = fleet.exarchate.written().unwrap();
    fleet.exarchate.end(RootCause::Terminated);
    for owner in [&root, &child, &other] {
        assert!(!owner.is_live());
        assert_eq!(owner.mailbox.home().cause(), Some(CancelCause::Terminated));
    }
    assert!(matches!(
        fleet.exarchate.allocate(),
        Err(Unavailable::Ended)
    ));
    assert_eq!(fleet.exarchate.living(), []);
    assert!(fleet.exarchate.roots().is_empty());
    drop((root, child, other));
    assert_eq!(fleet.exarchate.written().unwrap(), before);
    assert!(
        !fleet.exarchate.all_names_free(),
        "teardown cannot reclaim cut names"
    );
}

/// Adopt a root whose thread runs `body`, once it has let its owner go.
fn adopt(fleet: &Arc<Fleet>, name: &str, body: impl FnOnce() -> &'static str + Send + 'static) {
    let owner = agent(fleet, name, None);
    let who = Arc::clone(owner.who());
    let joined = ChildThread::new(std::thread::spawn(move || {
        drop(owner);
        vec![body().into()]
    }));
    fleet.launch.adopt(who, joined);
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
    fleet.exarchate.end(RootCause::Cancelled);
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
    let drained = || fleet.unjoined(None).is_empty();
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
        let who = Arc::clone(racing.who());
        launching.launch.adopt(who, torn_down(&["racing root"]));
        "initial root"
    });
    fleet.exarchate.end(RootCause::Cancelled);
    std::thread::scope(|scope| {
        let joining = scope.spawn(|| fleet.join_children());
        wait_until_drained(&fleet);
        release.send(()).unwrap();
        assert_eq!(joining.join().unwrap(), ["initial root", "racing root"]);
    });
}

#[test]
fn a_launched_root_announces_birth_input_and_death() {
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = false;
    let root = Agent::for_test_with(launch).unwrap();
    let handle = root.address().clone();
    let fleet = root.fleet.clone();
    let cursor = fleet.exarchate.written().unwrap();
    let id = handle.id();
    assert_eq!(id, AgentId::new(0));
    let born = fleet.exarchate.live().look(|state| state.agents.foremost());
    assert!(
        matches!(born, Some((root, ..)) if root == id),
        "born a root"
    );
    let recorder = fleet.exarchate.emitter(id);
    recorder.assert_synced_through(cursor.commit);
    assert_eq!(here(&fleet.exarchate), cursor, "nothing follows the birth");
    let post = handle.say("first input").unwrap();
    let posted = only_commit(&fleet.exarchate, cursor);
    assert_eq!(posted.agent(), id);
    assert_eq!(PostId::of(&posted), post);
    assert!(matches!(posted.values().as_slice(),
        [Record::Control(Control::Asked { .. }), Record::Control(Control::Posted(post))]
            if post.text == "first input"
    ));
    recorder.assert_synced_through(posted.number());
    crate::agent::spawn::launch_test(root).unwrap();
    handle
        .act(UserAction::Command(AgentCommand::Close))
        .unwrap();
    let (_, failures) = until_died(&fleet.exarchate, id);
    let told = || {
        (
            here(&fleet.exarchate),
            seen(&fleet.exarchate, id).map(|(writes, _)| writes),
        )
    };
    let at_death = told();
    let closed = recorder.closed_at();
    recorder.assert_synced_through(closed.expect("the close lands before death is told"));
    assert_eq!(failures, [] as [String; 0]);
    assert_eq!(fleet.join_children(), Vec::<String>::new());
    assert!(fleet.exarchate.all_names_free());
    assert!(fleet.exarchate.named(handle.name()).is_err());
    assert!(fleet.exarchate.name(handle.name()).is_ok());
    assert_eq!(told(), at_death, "nothing follows the death");
}
