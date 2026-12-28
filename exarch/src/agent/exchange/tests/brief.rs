//! When the host's brief is said.

use super::*;
use crate::agent::testkit::{human_child, marshalled_child};
use crate::bus::UserAction;
use crate::bus::{Command, ContextRewrite};
use crate::record::{FolderChange, Memory, RecordedFolder};

fn told(session: &Agent) -> Vec<String> {
    let texts = records(session)
        .into_iter()
        .filter_map(|record| match record {
            Record::Transcript(Transcript::Briefed { text }) => Some(text),
            _ => None,
        });
    texts.collect()
}

/// The brief that answers a change of folders.
fn brief(session: &Agent, text: &str) {
    let folder = RecordedFolder {
        name: "work".into(),
        folder: "/work".into(),
        read_only: false,
        withdrawn: None,
    };
    listing(session, text, vec![folder]);
}

fn listing(session: &Agent, text: &str, folders: Vec<RecordedFolder>) {
    let change = FolderChange::Share {
        folder: "/work".into(),
        read_only: false,
    };
    let post = session
        .address()
        .act(UserAction::Command(Command::Folder(change)));
    let brief = crate::record::Brief {
        brief: text.into(),
        folders,
        outcome: None,
        profile: None,
    };
    session.mailbox.briefed(post.unwrap(), brief).unwrap();
}

/// One exchange, answered.
fn answered(session: &mut Agent, prompt: &str) {
    run_script(session, Script::new().then(Reply::text("ok")));
    let outcome = deliberate(session, prompt);
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
}

/// A root that has been told `shared` in turn 1.
fn briefed() -> Agent {
    let mut session = Agent::for_test("system").unwrap();
    brief(&session, "shared");
    answered(&mut session, "one");
    session
}

#[test]
fn it_is_said_once_and_not_again() {
    let mut session = briefed();
    answered(&mut session, "two");
    assert_eq!(told(&session), ["shared"]);
    assert!(shown(&session).contains(&"shared".to_string()));
}

#[test]
fn an_agent_another_starts_is_told_once_and_of_each_change() {
    let mut root = briefed();
    let mut helper = marshalled_child(&root, "helper", "`inherit");
    answered(&mut helper, "two");
    assert_eq!(told(&helper), ["shared"]);
    brief(&root, "changed");
    answered(&mut helper, "three");
    assert_eq!(told(&helper), ["shared", "changed"]);
    answered(&mut root, "four");
    let mut branch = human_child(&mut root, Memory::Mnemon, None).unwrap();
    answered(&mut branch, "five");
    assert_eq!(told(&branch), [""; 0], "it remembers being told");
}

#[test]
fn a_helper_hears_that_nothing_is_shared_only_if_it_was_told_of_a_folder() {
    let mut root = briefed();
    let mut helper = marshalled_child(&root, "helper", "`inherit");
    answered(&mut helper, "two");
    listing(&root, "none", Vec::new());
    answered(&mut helper, "three");
    assert_eq!(told(&helper), ["shared", "none"]);
    let mut later = marshalled_child(&root, "later", "`inherit");
    answered(&mut later, "four");
    assert_eq!(told(&later), [""; 0]);
    answered(&mut root, "five");
    assert_eq!(told(&root), ["shared", "none"]);
    let mut opened = human_child(&mut root, Memory::Amnemon, None).unwrap();
    answered(&mut opened, "six");
    assert_eq!(
        told(&opened),
        ["none"],
        "a person may ask it to work in one"
    );
}

#[test]
fn the_newest_of_two_is_said() {
    let mut session = Agent::for_test("system").unwrap();
    brief(&session, "first");
    brief(&session, "second");
    answered(&mut session, "one");
    brief(&session, "third");
    answered(&mut session, "two");
    assert_eq!(told(&session), ["second", "third"]);
}

#[test]
fn it_is_said_again_after_a_rewind_past_it() {
    let mut session = briefed();
    session.body.log.rewind(1).unwrap();
    answered(&mut session, "two");
    assert_eq!(told(&session), ["shared", "shared"]);
}

#[test]
fn it_is_said_again_after_a_clear() {
    let mut session = briefed();
    run_script(&mut session, Script::new().then(Reply::text("ok")));
    let address = session.address().clone();
    address
        .act(UserAction::Command(Command::ContextRewrite(
            ContextRewrite::Clear,
        )))
        .unwrap();
    address.say("two").unwrap();
    address
        .act(UserAction::Command(Command::ContextRewrite(
            ContextRewrite::Close,
        )))
        .unwrap();
    let feed = observe(&session);
    drop(feed.rx().drain_pending());
    let joined = crate::agent::spawn::attend_test(session).unwrap().join();
    assert_eq!(joined, [] as [String; 0]);
    let signals = feed.rx().drain_pending().into_iter();
    let lines = signals.filter_map(|signal| match signal {
        Signal::Commit(commits) => Some(commits),
        Signal::Born(..) | Signal::Log(_) | Signal::Transient(..) => None,
    });
    let records = lines.flatten().flat_map(Commit::into_records);
    let again = records.filter(|record| {
        matches!(
            record.value(),
            Record::Transcript(Transcript::Briefed { .. })
        )
    });
    assert_eq!(again.count(), 1, "told once more");
}

#[test]
fn a_fold_that_leaves_it_does_not_repeat_it() {
    let mut session = Agent::for_test("system").unwrap();
    close_exchange(&mut session, "old", "older");
    brief(&session, "shared");
    answered(&mut session, "one");
    session.body.log.gist(&[(1, 2, "old")]).unwrap();
    session.body.log.fold(None).unwrap();
    answered(&mut session, "two");
    assert_eq!(told(&session), ["shared"]);
}

#[test]
fn a_fold_between_the_prompt_and_the_request_has_it_said_again() {
    let mut session = briefed();
    session.body.log.gist(&[(1, 2, "answered")]).unwrap();
    run_script(&mut session, Script::new().then(Reply::text("ok")));
    let exchange = exchange(&mut session, "two");
    let elsewhere = crate::provider::ModelSelection::for_test("another-model");
    session
        .body
        .gauges
        .request_answered(&elsewhere, now_unix_ms());
    assert!(session.body.log.context().any_waiting());
    session.deliberate(&exchange).unwrap();
    assert!(!session.body.log.context().any_waiting(), "folded");
    assert_eq!(told(&session), ["shared", "shared"]);
}

#[test]
fn it_is_said_again_before_the_retry_after_an_overflow() {
    let mut session = briefed();
    for _ in 0..3 {
        close_exchange(&mut session, &"x".repeat(1000), &"y".repeat(1000));
    }
    let script = Script::new().then(Reply::error(overflow(250_000)));
    run_script(&mut session, script.then(Reply::text("done")));
    let outcome = deliberate(&mut session, "go");
    assert!(matches!(outcome, Ok(Outcome::Complete)), "{outcome:?}");
    assert_eq!(told(&session), ["shared", "shared"]);
    let records = records(&session);
    let narrowed = records
        .iter()
        .position(|r| matches!(r, Record::Control(Control::WindowNarrowed { .. })));
    let again = records
        .iter()
        .rposition(|r| matches!(r, Record::Transcript(Transcript::Briefed { .. })));
    assert!(narrowed < again, "only the retry had to say it");
}

#[test]
fn a_job_opened_by_a_wakeup_is_told() {
    let mut session = Agent::for_test("system").unwrap();
    brief(&session, "shared");
    schedule(
        &mut session,
        crate::schedule::Trigger::After(Duration::from_hours(1)),
        "wake".into(),
        "soon".into(),
    );
    let address = session.address().clone();
    let booked = address.inspect(|view| {
        let next = view.schedules().get("soon").unwrap().next_unix_ms;
        (view.schedules().booked("soon").unwrap(), next)
    });
    let (booking, at) = booked.unwrap();
    let owner = address.as_owner();
    let fired = owner.fire_schedule("soon", booking, at, None, "wake".into());
    assert!(fired.unwrap());
    run_script(&mut session, Script::new().then(Reply::text("ok")));
    let exchange = session.take_exchange().expect("the wakeup is taken up");
    session.deliberate(&exchange).unwrap();
    assert!(records(&session).iter().any(|r| matches!(
        r,
        Record::Transcript(Transcript::UserPrompt {
            voice: Voice::Wakeup,
            ..
        })
    )));
    assert_eq!(told(&session), ["shared"]);
}
