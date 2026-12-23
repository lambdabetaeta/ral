use super::*;
use crate::agent::testkit::{launch_child, marshalled_child, replying, take_task};
use crate::agent::{Admission, TestLaunch};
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
fn wrote(signals: &[Signal], agent: &AgentAddress, wanted: impl Fn(&Record) -> bool) -> bool {
    let id = agent.id();
    signals.iter().any(|signal| has_fact(signal, id, &wanted))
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
fn watch(port: Port, root: AgentId) -> impl Drop {
    ral_core::process::arm_callback(WAIT, move || {
        let _ended = port.end(root);
    })
}

#[test]
fn headless_attends_the_hosts_exact_staged_prompt_in_both_formats() {
    use crate::host::{LaunchEngine, Stage};
    use crate::record::{SeedKind, Sender, Voice};

    let prompt = "  please work\n";
    for format in [OutputFormat::Text, OutputFormat::Json] {
        let launch = TestLaunch::new("system");
        let engine = LaunchEngine::Identity {
            scratch: launch.scratch.clone(),
            cwd: ral_core::host::cwd().unwrap(),
            grants: launch.grants,
            terminal: ral_core::io::terminal::TerminalState::default(),
        };
        let (host, staged) = Host::start(
            launch.policy,
            launch.system,
            engine,
            replying(&["[answer: 42]"]),
            ral_core::protocol::RecordedGrants::default(),
            Some(Stage::Prompt(prompt.into())),
        )
        .unwrap();
        let [(root, seed)] = staged[..] else {
            panic!("the host stages a single root seed");
        };
        let watchdog = watch(host.port(), root);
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
        let log = format!("Run log: {}/{}", host.run_dir(), record::RECORD);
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
        definitions: testkit::dressed(|runtime| {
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

#[test]
fn a_staged_root_that_converses_is_refused_reply_and_settles_without_a_status() {
    let root = frontend_root(reply_script("'unasked'").then(Reply::text("prose")), false);
    let _ = stage(&root, "please work");
    let address = root.address().clone();
    let host = testkit::host(root);
    let mut signals = wait_settled(&host);
    // It is ready again only after it has settled.
    signals.extend(receive_until(&host, |signal| {
        matches!(
            signal,
            Signal::Transient(_, Transient::State(AgentState::Ready))
        )
    }));
    assert!(wrote(&signals, &address, |record| matches!(
        record,
        Record::Display(Display::HarnessCall {
            verb: crate::record::EnquiryAction::Reply,
            failed: true,
            ..
        })
    )));
    assert!(!wrote(&signals, &address, |record| {
        matches!(record, Record::Control(Control::Status { .. }))
    }));
    assert_eq!(host.end(), [] as [String; 0]);
}

/// The verdict on `root`, whose feed first carries a channel fault, while
/// `interfere` plays the outside world.
fn verdict_after_fault(
    root: Agent,
    interfere: impl FnOnce(AgentAddress, Port) + Send + 'static,
) -> Result<(), String> {
    let id = root.id();
    let seed = stage(&root, "please work");
    let address = root.address().clone();
    let text = "earlier channel fault".into();
    root.fleet
        .log
        .publisher()
        .transient(id, Transient::Fault { text });
    let host = testkit::host(root);
    let port = host.port();
    let watchdog = watch(port.clone(), id);
    let outside = std::thread::spawn(move || interfere(address, port));
    let shown = run_frontend(&host, seed, OutputFormat::Text);
    outside.join().unwrap();
    drop(watchdog);
    assert_eq!(host.end(), [] as [String; 0]);
    shown.verdict
}

#[test]
fn the_verdict_is_the_seeds_status_or_the_roots_end_and_never_an_earlier_fault() {
    let refusal = || crate::provider::ProviderError::Api {
        model: "test-model".into(),
        cause: testkit::service_response(400, "request refused"),
    };
    let replies = frontend_root(reply_script("42"), true);
    assert_eq!(verdict_after_fault(replies, |_, _| {}), Ok(()));
    let refused = frontend_root(Script::new().then(Reply::error(refusal())), true);
    assert_eq!(
        verdict_after_fault(refused, |_, _| {}),
        Err(refusal().to_cause().describe())
    );
    let stopped = verdict_after_fault(blocking_root(), |root, _| {
        until(|| job(&root).is_some());
        assert_eq!(root.stop(job(&root).unwrap()).unwrap(), Some(Vec::new()));
        until(|| job(&root).is_none());
        assert!(root.is_live(), "a stop does not end the root's life");
    });
    assert_eq!(stopped, Err("the agent was stopped".to_owned()));
    let ended = verdict_after_fault(blocking_root(), |root, port| {
        until(|| job(&root).is_some());
        port.end(root.id()).unwrap();
    });
    assert_eq!(ended, Err(Cause::Cancelled.to_string()));
}

#[test]
fn converse_carries_context_from_one_job_into_the_next() {
    let read = r#"let material = exarch-transcript `read [turns: [1, 2]]
        let say = { |p| case $p [
          `text: { |[content: c]| echo "text=$c" }, `program: { |_| unit }, `result: { |_| unit },
          `reasoning: { |_| unit }, `binary: { |_| unit }, `custom: { |_| unit },
        ] }
        say $material[0][messages][0][parts][0]
        say $material[1][messages][0][parts][0]"#;
    let script = Script::new()
        .then(Reply::text("hello back"))
        .then(Reply::tool_calls(vec![ral_call("read-context", read)]))
        .then(Reply::text("and again"));
    let host = frontend_host(script, false);
    let root = root_of(&host);
    root.steer("first message".into(), None).unwrap();
    let first = wait_settled(&host);
    assert!(!wrote(&first, &root, |record| {
        matches!(record, Record::Control(Control::Status { .. }))
    }));
    root.steer("second message".into(), None).unwrap();
    let second = wait_settled(&host);
    assert!(wrote(&second, &root, |record| matches!(record,
            Record::Transcript(Transcript::ToolResult(result))
                if result.content.contains("text=first message\ntext=hello back"))));
    assert_eq!(host.end(), [] as [String; 0]);
}

/// A conversing root, which has opened a job and now waits on `helper`, given
/// no work yet; and what the feed has carried.
fn waiting_on_helper(
    root: Script,
    helper: Arc<Provider>,
) -> (Host, AgentAddress, AgentAddress, Vec<Signal>) {
    let mut root = frontend_root(root, false);
    let mut child = marshalled_child(&root, "helper", "`inherit");
    set_provider(&mut child, helper);
    take_task(&mut child.mailbox);
    let helper = child.address().clone();
    launch_child(&mut root, child, None);
    let host = testkit::host(root);
    let root = root_of(&host);
    root.steer("please help".into(), None).unwrap();
    let mut opened = false;
    let signals = receive_until(&host, |signal| {
        opened |= has_fact(signal, root.id(), |record| {
            matches!(record, Record::Control(Control::JobOpened))
        });
        opened
            && matches!(signal, Signal::Transient(id, Transient::State(AgentState::WaitingOnAgents))
                if *id == root.id())
    });
    (host, root, helper, signals)
}

fn replied(agent: &AgentAddress, value: i64) -> bool {
    let reply = Status::Replied(FOValue::Int { value });
    agent.inspect(|view| view.report() == Some(&reply)).unwrap()
}

#[test]
fn stop_keeps_helpers_working_and_their_report_in_the_same_job() {
    let script = Script::new()
        .then(Reply::text("waiting for help"))
        .then(Reply::text("thanks for the update"));
    let (host, root, helper, mut signals) = waiting_on_helper(script, replying(&["42"]));
    let stopped_job = job(&root).expect("the pending helper keeps the job open");
    assert_eq!(root.stop(stopped_job).unwrap(), Some(Vec::new()));
    assert!(helper.is_live(), "a stop cancels no helper life");
    helper.steer("finish your task".into(), None).unwrap();
    signals.extend(wait_settled(&host));
    assert!(wrote(&signals, &root, |record| matches!(record,
        Record::Display(Display::SubagentDone { name, outcome: Status::Replied(()), .. })
            if name == "helper")));
    assert!(wrote(&signals, &root, |record| matches!(record,
        Record::Control(Control::JobSettled { job, stopped: true }) if *job == stopped_job)));
    let opened = |record: &Record| matches!(record, Record::Control(Control::JobOpened));
    let openings = signals.iter().filter(|s| has_fact(s, root.id(), opened));
    assert_eq!(openings.count(), 1);
    assert!(replied(&helper, 42));
    assert_eq!(root.stop(stopped_job).unwrap(), None, "a settled job");
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn a_stale_stop_leaves_the_next_jobs_queue_untouched() {
    let mut launch = TestLaunch::new("system");
    launch.policy.admission = Admission::Gated;
    let mut root = Agent::for_test_with(launch).unwrap();
    let script = Script::new()
        .then(Reply::text("done"))
        .then(Reply::text("again"));
    set_provider(&mut root, scripted("test-model", script));
    let host = testkit::host(root);
    let root = root_of(&host);
    root.steer("first".into(), None).unwrap();
    assert!(root.release());
    let first = wait_settled(&host);
    let settled = first
        .iter()
        .filter_map(|signal| match signal {
            Signal::Commit(commits) => Some(commits.iter()),
            _ => None,
        })
        .flatten()
        .flat_map(Commit::values)
        .find_map(|record| match record {
            Record::Control(Control::JobSettled { job, .. }) => Some(*job),
            _ => None,
        })
        .expect("the first job settled");
    root.steer("next".into(), None).unwrap();
    assert_eq!(root.stop(settled).unwrap(), None);
    assert_eq!(root.queued(), ["next"]);
    assert!(root.release());
    let next = wait_settled(&host);
    assert!(wrote(&next, &root, |record| matches!(record,
        Record::Control(Control::JobSettled { job, stopped: false }) if job.get() > settled.get())));
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn a_reused_helper_keeps_its_thread_and_live_feed() {
    let again = "exarch-agents `message [to: 'helper', text: 'again']";
    let mut script = Script::new()
        .then(Reply::text("waiting for help"))
        .then(Reply::text("thanks for the first reply"))
        .then(Reply::tool_calls(vec![ral_call("follow-up", again)]));
    for _ in 0..3 {
        script = script.then(Reply::text("thanks for the second reply"));
    }
    let (host, root, helper, mut signals) = waiting_on_helper(script, replying(&["1", "2"]));
    helper.steer("help".into(), None).unwrap();
    signals.extend(wait_settled(&host));
    assert!(replied(&helper, 1));
    root.steer("follow up".into(), None).unwrap();
    signals.extend(wait_settled(&host));
    assert!(replied(&helper, 2));
    signals.extend(host.feed().drain_pending());
    assert!(matches!(signals.first(), Some(Signal::Born(id, _)) if *id == root.id()));
    let births: Vec<_> = signals
        .iter()
        .filter_map(|signal| match signal {
            Signal::Born(id, born) => Some((*id, born.parent)),
            _ => None,
        })
        .collect();
    assert_eq!(births, [(root.id(), None), (helper.id(), Some(root.id()))]);
    let results = signals.iter().filter(|signal| {
        has_fact(signal, helper.id(), |record| {
            matches!(record, Record::Transcript(Transcript::ToolResult(_)))
        })
    });
    assert_eq!(results.count(), 2, "the feed carries both of its replies");
    assert_eq!(host.end(), [] as [String; 0]);
}
