use super::*;
use crate::agent::Agent;
use crate::agent::testkit::take_job;
use crate::agent_directory::AgentDirectory;
use crate::bus::{RunUpdate, commits};
use crate::record::{Cause, Control, Record, Voice};

fn fixture() -> (Agent, AgentDirectory) {
    let agent = Agent::for_test("system").unwrap();
    let agents = AgentDirectory::new(agent.fleet.log.clone());
    (agent, agents)
}

fn action_id(window: &str, action: u64) -> ActionId {
    let window = window.repeat(32).parse().expect("a token");
    ActionId { window, action }
}

fn written(agent: &Agent) -> u64 {
    agent.fleet.log.written().unwrap().commit
}

fn last_rows(agent: &Agent) -> Vec<Record> {
    let commit = commits(agent.emitter()).pop().expect("a line");
    commit.records().iter().map(|r| r.value().clone()).collect()
}

/// A repeated action writes no line.
fn once(
    agent: &Agent,
    agents: &AgentDirectory,
    window: &str,
    number: u64,
    action: impl Fn() -> UserAction,
) {
    let line = agents
        .act(action_id(window, number), agent.id(), action())
        .unwrap();
    assert_eq!(line, Some(written(agent)));
    let after = written(agent);
    let again = agents
        .act(action_id(window, number), agent.id(), action())
        .unwrap();
    assert_eq!((again, written(agent)), (None, after));
}

fn post() -> UserAction {
    UserAction::Post("go".into())
}

#[test]
fn a_post_or_a_command_is_done_once_per_window_and_number() {
    let (agent, agents) = fixture();
    once(&agent, &agents, "a", 2, post);
    assert!(matches!(
        last_rows(&agent).as_slice(),
        [
            Record::Control(Control::Asked { action: 2, .. }),
            Record::Control(Control::Posted(_))
        ]
    ));
    once(&agent, &agents, "a", 3, || {
        UserAction::Command(Command::ContextRead(crate::bus::ContextRead::Context))
    });
    assert_eq!(agent.address().queued(), ["go", "/context"]);
    let lower = agents.act(action_id("a", 1), agent.id(), post()).unwrap();
    assert_eq!(lower, None);
    once(&agent, &agents, "b", 1, post);
}

#[test]
fn a_recall_repeated_leaves_what_was_queued_since() {
    let (agent, agents) = fixture();
    agent.address().say("first").unwrap();
    agent.fleet.log.listen();
    once(&agent, &agents, "a", 1, || UserAction::Recall);
    let said: Vec<RunUpdate> = agent.fleet.log.said();
    assert_eq!(said.len(), 1);
    assert_eq!(said[0].agents[&agent.id()].recallable, [""; 0]);
    agent.address().say("second").unwrap();
    let again = agents
        .act(action_id("a", 1), agent.id(), UserAction::Recall)
        .unwrap();
    assert_eq!(again, None);
    assert_eq!(agent.address().recallable(), ["second"]);
}

#[test]
fn a_stop_repeated_spares_the_next_exchange_of_its_job() {
    let (mut agent, agents) = fixture();
    agent.address().say("go").unwrap();
    let (_, exchange) = take_job(&mut agent.mailbox).expect("the prompt");
    let job = agent
        .mailbox
        .inspect(|view| view.mail().job())
        .unwrap()
        .expect("an open job");
    let stop = || UserAction::Stop(job);
    // A post that a stop does not take back.
    agent.mailbox.post_surface(0, None, Vec::new());
    agent.address().say("queued").unwrap();

    once(&agent, &agents, "a", 1, stop);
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
    let again = agents.act(action_id("a", 1), agent.id(), stop()).unwrap();
    assert_eq!((again, written(&agent)), (None, after));
    assert!(!second.is_cancelled());

    once(&agent, &agents, "a", 2, stop);
    assert!(second.is_cancelled());
    assert!(matches!(
        last_rows(&agent).as_slice(),
        [Record::Control(Control::Asked { .. })]
    ));
}

#[test]
fn a_refused_action_writes_nothing() {
    let (agent, agents) = fixture();
    let id = agent.id();
    let job = JobId::from(1);
    let before = written(&agent);
    let refused = |action| {
        let why = agents.act(action_id("a", 1), id, action).unwrap_err();
        assert_eq!(written(&agent), before, "{why}");
        why
    };
    assert!(matches!(refused(UserAction::Stop(job)), Declined::JobEnded));
    assert!(matches!(refused(UserAction::Recall), Declined::Nothing));
    agent.fleet.log.exit_root(id, Cause::Cancelled);
    let command = UserAction::Command(Command::ContextRead(crate::bus::ContextRead::Context));
    for action in [post(), command, UserAction::Recall, UserAction::Stop(job)] {
        assert!(matches!(refused(action), Declined::Ended(ended) if ended == id));
    }
}

#[test]
fn a_number_outlives_a_rewind_and_a_clear() {
    let (mut agent, agents) = fixture();
    once(&agent, &agents, "a", 5, post);
    once(&agent, &agents, "a", 6, || UserAction::Recall);
    agent
        .body
        .log
        .append_user("turn".into(), Voice::Human)
        .unwrap();
    agent.body.log.rewind(1).unwrap();
    agent.clear().unwrap();
    let again = agents.act(action_id("a", 6), agent.id(), post()).unwrap();
    assert_eq!(again, None);
    once(&agent, &agents, "a", 7, post);
}

#[test]
fn a_failed_run_answers_as_failed_after_its_owners_are_gone() {
    let agent = Agent::for_test("system").unwrap();
    let (address, emitter) = (agent.address().clone(), agent.emitter().clone());
    drop(agent);
    assert!(matches!(address.say("late"), Err(Declined::Ended(_))));
    drop(emitter.fail(std::io::Error::other("injected")));
    let command = UserAction::Command(Command::ContextRewrite(crate::bus::ContextRewrite::Clear));
    for action in [
        post(),
        command,
        UserAction::Recall,
        UserAction::Stop(1.into()),
    ] {
        assert!(matches!(address.act(action), Err(Declined::Failed(_))));
    }
}
