//! A dismissal and a waking, led by the agents' own threads.

use super::*;
use crate::record::{EnquiryAction, PostingId};
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::shell::runtime::Mooring;
use ral_core::test_helper::eventually;
use ral_core::{Shell, Value};
use std::sync::atomic::{AtomicBool, Ordering};

const WAIT: Duration = Duration::from_secs(10);

fn is_still(agent: &AgentAddress) -> bool {
    (agent.inspect(|view| view.mail().is_dismissed() && !view.shell_ends())).unwrap()
}

fn tells(row: &Record, says: &str) -> bool {
    matches!(row, Record::Transcript(Transcript::Notice { text }) if text.contains(says))
}

/// The helper is in a `guard` whose release wants what it may do after a Stop, and the one below it
/// runs a job that takes its time to end.
#[test]
fn a_dismissal_returns_once_all_is_still_and_a_post_wakes_with_a_fresh_shell() {
    let [busy, released, began, ended] = [(); 4].map(|()| Arc::new(AtomicBool::new(false)));
    let word = |name, body: Box<dyn Fn(&mut Shell) + Send + Sync>| {
        let body = move |_: &[Value], _: &Mooring, shell: &mut Shell| {
            body(shell);
            Ok(Value::UNIT)
        };
        let (scheme, body) = (scheme_test_clear_block_forever, Arc::new(body));
        BuiltinEntry::new(name, scheme, "test-only", BuiltinBody::Captured(body))
    };
    let until_struck = |shell: &mut Shell| {
        while shell.poll().is_ok() {
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    let (on, late, job, over) = (busy.clone(), released.clone(), began.clone(), ended.clone());
    let words: Arc<[BuiltinEntry]> = Arc::new([
        word("test-busy".into(), {
            Box::new(move |shell| {
                on.store(true, Ordering::Release);
                until_struck(shell);
            })
        }),
        word("test-released".into(), {
            Box::new(move |_| late.store(true, Ordering::Release))
        }),
        word("test-job".into(), {
            Box::new(move |shell| {
                job.store(true, Ordering::Release);
                until_struck(shell);
                std::thread::sleep(Duration::from_millis(300));
                over.store(true, Ordering::Release);
            })
        }),
    ]);
    let root = Agent::for_test_with(TestLaunch {
        definition: dressed(move |runtime| {
            runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS);
            runtime.install_captured_builtins(&words);
        }),
        ..TestLaunch::new("system")
    })
    .unwrap();
    let mut helper = root.fresh_child_named("helper").unwrap();
    let mut below = helper.fresh_child_named("below").unwrap();
    let call = |source: &str| Reply::tool_calls(vec![ral_call("call", source)]);
    let job = "let job = spawn 'job' { test-job }\ntest-clear-block-forever";
    set_provider(
        &mut below,
        scripted("test-model", Script::new().then(call(job))),
    );
    let guarded = "let made = 1\nguard { } { |_| test-busy } { |_ _| \
                   test-released\n exarch-board `post [as: `public, text: 'late'] }";
    let script = Script::new()
        .then(call(guarded))
        .then(call("return $made"))
        .then(call("exarch-agents `reply 'awake'"));
    set_provider(&mut helper, scripted("test-model", script));
    let below = launch_child(&helper, below, None);
    eventually(WAIT, || began.load(Ordering::Acquire).then_some(())).expect("the job runs");
    let helper = launch_child(&root, helper, None);
    eventually(WAIT, || busy.load(Ordering::Acquire).then_some(())).expect("the guard runs");

    let scope = SessionScope::default();
    let row = |_| {
        let (verb, outcome) = (EnquiryAction::Dismiss, Ok(String::new()));
        let subject = Some("helper".into());
        (ViewEvent::HarnessCall {
            verb,
            subject,
            outcome,
        })
        .into()
    };
    assert!(root.mailbox.dismiss(helper.id(), row, &scope).unwrap().0);
    assert!(ended.load(Ordering::Acquire), "the job below has ended");
    assert!(is_still(&helper) && is_still(&below));
    assert!(released.load(Ordering::Acquire), "the release ran");
    let posts = root.fleet.exarchate.board().since(PostingId(0)).unwrap();
    assert!(posts.is_empty(), "and posted nothing: {posts:?}");

    let since = here(&root.fleet.exarchate);
    helper.post_note();
    let _ = post(&root.mailbox, &helper, "again");
    let settled = root.mailbox.settled(helper.id(), &scope).unwrap().unwrap();
    let awake = FOValue::String {
        value: "awake".into(),
    };
    assert_eq!(settled.expect("a reply").1, Status::Replied(awake));
    let told = records_after(&root.fleet.exarchate, since);
    let read = |row: &Record| matches!(row, Record::Transcript(Transcript::Steering { text, .. }) if text.contains("again"));
    let asked = |row: &Record| matches!(row, Record::Forensic(Forensic::TurnStarted { .. }));
    let [read, asked] = [told.iter().position(read), told.iter().position(asked)];
    assert!(read.is_some() && read < asked, "{told:?}");
    assert_eq!(
        told.iter()
            .filter(|row| tells(row, "was called off. Your helpers were dismissed too."))
            .count(),
        1
    );
    assert!(
        told.iter().any(
            |row| matches!(row, Record::Transcript(Transcript::ToolResult(result))
                if result.content.contains("undefined variable: $made"))
        ),
        "{told:?}"
    );
    assert!(is_still(&below));
}

/// Of the person's: a lost one whose successor the dismissal overtakes, none to be had, one that is
/// stopped as it is made, and one whose end nobody can certify. A word wakes it after each.
#[cfg(unix)]
#[test]
fn a_dismissed_agent_outlives_whatever_becomes_of_its_shells() {
    use crate::failure::LocationError;
    use crate::record::{Commit, Memory};
    use crate::test_helper::{FakeFactory, Guest};
    let unreached = LocationError::NotReaped(guest_abi::init::NotReaped::TimedOut);
    let factory = FakeFactory::new([
        Guest::Spawns,
        Guest::Spawns,
        Guest::Freezes(Arc::default()),
        Guest::Refuses(unreached),
        Guest::Freezes(Arc::new(true.into())),
        Guest::Lingers,
        Guest::Spawns,
    ]);
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = false;
    let (mut root, _scratch) = Agent::socket_for_test(launch, factory.clone());
    let mut side = human_child(&mut root, Memory::Amnemon, Some("side".into())).unwrap();
    let script = Script::new()
        .then(Reply::text("third"))
        .then(Reply::text("fourth"));
    set_provider(&mut side, scripted("test-model", script));
    side.engine().transport().disconnect(dropped());
    let (address, id) = (side.address().clone(), side.id());
    let exarchate = root.fleet.exarchate.clone();
    let dismiss = {
        let address = address.clone();
        move || {
            let _ = address.act(UserAction::Dismiss).unwrap();
        }
    };
    let stills = || {
        eventually(WAIT, || is_still(&address).then_some(())).expect("its shell is gone");
        assert!(address.is_live());
    };
    // What it writes from when `act` is done until `done` holds of a row.
    let until = |act: &dyn Fn(), done: &dyn Fn(&Record) -> bool| {
        let since = here(&exarchate);
        act();
        let own = |commits: &[Commit]| {
            let own = commits.iter().filter(|commit| commit.agent() == id);
            rows(own.cloned().collect())
        };
        own(&until_lines(&exarchate, since, |commits, _| {
            own(commits).iter().any(done)
        }))
    };
    let say = |words: &'static str| {
        let address = &address;
        move || {
            let _ = address.say(words).unwrap();
        }
    };
    let settles = |stop: bool| move |row: &Record| matches!(row, Record::Control(Control::JobSettled { stopped, .. }) if *stopped == stop);

    factory.before_reap(dismiss.clone());
    let _ = address.say("lost").unwrap();
    side.launch();
    stills();
    assert_eq!(factory.dialled(), 3);

    let told = until(&say("first"), &settles(false));
    assert!(
        told.iter().any(
            |row| matches!(row, Record::Forensic(Forensic::Error { text })
                if text.contains("the next message tries again"))
        ),
        "{told:?}"
    );

    let stop = || {
        say("second")();
        eventually(WAIT, || (factory.dialled() == 5).then_some(())).expect("a shell is made");
        assert!(address.stop_current());
    };
    let began = Instant::now();
    let _ = until(&stop, &settles(true));
    assert!(began.elapsed() < WAIT, "the stop ends the wait");

    let told = until(&say("third"), &|row| answers(row, "third"));
    assert!(told.iter().any(|row| tells(row, "told to end. Pins")));
    let _ = until(&dismiss, &|row| {
        matches!(row, Record::Forensic(Forensic::TeardownFailed { failure })
            if failure.contains("what it started may still run"))
    });
    stills();
    let told = until(&say("fourth"), &|row| answers(row, "fourth"));
    assert!(told.iter().any(|row| tells(row, "told to end. Pins")));
    assert_eq!(factory.dialled(), 7);
}
