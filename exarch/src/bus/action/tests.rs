use super::*;
use crate::agent::Agent;
use crate::agent::testkit::{has_input, set_provider, settle_next, take_job};
use crate::agent_directory::AgentDirectory;
use crate::bus::commits;
use crate::picture::tests::pictured;
use crate::provider::scripted::Script;
use crate::provider::{PickByName, Provider, Tuning, pricing};
use crate::record::{Cause, ConfigFile, Control, ModelSelection, Proposal, Record};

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

/// Take `action` as a line of its own.
fn taken(agent: &Agent, agents: &AgentDirectory, number: u64, action: UserAction) {
    let line = agents.act(action_id("a", number), agent.id(), action);
    assert_eq!(line.unwrap(), Some(written(agent)));
}

fn post() -> UserAction {
    UserAction::Post("go".into())
}

/// Have `agent` ask for a change of a config file: the line that did.
fn asks(agent: &Agent) -> u64 {
    let proposal = Proposal {
        model: "m".into(),
        of: ConfigFile::Project,
        file: "f".into(),
        was: String::new(),
        text: "t".into(),
        does: Vec::new(),
        rationale: "r".into(),
    };
    let row = LocalControl::Proposed(Some(Box::new(proposal)));
    (agent.address().as_owner())
        .control(row, Vec::new())
        .unwrap();
    agent.fleet.log.proposal(agent.id()).expect("it waits").0
}

#[test]
fn what_a_window_sent_before_it_came_back_is_void() {
    let (agent, agents) = fixture();
    let line = asks(&agent);
    let window = |name| action_id(name, 0).window;
    let comes = |name, sent| agents.visit(false, &window(name), sent).unwrap().is_some();
    assert!(comes("a", None));
    taken(&agent, &agents, 2, post());
    assert!(matches!(
        last_rows(&agent).as_slice(),
        [
            Record::Control(Control::Asked { action: 2, .. }),
            Record::Control(Control::Posted(_))
        ]
    ));
    let context = || UserAction::Command(AgentCommand::Context);
    taken(&agent, &agents, 3, context());
    // The second is of a stream that was given up, and is heard last.
    for sent in [5, 4] {
        assert!(comes("a", Some(sent)));
    }
    let before = written(&agent);
    let yes = UserAction::Answer { line, yes: true };
    for (number, action) in [(4, post()), (5, UserAction::Recall), (5, yes)] {
        let late = agents.act(action_id("a", number), agent.id(), action);
        assert_eq!((late.unwrap(), written(&agent)), (None, before));
    }
    assert!(agent.fleet.log.proposal(agent.id()).is_some());
    taken(&agent, &agents, 6, post());
    assert_eq!(agent.address().queued(), ["go", "/context", "go"]);
    assert!(!comes("b", Some(0)), "it was another life that greeted it");
}

#[test]
fn a_yes_is_offered_once_it_is_answered_and_is_said_once() {
    let (mut agent, agents) = fixture();
    let line = asks(&agent);
    let yes = || UserAction::Answer { line, yes: true };
    let said = agents.act(action_id("a", 1), agent.id(), yes()).unwrap();
    assert!(!has_input(agent.address()));
    let again = agents.act(action_id("b", 1), agent.id(), yes());
    assert!(matches!(again, Err(Declined::Answered)));

    let run = &agent.fleet.log;
    let said = said.expect("a new window's act");
    run.answered(agent.id(), said, "done".into()).unwrap();
    assert!(has_input(agent.address()));
    let ((post, _), _) = take_job(&mut agent.mailbox).expect("the answer");
    assert_eq!(post.text, "done");
}

#[test]
fn a_stop_ends_the_exchange_and_takes_back_what_is_queued() {
    let (mut agent, agents) = fixture();
    agent.address().say("go").unwrap();
    let (_, exchange) = take_job(&mut agent.mailbox).expect("the prompt");
    let job = agent
        .mailbox
        .inspect(|view| view.mail().job())
        .unwrap()
        .expect("an open job");
    let stop = || UserAction::Stop(Some(job));
    // A post that a stop does not take back.
    agent.mailbox.post_surface(0, None, Vec::new());
    agent.address().say("queued").unwrap();

    taken(&agent, &agents, 1, stop());
    assert!(exchange.is_cancelled());
    assert!(matches!(
        last_rows(&agent).as_slice(),
        [
            Record::Control(Control::Asked { .. }),
            Record::Control(Control::Withdrawn { .. }),
            Record::Control(Control::Stopped)
        ]
    ));
    drop(exchange);
    assert!(settle_next(&mut agent.mailbox));

    let (_, second) = take_job(&mut agent.mailbox).expect("the waiting post");
    assert!(!second.is_cancelled());

    let job = agent
        .mailbox
        .inspect(|view| view.mail().job())
        .unwrap()
        .expect("a job of its own");
    taken(&agent, &agents, 2, UserAction::Stop(Some(job)));
    assert!(second.is_cancelled());
    assert!(matches!(
        last_rows(&agent).as_slice(),
        [
            Record::Control(Control::Asked { .. }),
            Record::Control(Control::Stopped)
        ]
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
    assert!(matches!(
        refused(UserAction::Stop(Some(job))),
        Declined::JobEnded
    ));
    assert!(matches!(refused(UserAction::Recall), Declined::Nothing));
    agent.fleet.log.exit_root(id, Cause::Cancelled);
    let command = UserAction::Command(AgentCommand::Context);
    for action in [
        post(),
        command,
        UserAction::Recall,
        UserAction::Stop(Some(job)),
    ] {
        assert!(matches!(refused(action), Declined::Ended(ended) if ended == id));
    }
}

#[test]
fn a_failed_run_answers_as_failed_after_its_owners_are_gone() {
    let agent = Agent::for_test("system").unwrap();
    let (address, emitter) = (agent.address().clone(), agent.emitter().clone());
    drop(agent);
    assert!(matches!(address.say("late"), Err(Declined::Ended(_))));
    drop(emitter.fail(std::io::Error::other("injected")));
    let command = UserAction::Command(AgentCommand::Clear);
    for action in [
        post(),
        command,
        UserAction::Recall,
        UserAction::Stop(Some(1.into())),
    ] {
        assert!(matches!(address.act(action), Err(Declined::Failed(_))));
    }
}

#[test]
fn a_stop_that_saw_no_job_spares_one_that_opened_meanwhile() {
    let (mut agent, agents) = fixture();
    agent.address().say("go").unwrap();
    let (_, exchange) = take_job(&mut agent.mailbox).expect("the prompt");
    let why = agents.act(action_id("a", 1), agent.id(), UserAction::Stop(None));
    assert!(matches!(why, Err(Declined::JobEnded)));
    assert!(!exchange.is_cancelled());
}

#[test]
fn pictures_are_refused_a_blind_model_and_beyond_four_waiting() {
    let (mut agent, _) = fixture();
    let send = |agent: &Agent, count| {
        let message = pictured("see", &vec![0; count]);
        agent.address().act(UserAction::Post(message))
    };
    send(&agent, 2).unwrap();
    send(&agent, 2).unwrap();
    assert!(matches!(send(&agent, 1), Err(Declined::Crowded(5))));
    let blind = Provider::scripted("test-model", Script::new()).blind();
    set_provider(&mut agent, Arc::new(blind));
    let why = send(&agent, 1).unwrap_err().to_string();
    assert!(why.starts_with("test-model cannot see pictures"), "{why}");
    agent.address().say("words alone").unwrap();
}

/// The last queued `/model` says who will be sent the pictures, else the selection does.
#[test]
fn a_picture_is_judged_for_the_model_that_a_queued_model_command_names() {
    ral_core::isolated!(
        a_picture_is_judged_for_the_model_that_a_queued_model_command_names,
        || {
            let entry = |id, reads: &[&str]| {
                serde_json::json!({"id": id, "pricing": {"prompt": "1", "completion": "1"},
                    "architecture": {"input_modalities": reads}})
            };
            let listed = [entry("sees", &["image"]), entry("blind", &["text"])];
            pricing::list(serde_json::json!({"data": listed}));
            let (agent, agents) = fixture();
            let model = |model: &str| {
                UserAction::Command(AgentCommand::Model(PickByName {
                    account: "openrouter".into(),
                    model: model.into(),
                    via: None,
                    tuning: Tuning::default(),
                }))
            };
            let picture = || UserAction::Post(pictured("see", &[1]));
            taken(&agent, &agents, 1, model("blind"));
            let refused = agents.act(action_id("a", 2), agent.id(), picture());
            assert!(matches!(refused, Err(Declined::Blind(name)) if name == "blind"));
            let blind = ModelSelection {
                sees: false,
                ..ModelSelection::for_test("blind")
            };
            agent.address().set_model_for_test(blind).unwrap();
            taken(&agent, &agents, 3, model("sees"));
            taken(&agent, &agents, 4, picture());
        }
    );
}
