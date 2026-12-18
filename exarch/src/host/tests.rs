mod resume;

use super::*;
use crate::agent::nursery::{Joined, Teardown};
use crate::agent::testkit::human_child;
use crate::agent::testkit::{self, ral_call, scripted, set_provider, trunk};
use crate::agent::{Admission, TestLaunch};
use crate::bus::Input;
use crate::bus::{Command, Read, Rewrite, Signal, WORKER_PANIC_PREFIX};
use crate::provider::scripted::{Reply, Script};
use crate::record::{ChildStatus, Forensic, Memory, Record, Transcript, Voice};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(10);

fn initial_children() -> Vec<(Agent, Option<Resumed>)> {
    let first = trunk(false);
    let second = human_child(&first, Memory::Amnemon, Some("second".into()))
        .expect("another root in the same fleet");
    vec![(first, None), (second, None)]
}

#[test]
fn dropping_a_host_joins_every_root_without_end() {
    let roots = initial_children();
    let fleet = roots[0].0.fleet.clone();
    let engines: Vec<_> = roots
        .iter()
        .map(|(root, _)| Arc::downgrade(root.engine().identity()))
        .collect();
    let host = Host::adopt(roots).expect("launch both roots");
    let handles: Vec<_> = host
        .children()
        .iter()
        .map(|id| fleet.registry.get(*id).expect("a live root"))
        .collect();

    drop(host);

    assert!(handles.iter().all(|handle| !handle.is_live()));
    assert!(
        fleet.registry.is_empty(),
        "drop waits for every name to leave"
    );
    assert_eq!(Arc::strong_count(&fleet), 1);
    assert!(engines.iter().all(|engine| engine.upgrade().is_none()));
    assert!(fleet.join_children().is_empty(), "drop consumes every join");
}

fn open_unnamed(host: &Host, expected_name: &str) -> AgentHandle {
    let main = host.children()[0];
    host.port()
        .command(
            main,
            Command::Read(Read::Hatch {
                memory: Memory::Amnemon,
                name: None,
            }),
        )
        .unwrap();
    let deadline = Instant::now() + WAIT;
    let mut child = None;
    loop {
        match host
            .feed()
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the unnamed child is adopted and acknowledged")
        {
            Signal::Born(id, born) if born.name == expected_name => {
                assert!(born.parent.is_none());
                child = Some(id);
            }
            Signal::Commit(id, commit) if id == main => {
                if let Some(child) = child
                    && commit.records().iter().any(|record| {
                        matches!(record.value(),
                        Record::Forensic(Forensic::SystemNote { text })
                            if *text == format!("session {expected_name} opened (agent {child})"))
                    })
                {
                    return host.fleet().registry.get(child).unwrap();
                }
            }
            _ => {}
        }
    }
}

#[test]
fn unnamed_children_are_adopted_in_order_and_end_joins_all_three() {
    let host = Host::adopt(vec![(trunk(false), None)]).unwrap();
    let fleet = host.fleet().clone();
    let main = fleet.registry.get(host.children()[0]).unwrap();
    assert_eq!(main.0.name, "main");
    let first = open_unnamed(&host, "agent-1");
    assert_eq!(host.children(), [main.id(), first.id()]);
    let second = open_unnamed(&host, "agent-2");
    let children = [main.id(), first.id(), second.id()];
    assert_eq!(host.children(), children);

    host.port()
        .command(first.id(), Command::Rewrite(Rewrite::Close))
        .unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        if matches!(host.feed()
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the first unnamed child ends"),
            Signal::Transient(id, crate::record::Transient::Died { .. }) if id == first.id())
        {
            break;
        }
    }
    assert!(!first.is_live());
    assert_eq!(host.children(), children, "ended children remain adopted");

    let failures = host.end();

    assert!(failures.is_empty(), "{failures:?}");
    assert!([main, first, second].iter().all(|handle| !handle.is_live()));
    assert!(fleet.registry.is_empty());
    assert_eq!(Arc::strong_count(&fleet), 1);
    assert!(fleet.join_children().is_empty(), "end consumes every join");
}

#[test]
fn an_unnamed_human_child_skips_a_live_helpers_name() {
    let mut main = trunk(false);
    let child = main.fresh_child_named("agent-1").unwrap();
    let (emit, _feed) = crate::bus::dummy_emitter();
    let helper = testkit::launch_child(&mut main, child, None, &emit);
    let host = Host::adopt(vec![(main, None)]).unwrap();
    assert!(helper.is_live());
    let child = open_unnamed(&host, "agent-2");
    assert_eq!(host.children(), [host.children()[0], child.id()]);
    assert!(helper.is_live());
    assert_eq!(host.end(), [] as [String; 0]);
    assert!(!helper.is_live());
}

#[test]
fn end_preserves_join_failures() {
    let fleet = Fleet::for_test();
    let bus = FleetBus::session();
    let (release, gate) = mpsc::channel();
    let owner = testkit::test_agent(&fleet, testkit::TestAgentSpec::new("retained")).unwrap();
    fleet.adopt(
        (*owner).clone(),
        Joined::new(std::thread::spawn(move || {
            drop(owner);
            gate.recv_timeout(WAIT)
                .expect("release the retained root thread");
            Teardown {
                failures: vec!["uncertified teardown".into()],
            }
        })),
    );
    let host = Host {
        bus,
        signals: None,
        fleet: fleet.clone(),
    };

    release.send(()).expect("release the retained root thread");
    assert_eq!(host.end(), ["uncertified teardown"]);
    assert_eq!(Arc::strong_count(&fleet), 1);
    assert!(fleet.registry.is_empty());
}

#[test]
fn a_job_settles_on_the_feed_while_a_sender_is_retained() {
    let mut root = trunk(false);
    set_provider(
        &mut root,
        scripted("test-model", Script::new().then(Reply::text("done"))),
    );
    let host = Host::adopt(vec![(root, None)]).expect("launch root");
    let _sender = host.bus.emitter(host.children()[0]);
    host.port()
        .submit(host.children()[0], "go".into(), None)
        .unwrap();
    let records = until_settled(&host);
    assert!(records.iter().any(|record| matches!(
        record,
        Record::Display(crate::record::Display::Answer { text, .. }) if text == "done"
    )));
    assert!(
        host.port().is_live(host.children()[0]),
        "settlement does not end the host"
    );
    assert_eq!(host.end(), Vec::<String>::new());
}

#[test]
fn a_recovered_provider_panic_reaches_the_feed_as_a_forensic_error() {
    let mut root = trunk(false);
    set_provider(
        &mut root,
        scripted("test-model", Script::new().then(Reply::panicking())),
    );
    let host = Host::adopt(vec![(root, None)]).expect("launch root");
    host.port()
        .submit(host.children()[0], "go".into(), None)
        .unwrap();
    let records = until_settled(&host);
    assert!(
        records.iter().any(|record| matches!(
            record,
            Record::Forensic(Forensic::Error { text })
                if text.starts_with(WORKER_PANIC_PREFIX) && text.contains("scripted host panic")
        )),
        "the recovered panic must remain visible: {records:?}"
    );
    assert!(
        host.end().is_empty(),
        "a recovered exchange panic is not a join failure"
    );
}

fn until_settled(host: &Host) -> Vec<Record> {
    let deadline = Instant::now() + WAIT;
    let mut records = Vec::new();
    loop {
        let signal = host
            .feed()
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the root settles its job without disconnecting the bus");
        if let Signal::Commit(_, commit) = signal {
            let settled = commit.records().iter().any(|record| {
                matches!(
                    record.value(),
                    Record::Control(crate::record::Control::JobSettled { .. })
                )
            });
            records.extend(
                commit
                    .into_records()
                    .into_iter()
                    .map(crate::record::Recorded::into_value),
            );
            if settled {
                return records;
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn a_retained_port_does_not_retain_the_factory_after_end() {
    use crate::agent::Factory as _;
    use crate::test_helper::{FakeFactory, Guest};
    let factory = FakeFactory::new(Guest::Spawns);
    let (root, _scratch) = Agent::wire_for_test(
        crate::agent::TestLaunch {
            returns: false,
            fuel: 0,
            ..crate::agent::TestLaunch::new("system")
        },
        factory.engine().unwrap(),
        factory.clone(),
    );
    let weak_factory = Arc::downgrade(&factory);
    drop(factory);
    let host = testkit::host(root);
    let port = host.port();
    let root = host.children()[0];

    assert_eq!(host.end(), Vec::<String>::new());
    assert!(port.roster().is_empty());
    assert_eq!(port.queued(root), Err(crate::port::Ended(root)));
    assert!(
        weak_factory.upgrade().is_none(),
        "the retained port does not hold the launch's factory"
    );
}

#[test]
fn host_end_returns_a_final_session_end_recording_failure() {
    let root = trunk(false);
    let recorder = root.recorder();
    let host = Host::adopt(vec![(root, None)]).unwrap();
    recorder.fail_after(0);
    let failures = host.end();
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains("injected record write failure"));
}

fn job_opened(records: &[Record]) -> usize {
    records
        .iter()
        .filter(|record| matches!(record, Record::Control(crate::record::Control::JobOpened)))
        .count()
}

#[test]
fn a_scheduled_wakeup_opens_a_job_at_rest_through_the_host() {
    let mut root = Agent::for_test_with(TestLaunch {
        returns: false,
        allow_schedule: true,
        ..TestLaunch::new("system")
    })
    .unwrap();
    set_provider(
        &mut root,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::tool_calls(vec![ral_call(
                    "arm",
                    "exarch-schedules `add [trigger: `after '1s', label: 'soon', prompt: #'stir'#]",
                )]))
                .then(Reply::text("armed"))
                .then(Reply::text("awake")),
        ),
    );
    let host = testkit::host(root);
    host.port()
        .submit(host.children()[0], "arm a wakeup".into(), None)
        .unwrap();
    let first = until_settled(&host);
    assert_eq!(job_opened(&first), 1);

    let second = until_settled(&host);

    assert_eq!(
        job_opened(&second),
        1,
        "the wakeup at rest opens its own job"
    );
    assert!(second.iter().any(|record| matches!(record,
        Record::Transcript(Transcript::UserPrompt { voice: Voice::Wakeup, text, .. })
            if text.contains("stir")
    )));
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn clear_through_the_host_ends_helpers_drops_reports_and_keeps_human_text() {
    let mut root = Agent::for_test_with(TestLaunch {
        returns: false,
        admission: Admission::Gated,
        ..TestLaunch::new("system")
    })
    .unwrap();
    set_provider(
        &mut root,
        scripted("test-model", Script::new().then(Reply::text("ok"))),
    );
    let child = testkit::marshalled_child(&root, "helper", "`inherit");
    let (emit, _unused_feed) = crate::bus::dummy_emitter();
    let helper = testkit::launch_child(&mut root, child, None, &emit);
    root.handle()
        .steer("human before clear".into(), None)
        .unwrap();
    // Queued behind the Clear, ahead of the report: the gate holds the human text back.
    let _posted = root.handle().command(Command::Rewrite(Rewrite::Clear));
    root.mailbox
        .address()
        .post(Input::Child {
            id: helper.id(),
            name: "helper".into(),
            status: ChildStatus::Stopped,
            elapsed: Duration::ZERO,
        })
        .unwrap();
    let host = testkit::host(root);
    let root = host
        .fleet()
        .registry
        .get(host.children()[0])
        .expect("a live root");
    let id = root.id();
    let cleared = |signal: &Signal| {
        matches!(signal, Signal::Commit(agent, commit) if *agent == id
            && commit.records().iter().any(|record|
                matches!(record.value(), Record::Transcript(Transcript::Cleared))))
    };
    loop {
        let signal = host.feed().recv_timeout(WAIT).expect("the root clears");
        if cleared(&signal) {
            break;
        }
    }

    assert!(!helper.is_live());
    assert_eq!(root.queued(), ["human before clear"]);
    assert!(root.release());
    let records = until_settled(&host);
    let prompts: Vec<_> = records
        .iter()
        .filter_map(|record| match record {
            Record::Transcript(Transcript::UserPrompt { text, voice, .. }) => {
                Some((text.as_str(), *voice))
            }
            _ => None,
        })
        .collect();
    assert_eq!(prompts, [("human before clear", Voice::Human)]);
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn rebind_engine_preserves_transcript_enforces_new_grants_and_switches_cwd() {
    let scratch =
        Arc::new(crate::app::Scratch::for_test(crate::app::EXARCH, "rebind-grants").unwrap());
    let dir_a = scratch.test_sibling("dir-a").unwrap();
    let dir_b = scratch.test_sibling("dir-b").unwrap();
    let file_a = dir_a.path().join("a.txt");
    let file_b = dir_b.path().join("b.txt");
    std::fs::write(&file_a, "alpha").unwrap();
    std::fs::write(&file_b, "beta").unwrap();

    let (grants_a, cwd_a) = crate::policy::for_workspace(
        crate::policy::Base::Reasonable,
        &[(dir_a.path().to_path_buf(), false)],
        &scratch,
    )
    .unwrap();
    let (grants_b, cwd_b) = crate::policy::for_workspace(
        crate::policy::Base::Reasonable,
        &[(dir_b.path().to_path_buf(), false)],
        &scratch,
    )
    .unwrap();

    let run_dir = scratch.test_sibling("run").unwrap();
    let cfg = LaunchConfig {
        system: format!("system\n{}", crate::prompt::GRANT_PLACEHOLDER),
        run_dir,
        returns: false,
        admission: Admission::Free,
        helper_idle: crate::agent::fleet::HELPER_IDLE,
        max_tokens: None,
        tools: crate::provider::Toolset::offered(false),
        allow_schedule: false,
        resume_on_reset: false,
        disk_warn_bytes: None,
        fuel: 0,
        search: false,
        bureau: Arc::new(crate::provider::Bureau::scripted([])),
        roles: crate::provider::roles::Roles::default(),
    };
    let _keep_test_dirs = Arc::clone(&scratch);
    let engine = LaunchEngine::Identity {
        scratch,
        cwd: cwd_a,
        grants: grants_a,
        terminal: ral_core::io::terminal::TerminalState::default(),
    };
    let read_a = format!(
        "from-string < {}",
        ral_core::syntax::quote_word(&ral_core::path::shown(&file_a))
    );
    let read_b = "from-string < b.txt";
    let provider = scripted(
        "test-model",
        Script::new()
            .then(Reply::text("turn one ok"))
            .then(Reply::tool_calls(vec![
                ral_call("probe_a", &read_a),
                ral_call("probe_b", read_b),
            ]))
            .then(Reply::text("turn two ok")),
    );
    let host = Host::found(cfg, engine, provider).unwrap();
    let root = host.children()[0];
    let log_file = host
        .fleet()
        .registry
        .get(root)
        .unwrap()
        .log_dir()
        .path()
        .join(crate::record::RECORD);

    host.port().submit(root, "turn one".into(), None).unwrap();
    let first = until_settled(&host);
    assert!(first.iter().any(|r| matches!(
        r,
        Record::Display(crate::record::Display::Answer { text, .. }) if text == "turn one ok"
    )));

    let updated_system = format!("rebound-system\n{}", crate::prompt::GRANT_PLACEHOLDER);
    let outcome = {
        let mut hold = host.try_hold().expect("idle host can be held");
        host.rebind_engine(
            root,
            &mut hold,
            grants_b,
            Some(cwd_b),
            Some(updated_system),
            crate::host::RebindMode::SpareBusy,
        )
        .unwrap()
    };
    assert_eq!(outcome, RebindOutcome::Rebound);

    host.port().submit(root, "turn two".into(), None).unwrap();
    let second = until_settled(&host);
    assert!(second.iter().any(|r| matches!(
        r,
        Record::Display(crate::record::Display::Answer { text, .. }) if text == "turn two ok"
    )));
    let results: Vec<_> = second
        .iter()
        .filter_map(|r| match r {
            Record::Transcript(Transcript::ToolResults { results }) => Some(results),
            _ => None,
        })
        .flatten()
        .collect();
    let probe_a = results.iter().find(|r| r.id == "probe_a").unwrap();
    let probe_b = results.iter().find(|r| r.id == "probe_b").unwrap();
    assert!(
        probe_a.content.contains("grant does not allow read access")
            && !probe_a.content.lines().any(|line| line == "EXIT: 0"),
        "withdrawn dir-a must be denied after rebind: {}",
        probe_a.content
    );
    assert!(
        probe_b.content.contains("VALUE:\nbeta\n")
            && probe_b.content.lines().any(|line| line == "EXIT: 0"),
        "new dir-b must be readable after rebind: {}",
        probe_b.content
    );

    assert_eq!(host.end(), Vec::<String>::new());

    let records = crate::record::read_records(&log_file).unwrap();
    let systems: Vec<_> = records
        .iter()
        .filter_map(|r| match r {
            Record::Transcript(Transcript::System { text }) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(systems.len(), 2, "rebind updates Transcript::System");
    assert!(systems[1].starts_with("rebound-system"));
    assert!(systems[1].contains(&ral_core::path::shown(dir_b.path())));
    assert!(!systems[1].contains(&ral_core::path::shown(dir_a.path())));

    let prompts: Vec<_> = records
        .iter()
        .filter_map(|r| match r {
            Record::Transcript(Transcript::UserPrompt { text, .. }) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(prompts, ["turn one", "turn two"]);
}

#[test]
fn rebind_engine_spare_busy_checks_workers_and_unjoined_helpers() {
    let mut root = testkit::dressed_trunk(|rt| {
        rt.install_builtins(testkit::WORKER_REGISTRY_TEST_BUILTINS);
    });
    set_provider(
        &mut root,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::tool_calls(vec![ral_call(
                    "w1",
                    "let h = spawn \"busy-worker\" { test-clear-block-forever }",
                )]))
                .then(Reply::text("worker running")),
        ),
    );
    let host = testkit::host(root);
    let root_id = host.children()[0];
    host.port()
        .submit(root_id, "start worker".into(), None)
        .unwrap();
    let _ = until_settled(&host);

    {
        let mut hold = host.try_hold().expect("idle host can be held");
        let busy = host
            .rebind_engine(
                root_id,
                &mut hold,
                ral_core::authority::policy::GrantStack::default(),
                None,
                None,
                crate::host::RebindMode::SpareBusy,
            )
            .unwrap();
        assert!(
            matches!(busy, RebindOutcome::Busy { ref workers } if workers.iter().any(|w| w.contains("busy-worker"))),
            "expected Busy naming live worker, got {busy:?}"
        );
        let rebound = host
            .rebind_engine(
                root_id,
                &mut hold,
                ral_core::authority::policy::GrantStack::default(),
                None,
                None,
                crate::host::RebindMode::DismissAll,
            )
            .unwrap();
        assert_eq!(rebound, RebindOutcome::Rebound);
    }
    assert_eq!(host.end(), Vec::<String>::new());

    // Helper case: unjoined helper triggers Busy; settled/joined helper is ignored.
    let mut root = trunk(false);
    let child = testkit::marshalled_child(&root, "busy-helper", "`inherit");
    let (emit, _unused) = crate::bus::dummy_emitter();
    let helper = testkit::launch_child(&mut root, child, None, &emit);
    let host = testkit::host(root);
    let root_id = host.children()[0];
    {
        let mut hold = host.try_hold().expect("idle host can be held");
        let busy = host
            .rebind_engine(
                root_id,
                &mut hold,
                ral_core::authority::policy::GrantStack::default(),
                None,
                None,
                crate::host::RebindMode::SpareBusy,
            )
            .unwrap();
        assert!(
            matches!(busy, RebindOutcome::Busy { ref workers } if workers == &["busy-helper"]),
            "expected Busy naming unjoined helper, got {busy:?}"
        );
    }

    host.port()
        .command(helper.id(), Command::Rewrite(Rewrite::Close))
        .unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        // Both Close and Gone can keep the fleet leased until the helper is joined.
        if let Some(mut hold) = host.try_hold() {
            let outcome = host
                .rebind_engine(
                    root_id,
                    &mut hold,
                    ral_core::authority::policy::GrantStack::default(),
                    None,
                    None,
                    crate::host::RebindMode::SpareBusy,
                )
                .unwrap();
            if !matches!(outcome, RebindOutcome::Busy { .. }) {
                assert_eq!(outcome, RebindOutcome::Rebound);
                break;
            }
        }
        assert!(Instant::now() < deadline, "root did not join the helper");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(host.end(), Vec::<String>::new());
}

#[test]
fn rebind_engine_on_ended_root_returns_ended() {
    let host = Host::adopt(vec![(trunk(false), None)]).unwrap();
    let root_id = host.children()[0];
    let handle = host.fleet().registry.get(root_id).unwrap();
    host.port()
        .command(root_id, Command::Rewrite(Rewrite::Close))
        .unwrap();
    let deadline = Instant::now() + WAIT;
    let mut hold = loop {
        if !handle.is_live()
            && let Some(hold) = host.try_hold()
        {
            break hold;
        }
        assert!(Instant::now() < deadline, "root did not finish closing");
        std::thread::sleep(Duration::from_millis(5));
    };
    let err = host
        .rebind_engine(
            root_id,
            &mut hold,
            ral_core::authority::policy::GrantStack::default(),
            None,
            None,
            crate::host::RebindMode::DismissAll,
        )
        .unwrap_err();
    assert_eq!(err, Ended(root_id));
    drop(hold);
    assert_eq!(host.end(), Vec::<String>::new());
}

#[test]
fn rebind_engine_refuses_a_helper() {
    let mut root = trunk(false);
    let child = testkit::marshalled_child(&root, "rebound-helper", "`inherit");
    let (emit, _unused) = crate::bus::dummy_emitter();
    let helper = testkit::launch_child(&mut root, child, None, &emit);
    let host = testkit::host(root);
    let outcome = {
        let mut hold = host.try_hold().expect("idle host can be held");
        host.rebind_engine(
            helper.id(),
            &mut hold,
            ral_core::authority::policy::GrantStack::default(),
            None,
            None,
            crate::host::RebindMode::DismissAll,
        )
        .unwrap()
    };
    assert!(
        matches!(&outcome, RebindOutcome::Failed(why) if why.contains("'rebound-helper' is a helper")),
        "expected a helper to be refused, got {outcome:?}"
    );
    assert!(helper.is_live(), "a refused rebind leaves the helper alone");
    assert_eq!(host.end(), Vec::<String>::new());
}

#[test]
fn rebind_engine_ends_a_root_whose_log_refuses_the_new_prompt() {
    let root = trunk(false);
    let recorder = root.recorder();
    let host = Host::adopt(vec![(root, None)]).unwrap();
    let root_id = host.children()[0];
    let handle = host.fleet().registry.get(root_id).unwrap();
    let outcome = {
        let mut hold = host.try_hold().expect("idle host can be held");
        recorder.fail_after(0);
        host.rebind_engine(
            root_id,
            &mut hold,
            ral_core::authority::policy::GrantStack::default(),
            None,
            None,
            crate::host::RebindMode::DismissAll,
        )
        .unwrap()
    };
    assert!(
        matches!(&outcome, RebindOutcome::LogRefused(why) if why.contains("injected record write failure")),
        "expected the log failure to be reported as such, got {outcome:?}"
    );
    let deadline = Instant::now() + WAIT;
    while handle.is_live() {
        assert!(
            Instant::now() < deadline,
            "a root whose log refused did not end"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let _failures = host.end();
}

#[test]
#[should_panic(expected = "rebind_engine requires a Hold taken from this Host's fleet barrier")]
fn rebind_engine_panics_on_foreign_hold() {
    let host_a = testkit::host(trunk(false));
    let host_b = testkit::host(trunk(false));
    let mut foreign_hold = host_b.try_hold().expect("idle host_b can be held");
    let _ = host_a.rebind_engine(
        host_a.children()[0],
        &mut foreign_hold,
        ral_core::authority::policy::GrantStack::default(),
        None,
        None,
        crate::host::RebindMode::SpareBusy,
    );
}

#[test]
fn rebind_engine_refuses_multi_root_fleet() {
    let host = Host::adopt(initial_children()).expect("launch two roots");
    let first = host.children()[0];
    let second = host.children()[1];
    let outcome = {
        let mut hold = host.try_hold().expect("idle host can be held");
        host.rebind_engine(
            first,
            &mut hold,
            ral_core::authority::policy::GrantStack::default(),
            None,
            None,
            crate::host::RebindMode::DismissAll,
        )
        .unwrap()
    };
    assert!(
        matches!(&outcome, RebindOutcome::Failed(why) if why.contains("2 roots share this fleet")),
        "expected multi-root refusal, got {outcome:?}"
    );
    assert!(host.port().is_live(first));
    assert!(host.port().is_live(second));
    assert_eq!(host.end(), Vec::<String>::new());
}

#[test]
fn rebind_engine_returns_ended_when_outgoing_retirement_is_uncertified() {
    let held = testkit::HeldWorker::new("test-rebind-held");
    let _release = held.release_on_drop();
    let builtins = held.builtins();
    let mut root = testkit::dressed_trunk_over(
        move |rt| rt.install_captured_builtins(&builtins),
        |shell| shell.set_worker_drain_grace(Duration::from_millis(20)),
    );
    set_provider(
        &mut root,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::tool_calls(vec![ral_call(
                    "w1",
                    "let h = spawn \"held\" { test-rebind-held }",
                )]))
                .then(Reply::text("spawned")),
        ),
    );
    let host = testkit::host(root);
    let root_id = host.children()[0];
    let handle = host.fleet().registry.get(root_id).unwrap();
    host.port().submit(root_id, "start".into(), None).unwrap();
    let _ = until_settled(&host);
    held.wait_entered();

    let outcome = {
        let mut hold = host.try_hold().expect("idle host can be held");
        host.rebind_engine(
            root_id,
            &mut hold,
            ral_core::authority::policy::GrantStack::default(),
            None,
            None,
            crate::host::RebindMode::DismissAll,
        )
        .unwrap()
    };
    assert!(
        matches!(
            &outcome,
            RebindOutcome::Ended { teardown_failures }
                if teardown_failures.len() == 1
                    && teardown_failures[0].contains("ended without certified engine teardown")
        ),
        "expected Ended with uncertified teardown failure, got {outcome:?}"
    );

    let deadline = Instant::now() + WAIT;
    while handle.is_live() {
        assert!(Instant::now() < deadline, "root did not end after Ended");
        std::thread::sleep(Duration::from_millis(5));
    }
    held.release();
    let failures = host.end();
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains("ended without certified engine teardown"));
}

#[test]
fn rebind_updates_launch_recipe_for_subsequent_replacements_and_clear() {
    use ral_core::carrier::Severed;
    use ral_core::fact::ConnectionClosed;
    let scratch =
        Arc::new(crate::app::Scratch::for_test(crate::app::EXARCH, "rebind-recipe").unwrap());
    let [(grants_a, cwd_a, file_a), (grants_b, cwd_b, _)] =
        [("a", "alpha"), ("b", "beta")].map(|(name, text)| {
            let dir = scratch.test_sibling(name).unwrap();
            let file = dir.path().join(format!("{name}.txt"));
            std::fs::write(&file, text).unwrap();
            let (grants, cwd) = crate::policy::for_workspace(
                crate::policy::Base::Reasonable,
                &[(dir.path().to_path_buf(), false)],
                &scratch,
            )
            .unwrap();
            (grants, cwd, file)
        });
    let run_dir = scratch.test_sibling("run").unwrap();
    let mut root = Agent::born_for_test(
        LaunchConfig::for_test(&run_dir),
        LaunchEngine::Identity {
            scratch: Arc::clone(&scratch),
            cwd: cwd_a,
            grants: grants_a,
            terminal: ral_core::io::terminal::TerminalState::default(),
        },
        scripted("test-model", Script::new()),
    )
    .unwrap();
    let rebound = root.rebind(
        grants_b,
        Some(cwd_b),
        Some("rebound".into()),
        crate::host::RebindMode::SpareBusy,
    );
    assert_eq!(rebound, RebindOutcome::Rebound);

    let assert_rebound = |agent: &mut Agent| {
        let denied = testkit::view_text(agent, &file_a).unwrap_err();
        assert!(denied.contains("does not allow read access"), "{denied}");
        let relative = testkit::view_text(agent, std::path::Path::new("b.txt")).unwrap();
        assert!(relative.contains("beta"), "{relative}");
    };
    let lost = root
        .engine()
        .transport()
        .sever(Severed::Closed(ConnectionClosed::TransportDropped));
    root.replace_engine(lost).unwrap();
    assert_rebound(&mut root);
    root.clear().unwrap();
    assert_rebound(&mut root);
}

#[test]
fn rebind_returns_ended_when_prior_helper_already_recorded_uncertified_teardown() {
    const PRIOR: &str = "agent 'prior-helper' ended without certified engine teardown: survived";
    let mut root = trunk(false);
    root.body.failures.push(PRIOR.into());
    let system = root.body.log.context().system().clone();
    let outcome = root.rebind(
        ral_core::authority::policy::GrantStack::default(),
        None,
        Some("rebound".into()),
        crate::host::RebindMode::SpareBusy,
    );
    assert_eq!(
        outcome,
        RebindOutcome::Ended {
            teardown_failures: vec![PRIOR.into()],
        }
    );
    assert!(!root.handle().is_live());
    assert_eq!(
        root.body.log.context().system(),
        &system,
        "a refused rebind records no new prompt"
    );
}
