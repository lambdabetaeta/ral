//! Runtime owners, their children, and the decision that precedes teardown.

use super::*;
use crate::agent::arrival::join;
use crate::agent::nursery::ChildThread;
use crate::bus::PostDetail;
use crate::record::Post;
use crate::record::{PostId, RECORD, Sender};
use ral_core::process::CancelCause;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const WAIT: Duration = Duration::from_secs(10);

fn poll_until(mut ready: impl FnMut() -> bool) {
    let ready = || ready().then_some(());
    ral_core::test_helper::eventually(WAIT, ready).expect("the owner finishes");
}

fn next_child(parent: &mut Agent) -> (crate::record::AgentId, Status<FOValue>) {
    let run = parent.fleet.log.clone();
    let root = parent.id();
    let _deadline =
        ral_core::process::arm_callback(WAIT, move || run.exit_root(root, Cause::Cancelled));
    let Next::Take {
        mut offered,
        exchange: _exchange,
    } = parent.mailbox.next()
    else {
        panic!("a parent takes the report")
    };
    let (_, unit) = offered
        .take(FollowUp::Nothing, Vec::new(), None)
        .unwrap()
        .unwrap();
    let (
        Post {
            sender: Sender::Report { child: id },
            ..
        },
        Some(PostDetail::Ended {
            outcome: status, ..
        }),
    ) = single_input(unit)
    else {
        panic!("a child report")
    };
    (id, status)
}

#[test]
fn an_open_helper_answers_a_follow_up_after_its_first_reply() {
    let mut parent = trunk(false);
    let mut helper = parent.fresh_child_named("helper").unwrap();
    set_provider(&mut helper, replying(&["$[1]", "$[2]"]));
    let feed = observe(&parent);
    let handle = launch_child(&mut parent, helper, None);
    let replied = |value| (handle.id(), Status::Replied(FOValue::Int { value }));
    assert_eq!(next_child(&mut parent), replied(1));
    poll_until(|| handle.inspect(|view| !view.working()).unwrap());
    fixture_message(&parent.mailbox, &handle, "another question");
    assert_eq!(next_child(&mut parent), replied(2));
    poll_until(|| handle.inspect(|view| !view.working()).unwrap());
    handle.as_owner().close(Cause::Ended, None).unwrap();
    assert_eq!(parent.body.nursery.join(handle.id()), [] as [String; 0]);
    let signals = feed.rx().drain_pending();
    let marks = signals.iter().filter_map(|signal| match signal {
        Signal::Commit(commits) => {
            let mut rows = commits.iter().flat_map(|commit| commit.values());
            let prompt = |r| matches!(r, &Record::Transcript(Transcript::UserPrompt { .. }));
            let settled = |r| matches!(r, &Record::Control(Control::JobSettled { .. }));
            rows.find_map(|r| {
                (prompt(r).then_some("prompt")).or_else(|| settled(r).then_some("settled"))
            })
        }
        _ => None,
    });
    assert!(marks.eq(["prompt", "settled", "prompt", "settled"]));
}

#[test]
fn idle_expiry_follows_a_report_without_repeating_it() {
    let mut launch = TestLaunch::new("system");
    launch.policy.agent_idle = crate::bus::IdleLimit::After(Duration::from_millis(20));
    let mut parent = Agent::for_test_with(launch).unwrap();
    let mut helper = parent.fresh_child_named("helper").unwrap();
    set_provider(&mut helper, replying(&["$[42]"]));
    let handle = launch_child(&mut parent, helper, None);
    let reply = Status::Replied(FOValue::Int { value: 42 });
    assert_eq!(next_child(&mut parent), (handle.id(), reply));
    poll_until(|| !handle.is_live());
    assert_eq!(parent.body.nursery.join(handle.id()), [] as [String; 0]);
    assert_eq!(parent.address().queued_posts(), []);
    let closed = parent.fleet.log.closed_at(handle.id());
    let closed = closed.expect("idle expiry closed the helper");
    parent.emitter().assert_synced_through(closed);
    assert_eq!(handle.home().cause(), Some(CancelCause::TimedOut));
}

#[test]
fn a_root_cuts_and_joins_helper_engines_before_ending_its_own() {
    let mut parent = trunk(false);
    let mut child = parent.fresh_child_named("helper").unwrap();
    let helper = child.address().clone();
    let parent_engine = Arc::clone(parent.engine().identity());
    let observed = Arc::new(AtomicBool::new(false));
    let ended = observed.clone();
    let engine = parent_engine.clone();
    parent.body.nursery.adopt(
        helper.clone(),
        ChildThread::new(std::thread::spawn(move || {
            poll_until(|| child.address().home().is_cancelled());
            let failures = child.end(Cause::Ended);
            assert!(engine.session_ended().unwrap().is_none());
            ended.store(true, Ordering::Release);
            failures
        })),
    );
    drop(parent);
    assert!(observed.load(Ordering::Acquire));
    assert!(!helper.is_live());
    assert!(parent_engine.session_ended().unwrap().is_some());
}

#[test]
fn a_post_close_engine_failure_is_unrecorded_but_reaches_died_and_the_join() {
    let worker = HeldWorker::new("test-uncertified-helper-worker");
    let _release = worker.release_on_drop();
    let builtins = worker.builtins();
    let mut parent = Agent::for_test_with(TestLaunch {
        definition: dressed(move |runtime| runtime.install_captured_builtins(&builtins)),
        ..TestLaunch::new("system")
    })
    .unwrap();
    dress_next_shell(|shell| shell.set_worker_drain_grace(Duration::from_millis(20)));
    let mut child = parent.fresh_child_named("helper").unwrap();
    let feed = observe(&parent);
    let ran = child.ral(
        &SessionScope::default().child(),
        "let h = spawn \"held\" { test-uncertified-helper-worker }",
        5,
    );
    assert!(!ran.failed, "{}", ran.text);
    worker.wait_entered();
    let entries = workers(&child);
    close(&child);
    let prefix = parent.run_dir().read(RECORD).unwrap();
    let handle = launch_child(&mut parent, child, None);
    let failures = parent.body.nursery.join(handle.id());
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains("ended without certified engine teardown"));
    assert_eq!(parent.run_dir().read(RECORD).unwrap(), prefix);
    let signals = feed.rx().drain_pending();
    assert!(signals.iter().any(|s| matches!(s, Signal::Transient(id, Transient::Died { reason: Cause::Ended, failures: reported }) if *id == handle.id() && *reported == failures)));
    assert!(!signals.iter().any(
        |s| matches!(s, Signal::Transient(id, Transient::Fault { .. }) if *id == handle.id())
    ));
    worker.release();
    poll_until(|| {
        entries
            .iter()
            .all(|entry| entry.handle.sample().has_ended())
    });
}

#[test]
fn a_queued_report_survives_its_join_and_shares_the_payment_line() {
    let mut parent = trunk(false);
    let helper = parent.fresh_child_named("helper").unwrap();
    let handle = helper.address().clone();
    close(&helper);
    let line = parent.fleet.log.closed_at(handle.id()).unwrap();
    parent.body.nursery.adopt(
        handle.clone(),
        ChildThread::new(std::thread::spawn(move || {
            drop(helper);
            Vec::new()
        })),
    );
    join(&mut parent.body, handle.id());
    assert_eq!(parent.body.nursery.unjoined_names(), [] as [String; 0]);
    assert!(parent.body.nursery.named("helper").is_some());
    let projected = crate::bus::commits(parent.emitter())
        .into_iter()
        .rfind(|commit| commit.number() <= line)
        .unwrap();
    assert_eq!(projected.number(), line);
    assert!(
        matches!(projected.records().first.value(), Record::Control(Control::Posted(post))
        if matches!(post.sender, Sender::Report { child } if child == handle.id()))
    );
    let post = PostId::of(&projected);
    assert_eq!(parent.address().queued_posts(), [post]);
    let feed = observe(&parent);
    assert!(
        parent.take_exchange().is_some(),
        "joined helper's report remains admissible"
    );
    assert!(records_for(feed.rx(), parent.id()).iter().any(|r| matches!(
        r,
        Record::Display(ViewEvent::SubagentDone {
            outcome: Status::Failed(Cause::Ended),
            ..
        })
    )));
}

#[test]
fn a_second_end_keeps_the_first_cut_and_writes_nothing() {
    let mut agent = trunk(false);
    let emitter = agent.emitter().clone();
    assert_eq!(agent.end(Cause::Cancelled), [] as [String; 0]);
    let written = agent.run_dir().read(RECORD).unwrap();
    assert_eq!(agent.end(Cause::Ended), [] as [String; 0]);
    let fault = emitter.fault().expect("the root was cut");
    assert_eq!(*fault.cause(), Cause::Cancelled);
    assert_eq!(agent.run_dir().read(RECORD).unwrap(), written);
}
