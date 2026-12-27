use super::*;
use crate::agent::Agent;
use crate::agent::testkit::take_job;
use crate::bus::{Said, commits};
use crate::port::Port;
use crate::record::{Cause, Control, Record, Voice};

fn fixture() -> (Agent, Port) {
    let agent = Agent::for_test("system").unwrap();
    let port = Port::new(agent.fleet.log.clone());
    (agent, port)
}

fn asked(window: &str, act: u64) -> Asked {
    let window = window.repeat(32).parse().expect("a token");
    Asked { window, act }
}

fn written(agent: &Agent) -> u64 {
    agent.fleet.log.written().unwrap().commit
}

fn last_rows(agent: &Agent) -> Vec<Record> {
    let commit = commits(agent.emitter()).pop().expect("a line");
    commit.records().iter().map(|r| r.value().clone()).collect()
}

/// `deed` is done once; its repeat writes no line.
fn once(agent: &Agent, port: &Port, window: &str, act: u64, deed: impl Fn() -> Deed) {
    let line = port.act(asked(window, act), agent.id(), deed()).unwrap();
    assert_eq!(line, Some(written(agent)));
    let after = written(agent);
    let again = port.act(asked(window, act), agent.id(), deed()).unwrap();
    assert_eq!((again, written(agent)), (None, after));
}

fn post() -> Deed {
    Deed::Post("go".into())
}

#[test]
fn a_post_or_a_command_is_done_once_per_window_and_number() {
    let (agent, port) = fixture();
    once(&agent, &port, "a", 2, post);
    assert!(matches!(
        last_rows(&agent).as_slice(),
        [
            Record::Control(Control::Asked { act: 2, .. }),
            Record::Control(Control::Posted(_))
        ]
    ));
    once(&agent, &port, "a", 3, || {
        Deed::Command(Command::Read(crate::bus::Read::Context))
    });
    assert_eq!(agent.address().queued(), ["go", "/context"]);
    let lower = port.act(asked("a", 1), agent.id(), post()).unwrap();
    assert_eq!(lower, None);
    once(&agent, &port, "b", 1, post);
}

#[test]
fn a_recall_repeated_leaves_what_was_queued_since() {
    let (agent, port) = fixture();
    agent.address().say("first").unwrap();
    agent.fleet.log.listen();
    once(&agent, &port, "a", 1, || Deed::Recall);
    let said: Vec<Said> = agent.fleet.log.said();
    assert_eq!(said.len(), 1);
    assert_eq!(said[0].agents[&agent.id()].recallable, [""; 0]);
    agent.address().say("second").unwrap();
    let again = port.act(asked("a", 1), agent.id(), Deed::Recall).unwrap();
    assert_eq!(again, None);
    assert_eq!(agent.address().recallable(), ["second"]);
}

#[test]
fn a_stop_repeated_spares_the_next_exchange_of_its_job() {
    let (mut agent, port) = fixture();
    agent.address().say("go").unwrap();
    let (_, exchange) = take_job(&mut agent.mailbox).expect("the prompt");
    let job = agent
        .mailbox
        .inspect(|view| view.mail().job())
        .unwrap()
        .expect("an open job");
    let stop = || Deed::Stop(job);
    // A post that a stop does not take back.
    agent.mailbox.post_surface(0, None, Vec::new());
    agent.address().say("queued").unwrap();

    once(&agent, &port, "a", 1, stop);
    assert!(exchange.is_cancelled());
    assert!(matches!(
        last_rows(&agent).as_slice(),
        [
            Record::Control(Control::Asked { .. }),
            Record::Control(Control::Withdrawn { .. })
        ]
    ));
    drop(exchange);

    let (_, second) = take_job(&mut agent.mailbox).expect("the waiting post");
    let after = written(&agent);
    let again = port.act(asked("a", 1), agent.id(), stop()).unwrap();
    assert_eq!((again, written(&agent)), (None, after));
    assert!(!second.is_cancelled());

    once(&agent, &port, "a", 2, stop);
    assert!(second.is_cancelled());
    assert!(matches!(
        last_rows(&agent).as_slice(),
        [Record::Control(Control::Asked { .. })]
    ));
}

#[test]
fn a_refused_act_writes_nothing() {
    let (agent, port) = fixture();
    let id = agent.id();
    let job = JobId::from(1);
    let before = written(&agent);
    let refused = |deed| {
        let why = port.act(asked("a", 1), id, deed).unwrap_err();
        assert_eq!(written(&agent), before, "{why}");
        why
    };
    assert!(matches!(refused(Deed::Stop(job)), Declined::Over));
    assert!(matches!(refused(Deed::Recall), Declined::Nothing));
    agent.fleet.log.exit_root(id, Cause::Cancelled);
    let command = Deed::Command(Command::Read(crate::bus::Read::Context));
    for deed in [post(), command, Deed::Recall, Deed::Stop(job)] {
        assert!(matches!(refused(deed), Declined::Ended(ended) if ended == id));
    }
}

#[test]
fn a_number_outlives_a_rewind_and_a_clear() {
    let (mut agent, port) = fixture();
    once(&agent, &port, "a", 5, post);
    once(&agent, &port, "a", 6, || Deed::Recall);
    agent
        .body
        .log
        .append_user("turn".into(), Voice::Human)
        .unwrap();
    agent.body.log.rewind(1).unwrap();
    agent.clear().unwrap();
    let again = port.act(asked("a", 6), agent.id(), post()).unwrap();
    assert_eq!(again, None);
    once(&agent, &port, "a", 7, post);
}

#[test]
fn a_failed_run_answers_as_failed_after_its_owners_are_gone() {
    let agent = Agent::for_test("system").unwrap();
    let (address, emitter) = (agent.address().clone(), agent.emitter().clone());
    drop(agent);
    assert!(matches!(address.say("late"), Err(Declined::Ended(_))));
    drop(emitter.fail(std::io::Error::other("injected")));
    let command = Deed::Command(Command::Rewrite(crate::bus::Rewrite::Clear));
    for deed in [post(), command, Deed::Recall, Deed::Stop(1.into())] {
        assert!(matches!(address.act(deed), Err(Declined::Failed(_))));
    }
}
