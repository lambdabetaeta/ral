mod crash;
mod resume;

use super::*;
use crate::agent::nursery::{Joined, Teardown};
use crate::agent::testkit::{self, ral_call, scripted, set_provider, trunk};
use crate::agent::{Admission, Agent, TestLaunch};
use crate::bus::{Command, Read, Rewrite, Signal, WORKER_PANIC_PREFIX};
use crate::provider::scripted::{Reply, Script};
use crate::record::{Control, Forensic, Memory, Record, Sender, Transcript, Voice};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(10);

#[test]
fn dropping_a_host_cuts_and_joins_every_root_without_closing_their_lives() {
    let root = trunk(false);
    let engine = Arc::downgrade(root.engine().identity());
    let first = root.address().clone();
    let fleet = root.fleet.clone();
    let host = testkit::host(root);
    let second = open_unnamed(&host, "agent-1");

    drop(host);

    assert!(!first.is_live() && !second.is_live());
    assert!(engine.upgrade().is_none());
    assert!(
        !fleet.registry.is_empty(),
        "a cut does not release committed names"
    );
    assert_eq!(Arc::strong_count(&fleet), 1);
    assert!(fleet.join_children().is_empty(), "drop consumes every join");
}

/// A lent hand's activity clears only when its actor next calls `next`, so idleness is awaited.
fn idle_hold(host: &Host) -> crate::bus::Hold {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(hold) = host.try_hold() {
            return hold;
        }
        assert!(Instant::now() < deadline, "the host never went idle");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn open_unnamed(host: &Host, expected_name: &str) -> AgentAddress {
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
    loop {
        if let Signal::Born(id, born) = host
            .feed()
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the unnamed child is adopted and acknowledged")
            && born.name == expected_name
        {
            assert!(born.parent.is_none());
            return host.fleet().registry.get(id).unwrap();
        }
    }
}

#[test]
fn unnamed_children_are_adopted_in_order_and_end_joins_all_three() {
    let host = testkit::host(trunk(false));
    let fleet = host.fleet().clone();
    let main = fleet.registry.get(host.children()[0]).unwrap();
    assert_eq!(main.name(), "main");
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
    assert!(
        !fleet.registry.is_empty(),
        "the cut roots are still open on disk"
    );
    assert_eq!(Arc::strong_count(&fleet), 1);
    assert!(fleet.join_children().is_empty(), "end consumes every join");
}

#[test]
fn an_unnamed_human_child_skips_a_live_helpers_name() {
    let mut main = trunk(false);
    let child = main.fresh_child_named("agent-1").unwrap();
    let helper = testkit::launch_child(&mut main, child, None);
    let host = testkit::host(main);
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
    let bus = fleet.take_feed().expect("the unclaimed feed");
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
}

#[test]
fn a_job_settles_on_the_feed_without_ending_the_host() {
    let mut root = trunk(false);
    set_provider(
        &mut root,
        scripted("test-model", Script::new().then(Reply::text("done"))),
    );
    let host = testkit::host(root);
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
    let host = testkit::host(root);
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
        if let Signal::Commit(commits) = signal {
            let root = host.children()[0];
            for commit in commits.into_iter().filter(|commit| commit.agent() == root) {
                let settled = commit.records().iter().any(|record| {
                    matches!(record.value(), Record::Control(Control::JobSettled { .. }))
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
}

#[cfg(unix)]
#[test]
fn a_retained_port_does_not_retain_the_factory_after_end() {
    use crate::agent::Factory as _;
    use crate::test_helper::{FakeFactory, Guest};
    let factory = FakeFactory::new(Guest::Spawns);
    let mut launch = crate::agent::TestLaunch::new("system");
    launch.policy.returns = false;
    launch.policy.fuel = 0;
    let (root, _scratch) = Agent::wire_for_test(launch, factory.engine().unwrap(), factory.clone());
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
fn host_end_returns_a_latched_recording_failure_without_appending_on_teardown() {
    let root = trunk(false);
    let recorder = root.seam().clone();
    let host = testkit::host(root);
    recorder.fail_after(0);
    assert!(
        host.port()
            .submit(host.children()[0], "cannot record".into(), None)
            .is_err()
    );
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
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = false;
    let mut root = Agent::for_test_with(launch).unwrap();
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
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = false;
    launch.policy.admission = Admission::Gated;
    let mut root = Agent::for_test_with(launch).unwrap();
    set_provider(
        &mut root,
        scripted("test-model", Script::new().then(Reply::text("ok"))),
    );
    let mut child = testkit::marshalled_child(&root, "helper", "`inherit");
    set_provider(
        &mut child,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::tool_calls(vec![ral_call(
                    "report",
                    "exarch-agents `reply 'done'",
                )]))
                .then(Reply::text("reported")),
        ),
    );
    root.address()
        .steer("human before clear".into(), None)
        .unwrap();
    root.address()
        .command(Command::Rewrite(Rewrite::Clear))
        .unwrap();
    let helper = testkit::launch_child(&mut root, child, None);
    let deadline = Instant::now() + WAIT;
    while !root
        .address()
        .inspect(|view| {
            view.mail().pending().any(
                |(_, post)| matches!(post.sender, Sender::Report { child } if child == helper.id()),
            )
        })
        .unwrap()
    {
        assert!(Instant::now() < deadline, "helper did not post its report");
        std::thread::yield_now();
    }
    let host = testkit::host(root);
    let root = host
        .fleet()
        .registry
        .get(host.children()[0])
        .expect("a live root");
    let id = root.id();
    loop {
        let Signal::Commit(commits) = host.feed().recv_timeout(WAIT).expect("the root clears")
        else {
            continue;
        };
        if let Some(commit) = commits.iter().find(|commit| {
            commit.agent() == id
                && commit
                    .records()
                    .iter()
                    .any(|record| matches!(record.value(), Record::Transcript(Transcript::Cleared)))
        }) {
            assert!(commit.records().iter().any(|record| matches!(
                record.value(),
                Record::Control(Control::Withdrawn { .. })
            )));
            assert_eq!(
                commits.first.agent(),
                helper.id(),
                "descendants close before the epoch owner"
            );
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
        crate::policy::Profile::Reasonable,
        &[(dir_a.path().to_path_buf(), false)],
        &scratch,
    )
    .unwrap();
    let (grants_b, cwd_b) = crate::policy::for_workspace(
        crate::policy::Profile::Reasonable,
        &[(dir_b.path().to_path_buf(), false)],
        &scratch,
    )
    .unwrap();

    let run_dir = scratch.test_sibling("run").unwrap();
    let cfg = LaunchConfig {
        run_dir,
        returns: false,
        admission: Admission::Free,
        helper_idle: crate::agent::fleet::HELPER_IDLE,
        max_tokens: None,
        tools: crate::provider::Toolset::offered(false),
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
    let (host, _) = Host::start(
        cfg,
        format!("system\n{}", crate::prompt::GRANT_PLACEHOLDER),
        engine,
        provider,
        ral_core::protocol::RecordedGrants::default(),
        None,
    )
    .unwrap();
    let root = host.children()[0];
    let log_file = host.run_dir().path().join(crate::record::RECORD);

    host.port().submit(root, "turn one".into(), None).unwrap();
    let first = until_settled(&host);
    assert!(first.iter().any(|r| matches!(
        r,
        Record::Display(crate::record::Display::Answer { text, .. }) if text == "turn one ok"
    )));

    let updated_system = format!("rebound-system\n{}", crate::prompt::GRANT_PLACEHOLDER);
    let outcome = {
        let mut hold = idle_hold(&host);
        host.rebind_engine(
            root,
            &mut hold,
            grants_b.clone(),
            Some(cwd_b),
            Some(updated_system),
            crate::host::RebindMode::SpareBusy,
        )
        .unwrap()
    };
    assert_eq!(outcome, RebindOutcome::Rebound);
    let recipe = host.fleet().launch.recipe();
    assert!(recipe.template.starts_with("rebound-system"));
    assert_eq!(
        recipe.engine.ceiling, grants_b,
        "later engines boot under the new grants"
    );

    host.port().submit(root, "turn two".into(), None).unwrap();
    let second = until_settled(&host);
    assert!(second.iter().any(|r| matches!(
        r,
        Record::Display(crate::record::Display::Answer { text, .. }) if text == "turn two ok"
    )));
    let results: Vec<_> = second
        .iter()
        .filter_map(|r| match r {
            Record::Transcript(Transcript::ToolResult(result)) => Some(result),
            _ => None,
        })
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
        let mut hold = idle_hold(&host);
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
    let helper = testkit::launch_child(&mut root, child, None);
    let host = testkit::host(root);
    let root_id = host.children()[0];
    {
        let mut hold = idle_hold(&host);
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
    let host = testkit::host(trunk(false));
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
    let helper = testkit::launch_child(&mut root, child, None);
    let host = testkit::host(root);
    let outcome = {
        let mut hold = idle_hold(&host);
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
    let recorder = root.seam().clone();
    let host = testkit::host(root);
    let root_id = host.children()[0];
    let handle = host.fleet().registry.get(root_id).unwrap();
    let outcome = {
        let mut hold = idle_hold(&host);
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
#[should_panic(expected = "rebind_engine requires a Hold taken from this Host")]
fn rebind_engine_panics_on_foreign_hold() {
    let host_a = testkit::host(trunk(false));
    let host_b = testkit::host(trunk(false));
    let mut foreign_hold = idle_hold(&host_b);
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
    let host = testkit::host(trunk(false));
    let _second = open_unnamed(&host, "agent-1");
    let first = host.children()[0];
    let outcome = {
        let mut hold = idle_hold(&host);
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
    assert_eq!(host.end(), Vec::<String>::new());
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
    assert!(!root.address().is_live());
    assert_eq!(
        root.body.log.context().system(),
        &system,
        "a refused rebind records no new prompt"
    );
}

#[test]
fn a_launch_failure_reports_what_is_left_of_its_submission() {
    use super::{Fate, before_commit, unwritten};
    use crate::record::recover::Unwritten;

    assert_eq!(before_commit(false, false), None);
    assert_eq!(before_commit(true, false), Some(Fate::NotStaged));
    assert_eq!(before_commit(true, true), Some(Fate::Uncertain));
    let cause = || std::io::Error::other("disk full");
    for (submitted, reserved, untouched, uncertain) in [
        (false, false, None, None),
        (
            true,
            false,
            Some("submission not staged"),
            Some("may already be in"),
        ),
        (
            true,
            true,
            Some("may already be in"),
            Some("may already be in"),
        ),
    ] {
        let before = before_commit(submitted, reserved);
        for (error, expected) in [
            (Unwritten::Untouched(cause()), untouched),
            (Unwritten::Uncertain(cause()), uncertain),
        ] {
            let message = unwritten(error, before).to_string();
            match expected {
                Some(expected) => assert!(message.contains(expected), "{message}"),
                None => assert_eq!(message, "disk full"),
            }
        }
    }
}
