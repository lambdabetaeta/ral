use super::*;
use crate::agent::{Admission, TestLaunch};
use crate::bus::AgentAddress;
use crate::record::AgentState;

fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "agent did not reach the expected state"
        );
        std::thread::yield_now();
    }
}

fn blocking_root() -> Agent {
    let mut root = testkit::dressed_trunk(|runtime| {
        runtime.install_builtins(testkit::WORKER_REGISTRY_TEST_BUILTINS);
    });
    set_provider(
        &mut root,
        scripted(
            "test-model",
            Script::new().then(Reply::tool_calls(vec![ral_call(
                "block",
                "test-clear-block-forever",
            )])),
        ),
    );
    root
}

#[test]
fn headless_attends_the_hosts_exact_staged_prompt_in_both_formats() {
    use crate::host::{LaunchEngine, Stage};
    use crate::record::{SeedKind, Sender, Voice};

    let prompt = "  please work\n";
    for format in [OutputFormat::Text, OutputFormat::Json] {
        let launch = TestLaunch::new("system");
        let cwd = ral_core::host::cwd().unwrap();
        let engine = LaunchEngine::Identity {
            scratch: launch.scratch.clone(),
            cwd: cwd.clone(),
            grants: launch.grants,
            terminal: ral_core::io::terminal::TerminalState::default(),
        };
        let provider = scripted("test-model", reply_script("[answer: 42]"));
        let (host, staged) = Host::start(
            launch.policy,
            launch.system,
            engine,
            provider.clone(),
            ral_core::protocol::RecordedGrants::default(),
            Some(Stage::Prompt(prompt.into())),
        )
        .unwrap();
        let [(root, seed)] = staged[..] else {
            panic!("the host stages a single root seed");
        };
        let port = host.port();
        let watchdog = ral_core::process::arm_callback(WAIT, {
            let port = port.clone();
            move || {
                let _ended = port.end(root);
            }
        });
        let (mut out, mut err) = (Vec::new(), Vec::new());
        Headless::new(root, &mut out, &mut err)
            .run(
                &port,
                host.feed(),
                &SessionInfo {
                    system_size: 0,
                    system_files: &[],
                    profile: "dangerous",
                    extend: None,
                    restrict_files: &[],
                    cwd: &cwd,
                },
                &provider,
                host.run_dir(),
                seed,
                format,
            )
            .expect("a deliberate reply to the exact seed is certified");
        drop(watchdog);
        let out = String::from_utf8(out).unwrap();
        match format {
            OutputFormat::Text => assert!(out.contains("answer") && out.contains("42"), "{out}"),
            OutputFormat::Json => {
                let json: serde_json::Value = serde_json::from_str(&out).unwrap();
                assert_eq!(json["result"], serde_json::json!({"answer": 42}));
                assert_eq!(json["is_error"], false);
            }
        }
        let expected_log = format!("Run log: {}/{}", host.run_dir(), record::RECORD);
        assert!(
            String::from_utf8(err)
                .unwrap()
                .lines()
                .any(|line| line == expected_log)
        );
        let log = host.run_dir().path().join(record::RECORD);
        assert_eq!(host.end(), [] as [String; 0]);
        let records = record::read_records(&log).unwrap();
        let posts: Vec<_> = records
            .iter()
            .filter_map(|row| match row {
                Record::Control(Control::Posted(post))
                    if matches!(post.sender, Sender::Seed(_) | Sender::Human { .. }) =>
                {
                    Some((&post.sender, post.text.as_str()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(posts, [(&Sender::Seed(SeedKind::Prompt), prompt)]);
        assert!(records.iter().any(|row| matches!(row,
            Record::Control(Control::Taken { posts }) if posts.first == seed && posts.rest.is_empty())));
        assert!(records.iter().any(|row| matches!(row,
            Record::Transcript(Transcript::UserPrompt { voice: Voice::Human, text, .. }) if text == prompt)));
    }
}

#[test]
fn headless_no_reply_runs_through_the_host_feed_in_both_formats() {
    for format in [OutputFormat::Text, OutputFormat::Json] {
        let root = frontend_root(no_reply_script(), true);
        let seed = stage(&root, "please work");
        let root_handle = root.address().clone();
        let host = testkit::host(root);
        assert_eq!(
            run_frontend(&host, seed, format),
            Err("ended without calling `reply`".into())
        );
        assert!(
            root_handle
                .inspect(|view| view.report() == Some(&Status::Failed(Cause::NoReply)))
                .expect("the cell is available")
        );
        assert_eq!(host.end(), [] as [String; 0]);
    }
}

#[test]
fn headless_stopped_runs_through_the_host_feed_in_both_formats() {
    for format in [OutputFormat::Text, OutputFormat::Json] {
        let root = blocking_root();
        let seed = stage(&root, "please work");
        let root_handle = root.address().clone();
        let host = testkit::host(root);
        let handle = root_handle.clone();
        let watchdog = ral_core::process::arm_callback(WAIT, {
            let (port, id) = (host.port(), handle.id());
            move || {
                let _ended = port.end(id);
            }
        });
        let stopper = std::thread::spawn(move || {
            until(|| {
                handle
                    .inspect(|view| view.mail().job())
                    .expect("the cell is available")
                    .is_some()
            });
            let job = handle
                .inspect(|view| view.mail().job())
                .expect("the cell is available")
                .expect("the blocking exchange stays open");
            assert_eq!(handle.stop(job).unwrap(), Some(Vec::new()));
        });
        assert_eq!(
            run_frontend(&host, seed, format),
            Err("the agent was stopped".into())
        );
        stopper.join().unwrap();
        drop(watchdog);
        assert!(
            root_handle
                .inspect(|view| view.report() == Some(&Status::Stopped))
                .expect("the cell is available")
        );
        assert!(root_handle.is_live(), "Stop does not end the root's life");
        assert_eq!(host.end(), [] as [String; 0]);
    }
}

/// Drive the frontend over `root` after a recorded channel fault, while
/// `interfere` plays the outside world; the verdict it returns.
fn verdict_after_fault(
    root: Agent,
    fault: Option<&str>,
    interfere: impl FnOnce(AgentAddress, Port) + Send + 'static,
) -> Result<(), String> {
    let publisher = root.fleet.bus.clone();
    let id = root.id();
    let seed = stage(&root, "please work");
    let root_handle = root.address().clone();
    if let Some(text) = fault {
        publisher.transient(id, Transient::Fault { text: text.into() });
    }
    let host = testkit::host(root);
    let port = host.port();
    let watchdog = ral_core::process::arm_callback(WAIT, {
        let port = port.clone();
        move || {
            let _ended = port.end(id);
        }
    });
    let outside = std::thread::spawn(move || interfere(root_handle, port));
    let verdict = run_frontend(&host, seed, OutputFormat::Json);
    outside.join().unwrap();
    drop(watchdog);
    assert_eq!(host.end(), [] as [String; 0]);
    verdict
}

#[test]
fn a_nonterminal_fault_does_not_replace_the_seed_status_or_terminal_cause() {
    let fault = Some("earlier channel fault");
    let refused = Script::new().then(Reply::error(crate::provider::ProviderError::Api {
        model: "test-model".into(),
        cause: crate::agent::testkit::service_response(400, "request refused"),
    }));
    assert_eq!(
        verdict_after_fault(frontend_root(reply_script("42"), true), fault, |_, _| {}),
        Ok(())
    );
    assert_eq!(
        verdict_after_fault(frontend_root(refused, true), fault, |_, _| {}),
        Err(Cause::Provider(
            crate::provider::ProviderError::Api {
                model: "test-model".into(),
                cause: crate::agent::testkit::service_response(400, "request refused")
            }
            .failure()
        )
        .describe())
    );
    assert_eq!(
        verdict_after_fault(blocking_root(), fault, |handle, _| {
            until(|| {
                handle
                    .inspect(|view| view.mail().job())
                    .expect("the cell is available")
                    .is_some()
            });
            assert!(handle.stop_current());
        }),
        Err("the agent was stopped".to_string())
    );
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = true;
    launch.policy.admission = Admission::Gated;
    let gated = Agent::for_test_with(launch).unwrap();
    assert_eq!(
        verdict_after_fault(gated, fault, |handle, port| port.end(handle.id()).unwrap()),
        Err(Cause::Cancelled.to_string())
    );
}

#[test]
fn converse_carries_context_from_one_job_into_the_next() {
    let host = frontend_host(
        Script::new()
            .then(Reply::text("hello back"))
            .then(Reply::tool_calls(vec![ral_call(
                "read-context",
                r#"let material = exarch-transcript `read [turns: [1, 2]]
                   let say-part = { |p| case $p [
                     `text: { |[content: c]| echo "text=$c" },
                     `program: { |_| echo "part=program" },
                     `result: { |_| echo "part=result" },
                     `reasoning: { |_| echo "part=reasoning" },
                     `binary: { |_| echo "part=binary" },
                     `custom: { |_| echo "part=custom" },
                   ] }
                   say-part $material[0][messages][0][parts][0]
                   say-part $material[1][messages][0][parts][0]"#,
            )]))
            .then(Reply::text("and again")),
        false,
    );
    let root_handle = host
        .fleet()
        .registry
        .get(host.children()[0])
        .expect("a live root");
    root_handle.steer("first message".into(), None).unwrap();
    let first = wait_settled(&host);
    assert!(
        root_handle
            .inspect(|view| view.report().is_none())
            .expect("the cell is available")
    );
    assert!(root_handle.is_live());
    assert!(!first.iter().any(|signal| {
        has_fact(signal, root_handle.id(), |record| {
            matches!(record, Record::Control(Control::Status { .. }))
        })
    }));
    root_handle.steer("second message".into(), None).unwrap();
    let second = wait_settled(&host);
    let context = second
        .iter()
        .filter_map(|signal| match signal {
            Signal::Commit(commits) => Some(commits.iter()),
            _ => None,
        })
        .flatten()
        .filter(|commit| commit.agent() == root_handle.id())
        .flat_map(Commit::records)
        .filter_map(|rec| match rec.value() {
            Record::Transcript(Transcript::ToolResult(result)) => Some(result.content.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(context.contains("text=first message"), "{context}");
    assert!(context.contains("text=hello back"), "{context}");
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn ordinary_failed_conversation_remains_usable_for_the_next_job() {
    let host = frontend_host(
        Script::new()
            .then(Reply::error(crate::provider::ProviderError::Api {
                model: "test-model".into(),
                cause: crate::agent::testkit::service_response(400, "request refused"),
            }))
            .then(Reply::text("next job succeeds")),
        false,
    );
    let root_handle = host
        .fleet()
        .registry
        .get(host.children()[0])
        .expect("a live root");
    root_handle.steer("first".into(), None).unwrap();
    wait_settled(&host);
    assert!(root_handle.is_live());
    root_handle.steer("next".into(), None).unwrap();
    let next = wait_settled(&host);
    assert!(next.iter().any(|signal| {
        has_fact(signal, root_handle.id(), |record| {
            matches!(record, Record::Display(Display::Answer { text }) if text == "next job succeeds")
        })
    }));
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn an_ended_root_does_not_resubmit_the_headless_prompt() {
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = true;
    launch.policy.admission = Admission::Gated;
    let root = Agent::for_test_with(launch).unwrap();
    let id = root.id();
    let seed = stage(&root, "please work");
    let host = testkit::host(root);
    host.port().end(id).unwrap();
    assert_eq!(
        run_frontend(&host, seed, OutputFormat::Text),
        Err(Cause::Cancelled.to_string())
    );
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn a_helper_without_a_reply_reports_failure_before_the_parent_settles() {
    let mut root = frontend_root(
        Script::new()
            .then(Reply::text("waiting for help"))
            .then(Reply::text("thanks for the update")),
        false,
    );
    let mut child = testkit::marshalled_child(&root, "flaky", "`inherit");
    set_provider(&mut child, scripted("test-model", no_reply_script()));
    testkit::take_task(&mut child.mailbox);
    let helper = child.address().clone();
    testkit::launch_child(&mut root, child, None);
    let host = testkit::host(root);
    let root_handle = host
        .fleet()
        .registry
        .get(host.children()[0])
        .expect("a live root");
    let root_id = root_handle.id();
    root_handle.steer("please help".into(), None).unwrap();
    let mut job_opened = false;
    receive_until(&host, |signal| {
        job_opened |= has_fact(signal, root_id, |record| {
            matches!(record, Record::Control(Control::JobOpened))
        });
        job_opened
            && matches!(signal, Signal::Transient(id, Transient::State(AgentState::WaitingOnAgents))
            if *id == root_id)
    });
    helper.steer("go".into(), None).unwrap();
    let signals = wait_settled(&host);
    assert!(signals.iter().any(|signal| {
        has_fact(signal, root_id, |record| {
            matches!(record, Record::Display(Display::SubagentDone {
                name, outcome: Status::Failed(Cause::NoReply), ..
            }) if name == "flaky")
        })
    }));
    assert!(
        helper.is_live(),
        "an answered helper rests rather than ending"
    );
    assert_eq!(host.end(), [] as [String; 0]);
    assert!(!helper.is_live());
}

#[test]
fn stop_keeps_helpers_working_and_their_report_in_the_same_job() {
    let mut root = frontend_root(
        Script::new()
            .then(Reply::text("waiting for help"))
            .then(Reply::text("thanks for the update")),
        false,
    );
    let mut child = testkit::marshalled_child(&root, "helper", "`inherit");
    set_provider(&mut child, scripted("test-model", reply_script("42")));
    testkit::take_task(&mut child.mailbox);
    let helper = child.address().clone();
    testkit::launch_child(&mut root, child, None);
    let host = testkit::host(root);
    let root_handle = host
        .fleet()
        .registry
        .get(host.children()[0])
        .expect("a live root");
    let root = root_handle;
    root.steer("please help".into(), None).unwrap();
    let mut job_opened = false;
    let opened = receive_until(&host, |signal| {
        job_opened |= has_fact(signal, root.id(), |record| {
            matches!(record, Record::Control(Control::JobOpened))
        });
        job_opened
            && matches!(signal, Signal::Transient(id, Transient::State(AgentState::WaitingOnAgents))
            if *id == root.id())
    });
    let job = root
        .inspect(|view| view.mail().job())
        .expect("the cell is available")
        .expect("pending helper keeps the job open");
    assert_eq!(root.stop(job).unwrap(), Some(Vec::new()));
    assert!(helper.is_live(), "Stop cancels no helper life");
    helper.steer("finish your task".into(), None).unwrap();
    let tail = wait_settled(&host);
    assert!(tail.iter().any(|signal| {
        has_fact(signal, root.id(), |record| {
            matches!(record, Record::Display(Display::SubagentDone {
                name, outcome: Status::Replied(()), ..
            }) if name == "helper")
        })
    }));
    assert!(tail.iter().any(|signal| {
        has_fact(signal, root.id(), |record| {
            matches!(record, Record::Control(Control::JobSettled { job: settled, stopped: true })
                if *settled == job)
        })
    }));
    assert_eq!(
        opened
            .iter()
            .chain(&tail)
            .filter(|signal| {
                has_fact(signal, root.id(), |record| {
                    matches!(record, Record::Control(Control::JobOpened))
                })
            })
            .count(),
        1
    );
    assert!(
        helper
            .inspect(|view| view.report() == Some(&Status::Replied(FOValue::Int { value: 42 })))
            .expect("the cell is available")
    );
    assert_eq!(
        root.stop(job).unwrap(),
        None,
        "a settled job cannot be stopped again"
    );
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn host_end_joins_other_roots_and_helpers_without_certifying_closes() {
    let mut root = frontend_root(Script::new(), false);
    let child = testkit::marshalled_child(&root, "helper", "`inherit");
    let fleet = root.fleet.clone();
    let root_handle = root.address().clone();
    let child = testkit::launch_child(&mut root, child, None);
    let host = testkit::host(root);
    host.port()
        .command(
            root_handle.id(),
            crate::port::Command::Read(crate::port::Read::Hatch {
                memory: crate::record::Memory::Amnemon,
                name: Some("other-root".into()),
            }),
        )
        .unwrap();
    receive_until(
        &host,
        |signal| matches!(signal, Signal::Born(_, born) if born.name == "other-root"),
    );
    let handles = [
        root_handle,
        fleet.registry.resolve("other-root").unwrap(),
        child,
    ];
    assert_eq!(host.end(), [] as [String; 0]);
    assert!(handles.iter().all(|handle| !handle.is_live()));
    assert!(
        !fleet.registry.is_empty(),
        "a cut does not certify the agents' closes"
    );
    for handle in handles {
        assert!(handle.steer("too late".into(), None).is_err());
    }
}

#[test]
fn a_stale_stop_leaves_the_next_jobs_queue_untouched() {
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = false;
    launch.policy.admission = Admission::Gated;
    let mut root = Agent::for_test_with(launch).unwrap();
    set_provider(
        &mut root,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::text("done"))
                .then(Reply::text("again")),
        ),
    );
    let host = testkit::host(root);
    let root_handle = host
        .fleet()
        .registry
        .get(host.children()[0])
        .expect("a live root");
    let handle = root_handle;
    handle.steer("first".into(), None).unwrap();
    assert!(handle.release());
    let first = wait_settled(&host);
    assert!(
        handle
            .inspect(|view| view.report().is_none())
            .expect("the cell is available"),
        "a conversing root returns no report"
    );
    let job = first
        .iter()
        .filter_map(|signal| match signal {
            Signal::Commit(commits) => commits
                .iter()
                .find(|commit| commit.agent() == handle.id())
                .map(Commit::records),
            _ => None,
        })
        .flatten()
        .find_map(|record| match record.value() {
            Record::Control(Control::JobSettled { job, .. }) => Some(*job),
            _ => None,
        })
        .expect("the first job settled");
    handle.steer("next".into(), None).unwrap();
    assert_eq!(handle.stop(job).unwrap(), None);
    assert_eq!(handle.queued(), ["next"]);
    assert!(handle.release());
    let next = wait_settled(&host);
    assert!(next.iter().any(|signal| has_fact(signal, handle.id(), |record| matches!(record,
        Record::Control(Control::JobSettled { job: next, stopped: false }) if next.get() > job.get()
    ))));
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn a_reused_helper_keeps_its_thread_and_live_feed() {
    let mut parent_script = Script::new()
        .then(Reply::text("waiting for help"))
        .then(Reply::text("thanks for the first reply"))
        .then(Reply::tool_calls(vec![ral_call(
            "follow-up",
            "exarch-agents `message [to: 'helper', text: 'again']",
        )]));
    for _ in 0..3 {
        parent_script = parent_script.then(Reply::text("thanks for the second reply"));
    }
    let mut root = frontend_root(parent_script, false);
    let mut child = testkit::marshalled_child(&root, "helper", "`inherit");
    set_provider(
        &mut child,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::tool_calls(vec![ral_call(
                    "first",
                    "exarch-agents `reply 1",
                )]))
                .then(Reply::tool_calls(vec![ral_call(
                    "again",
                    "exarch-agents `reply 2",
                )])),
        ),
    );
    testkit::take_task(&mut child.mailbox);
    let helper = child.address().clone();
    testkit::launch_child(&mut root, child, None);
    let host = testkit::host(root);
    let root_handle = host
        .fleet()
        .registry
        .get(host.children()[0])
        .expect("a live root");
    let root_id = root_handle.id();
    root_handle.steer("first".into(), None).unwrap();
    let mut job_opened = false;
    let mut signals = receive_until(&host, |signal| {
        job_opened |= has_fact(signal, root_id, |record| {
            matches!(record, Record::Control(Control::JobOpened))
        });
        job_opened
            && matches!(signal,
                Signal::Transient(id, Transient::State(AgentState::WaitingOnAgents)) if *id == root_id
            )
    });
    helper.steer("help".into(), None).unwrap();
    signals.extend(wait_settled(&host));
    assert!(
        helper
            .inspect(|view| view.report() == Some(&Status::Replied(FOValue::Int { value: 1 })))
            .expect("the cell is available")
    );
    root_handle.steer("follow up".into(), None).unwrap();
    signals.extend(wait_settled(&host));
    assert!(
        helper
            .inspect(|view| view.report() == Some(&Status::Replied(FOValue::Int { value: 2 })))
            .expect("the cell is available")
    );
    assert!(helper.is_live());
    signals.extend(host.feed().drain_pending());
    assert!(matches!(signals.first(), Some(Signal::Born(id, _)) if *id == root_id));
    let births: Vec<_> = signals
        .iter()
        .filter_map(|signal| match signal {
            Signal::Born(id, born) => Some((*id, born.parent)),
            _ => None,
        })
        .collect();
    assert_eq!(births, [(root_id, None), (helper.id(), Some(root_id))]);
    for call in ["first", "again"] {
        assert!(
            signals
                .iter()
                .any(|signal| has_fact(signal, helper.id(), |record| {
                    matches!(
                        record,
                        Record::Transcript(Transcript::ToolResult(result)) if result.id == call
                    )
                })),
            "the fleet feed carries the helper's result for {call}"
        );
    }
    assert!(
        signals
            .iter()
            .any(|signal| has_fact(signal, helper.id(), |record| {
                matches!(record, Record::Forensic(Forensic::UsageDelta { .. }))
            }))
    );
    assert_eq!(host.end(), [] as [String; 0]);
}
