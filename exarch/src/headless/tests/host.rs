use super::*;
use crate::agent::TestLaunch;
use crate::agent::testkit::{launch_child, marshalled_child, replying, take_task};
use crate::bus::AgentAddress;
use crate::record::AgentState;

fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !ready() {
        assert!(Instant::now() < deadline, "the agent never got there");
        std::thread::yield_now();
    }
}

fn job(agent: &AgentAddress) -> Option<crate::record::JobId> {
    agent.inspect(|view| view.mail().job()).unwrap()
}

fn root_of(host: &Host) -> AgentAddress {
    let root = host.children()[0];
    host.fleet().log.address(root).expect("a live root")
}

/// Whether `agent` wrote a row that satisfies `wanted`.
fn wrote(commits: &[Commit], agent: &AgentAddress, wanted: impl Fn(&Record) -> bool) -> bool {
    has_fact(commits, agent.id(), wanted)
}

fn is_in(now: &[LiveUpdate], agent: &AgentAddress, state: AgentState) -> bool {
    (now.iter()).any(|live| live.agent == agent.id() && live.vitals.state == state)
}

fn blocking_root() -> Agent {
    let mut root = testkit::dressed_trunk(|runtime| {
        runtime.install_builtins(testkit::WORKER_REGISTRY_TEST_BUILTINS);
    });
    let block = ral_call("block", "test-clear-block-forever");
    let script = Script::new().then(Reply::tool_calls(vec![block]));
    set_provider(&mut root, scripted("test-model", script));
    root
}

/// End `root` should the frontend hang.
fn watch(root: AgentAddress) -> impl Drop {
    ral_core::process::Deadlines::start()
        .expect("deadlines")
        .arm(WAIT, move || {
            root.run().exit_root(root.id(), Cause::Cancelled);
        })
}

#[test]
fn headless_attends_the_hosts_exact_staged_prompt_in_both_formats() {
    use crate::host::{LaunchEngine, Stage};
    use crate::record::{SeedKind, Sender, Voice};

    let prompt = "  please work\n";
    for format in [OutputFormat::Text, OutputFormat::Json] {
        let launch = TestLaunch::new("system");
        let engine = LaunchEngine::home(
            launch.scratch.clone(),
            ral_core::host::cwd().unwrap(),
            launch.grants,
            ral_core::io::terminal::TerminalState::default(),
        )
        .unwrap();
        let (host, staged) = Host::start(
            launch.policy,
            launch.system,
            engine,
            replying(&["$[[answer: 42]]"]),
            ral_core::protocol::RecordedGrants::default(),
            Some(Stage::Prompt(prompt.into())),
        )
        .unwrap();
        let [(root, seed)] = staged[..] else {
            panic!("the host stages a single root seed");
        };
        let watchdog = watch(host.fleet().log.address(root).unwrap());
        let shown = run_frontend(&host, seed, format);
        drop(watchdog);
        assert_eq!(shown.verdict, Ok(()));
        let out = shown.out;
        match format {
            OutputFormat::Text => assert!(out.contains("answer") && out.contains("42"), "{out}"),
            OutputFormat::Json => {
                let json: serde_json::Value = serde_json::from_str(&out).unwrap();
                assert_eq!(json["result"], serde_json::json!({"answer": 42}));
                assert_eq!(json["is_error"], false);
            }
        }
        let log = format!("Record: {}/{}", host.run_dir(), record::RECORD);
        assert!(shown.err.lines().any(|line| line == log), "{}", shown.err);
        let log = host.run_dir().path().join(record::RECORD);
        assert_eq!(host.end(), [] as [String; 0]);
        let records = record::read_records(&log).unwrap();
        let posts: Vec<_> = records
            .iter()
            .filter_map(|row| match row {
                Record::Control(Control::Posted(post)) => Some((&post.sender, post.text.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(posts, [(&Sender::Seed(SeedKind::Prompt), prompt)]);
        assert!(records.iter().any(|row| matches!(row,
            Record::Control(Control::Taken { posts }) if *posts == NonEmpty::one(seed))));
        assert!(records.iter().any(|row| matches!(row,
            Record::Transcript(Transcript::UserPrompt { voice: Voice::Human, text, .. }) if text == prompt)));
    }
}

#[test]
fn a_headless_root_that_never_replies_fails_with_a_null_result() {
    let root = frontend_root(no_reply_script(), true);
    let seed = stage(&root, "please work");
    let host = testkit::host(root);
    let shown = run_frontend(&host, seed, OutputFormat::Json);
    assert_eq!(
        shown.verdict,
        Err("ended without calling `reply`".to_owned())
    );
    let json: serde_json::Value = serde_json::from_str(&shown.out).unwrap();
    assert_eq!(json["is_error"], true);
    assert!(json["result"].is_null());
    assert_eq!(json["stop_reason"], "no_reply");
    assert_eq!(json["num_turns"], 4, "the first and three nudges");
    assert_eq!(host.end(), [] as [String; 0]);
}

/// A running worker does not hold the job open, so it must not hold the nudge back.
#[test]
fn a_headless_root_is_asked_to_reply_while_a_worker_runs() {
    let mut launch = TestLaunch {
        definition: testkit::dressed(|runtime| {
            runtime.install_builtins(testkit::WORKER_REGISTRY_TEST_BUILTINS);
        }),
        ..TestLaunch::new("system")
    };
    launch.policy.returns = true;
    let mut root = Agent::for_test_with(launch).unwrap();
    let spawn = ral_call("spawn", "let h = spawn 'work' { test-clear-block-forever }");
    let reply = ral_call("reply", "exarch-agents `reply 'done'");
    let script = Script::new()
        .then(Reply::tool_calls(vec![spawn]))
        .then(Reply::text("prose"))
        .then(Reply::tool_calls(vec![reply]));
    set_provider(&mut root, scripted("test-model", script));
    let seed = stage(&root, "please work");
    let host = testkit::host(root);
    let shown = run_frontend(&host, seed, OutputFormat::Text);
    assert_eq!((shown.verdict, shown.out.trim()), (Ok(()), "done"));
    assert_eq!(host.end(), [] as [String; 0]);
}

/// The run ends once the reply's batch is over, and waits for no helper.
#[test]
fn what_follows_a_headless_reply_in_its_batch_is_done_before_the_run_ends() {
    let mut launch = TestLaunch {
        definition: testkit::dressed(|runtime| {
            runtime.install_builtins(testkit::WORKER_REGISTRY_TEST_BUILTINS);
        }),
        ..TestLaunch::new("system")
    };
    launch.policy.returns = true;
    let mut root = Agent::for_test_with(launch).unwrap();
    let dir = testkit::tmp("headless-reply");
    let to = dir.path().join("written").display().to_string();
    let call = format!(
        "exarch-agents `reply 'x'; to-string done > {}",
        ral_core::syntax::quote_word(&to)
    );
    let script = Script::new().then(Reply::tool_calls(vec![ral_call("reply", &call)]));
    set_provider(&mut root, scripted("test-model", script));
    let mut child = marshalled_child(&root, "helper", "`inherit");
    let block = ral_call("block", "test-clear-block-forever");
    let blocked = Script::new().then(Reply::tool_calls(vec![block]));
    set_provider(&mut child, scripted("test-model", blocked));
    take_task(&mut child.mailbox);
    let helper = child.address().clone();
    launch_child(&mut root, child, None);
    helper.say("work").unwrap();
    let seed = stage(&root, "please work");
    let host = testkit::host(root);
    let shown = run_frontend(&host, seed, OutputFormat::Text);
    assert_eq!((shown.verdict, shown.out.trim()), (Ok(()), "x"));
    assert_eq!(std::fs::read_to_string(to).unwrap(), "done");
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn a_staged_root_that_converses_is_refused_reply_and_settles_without_a_status() {
    let root = frontend_root(reply_script("'unasked'").then(Reply::text("prose")), false);
    let _ = stage(&root, "please work");
    let address = root.address().clone();
    let host = testkit::host(root);
    // It is ready again only after it has settled.
    wait_settled(&host, 1);
    let commits = until_run(&host, |_, now| is_in(now, &address, AgentState::Ready));
    assert!(wrote(&commits, &address, |record| matches!(
        record,
        Record::Display(ViewEvent::HarnessCall {
            verb: crate::record::EnquiryAction::Reply,
            outcome: Err(_),
            ..
        })
    )));
    assert!(!wrote(&commits, &address, |record| {
        matches!(record, Record::Control(Control::Status { .. }))
    }));
    assert_eq!(host.end(), [] as [String; 0]);
}

/// The verdict on `root` while `interfere` plays the outside world.
fn verdict_on(
    root: Agent,
    interfere: impl FnOnce(AgentAddress) + Send + 'static,
) -> Result<(), String> {
    let seed = stage(&root, "please work");
    let address = root.address().clone();
    let host = testkit::host(root);
    let watchdog = watch(address.clone());
    let outside = std::thread::spawn(move || interfere(address));
    let shown = run_frontend(&host, seed, OutputFormat::Text);
    outside.join().unwrap();
    drop(watchdog);
    assert_eq!(host.end(), [] as [String; 0]);
    shown.verdict
}

#[test]
fn the_verdict_is_the_seeds_status_or_the_roots_end() {
    let refusal = || crate::provider::ProviderError::Api {
        model: "test-model".into(),
        cause: testkit::service_response(400, "request refused"),
    };
    let replies = frontend_root(reply_script("42"), true);
    assert_eq!(verdict_on(replies, |_| {}), Ok(()));
    let refused = frontend_root(Script::new().then(Reply::error(refusal())), true);
    assert_eq!(
        verdict_on(refused, |_| {}),
        Err(refusal().to_cause().to_string())
    );
    let stopped = verdict_on(blocking_root(), |root| {
        until(|| job(&root).is_some());
        assert_eq!(root.stop(job(&root).unwrap()).unwrap(), Some(Vec::new()));
        until(|| job(&root).is_none());
        assert!(root.is_live(), "a stop does not end the root's life");
    });
    assert_eq!(stopped, Err("the agent was stopped".to_owned()));
    let ended = verdict_on(blocking_root(), |root| {
        until(|| job(&root).is_some());
        root.run().exit_root(root.id(), Cause::Cancelled);
    });
    assert_eq!(ended, Err(Cause::Cancelled.to_string()));
}

#[test]
fn converse_carries_context_from_one_job_into_the_next() {
    let script = Script::new()
        .then(Reply::text("hello back"))
        .then(Reply::tool_calls(vec![ral_call("stamp", "echo hi")]))
        .then(Reply::text("and again"));
    let host = frontend_host(script, false);
    let root = root_of(&host);
    root.say("first message").unwrap();
    let first = wait_settled(&host, 1);
    assert!(!wrote(&first, &root, |record| {
        matches!(record, Record::Control(Control::Status { .. }))
    }));
    root.say("second message").unwrap();
    let second = wait_settled(&host, 2);
    assert!(wrote(&second, &root, |record| matches!(record,
            Record::Transcript(Transcript::ToolResult(result))
                if result.content.ends_with("TURN: 4"))));
    assert_eq!(host.end(), [] as [String; 0]);
}

/// A conversing root, which has opened a job and now waits on `helper`, given
/// no work yet.
fn waiting_on_helper(root: Script, helper: Arc<Provider>) -> (Host, AgentAddress, AgentAddress) {
    let mut root = frontend_root(root, false);
    let mut child = marshalled_child(&root, "helper", "`inherit");
    set_provider(&mut child, helper);
    take_task(&mut child.mailbox);
    let helper = child.address().clone();
    launch_child(&mut root, child, None);
    let host = testkit::host(root);
    let root = root_of(&host);
    root.say("please help").unwrap();
    until_run(&host, |commits, now| {
        let opened = |record: &Record| matches!(record, Record::Control(Control::JobOpened));
        wrote(commits, &root, opened) && is_in(now, &root, AgentState::WaitingOnAgents)
    });
    (host, root, helper)
}

fn replied(agent: &AgentAddress, value: i64) -> bool {
    let reply = Status::Replied(FOValue::Int { value });
    agent.inspect(|view| view.report() == Some(&reply)).unwrap()
}

#[test]
fn a_stop_settles_at_once_and_the_helpers_report_opens_another_job() {
    let script = Script::new()
        .then(Reply::text("waiting for help"))
        .then(Reply::text("thanks for the update"));
    let (host, root, helper) = waiting_on_helper(script, replying(&["$[42]"]));
    let stopped_job = job(&root).expect("the pending helper keeps the job open");
    assert_eq!(root.stop(stopped_job).unwrap(), Some(Vec::new()));
    assert!(helper.is_live(), "a stop cancels no helper life");
    helper.say("finish your task").unwrap();
    let commits = wait_settled(&host, 2);
    assert!(wrote(&commits, &root, |record| matches!(record,
        Record::Display(ViewEvent::SubagentDone { name, outcome: Status::Replied(()), .. })
            if name == "helper")));
    assert!(wrote(&commits, &root, |record| matches!(record,
        Record::Control(Control::JobSettled { job, stopped: true }) if *job == stopped_job)));
    assert!(wrote(&commits, &root, |record| matches!(record,
        Record::Control(Control::JobSettled { job, stopped: false }) if *job != stopped_job)));
    let opened = |record: &Record| matches!(record, Record::Control(Control::JobOpened));
    assert_eq!(count(&commits, root.id(), opened), 2);
    assert!(replied(&helper, 42));
    assert_eq!(root.stop(stopped_job).unwrap(), None, "a settled job");
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn a_stale_stop_leaves_the_next_jobs_queue_untouched() {
    let launch = TestLaunch::new("system");
    let mut root = Agent::for_test_with(launch).unwrap();
    let script = Script::new()
        .then(Reply::text("done"))
        .then(Reply::text("again"));
    set_provider(&mut root, scripted("test-model", script));
    let host = testkit::host(root);
    let root = root_of(&host);
    root.say("first").unwrap();
    let settled = wait_settled(&host, 1)
        .iter()
        .flat_map(Commit::values)
        .find_map(|record| match record {
            Record::Control(Control::JobSettled { job, .. }) => Some(*job),
            _ => None,
        })
        .expect("the first job settled");
    let bar = host.fleet().log.bar(root.id());
    root.say("next").unwrap();
    assert_eq!(root.stop(settled).unwrap(), None);
    assert_eq!(root.queued(), ["next"]);
    drop(bar);
    let next = wait_settled(&host, 2);
    assert!(wrote(&next, &root, |record| matches!(record,
        Record::Control(Control::JobSettled { job, stopped: false }) if job.get() > settled.get())));
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn a_reused_helper_keeps_its_thread() {
    let again = "exarch-agents `message [to: 'helper', text: 'again']";
    let mut script = Script::new()
        .then(Reply::text("waiting for help"))
        .then(Reply::text("thanks for the first reply"))
        .then(Reply::tool_calls(vec![ral_call("follow-up", again)]));
    for _ in 0..3 {
        script = script.then(Reply::text("thanks for the second reply"));
    }
    let (host, root, helper) = waiting_on_helper(script, replying(&["$[1]", "$[2]"]));
    helper.say("help").unwrap();
    wait_settled(&host, 1);
    assert!(replied(&helper, 1));
    root.say("follow up").unwrap();
    let commits = wait_settled(&host, 2);
    assert!(replied(&helper, 2));
    let states =
        (host.directory().live()).look(|state| state.agents.changed(&mut SentStates::default()));
    let born: Vec<_> = states.iter().map(|live| live.agent).collect();
    assert_eq!(born, [root.id(), helper.id()]);
    assert_eq!(helper.who().parent_id(), Some(root.id()));
    let results = count(&commits, helper.id(), |record| {
        matches!(record, Record::Transcript(Transcript::ToolResult(_)))
    });
    assert_eq!(results, 2, "the log holds both of its replies");
    assert_eq!(host.end(), [] as [String; 0]);
}
