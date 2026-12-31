mod crash;
#[cfg(unix)]
mod factories;
mod resume;

use super::*;
use crate::agent::fleet::ChildThread;
use crate::agent::testkit::{self, ral_call, scripted, set_provider, trunk};
use crate::agent::{Agent, TestLaunch};
use crate::exarchate::AgentAddress;
use crate::exarchate::SentStates;
use crate::exarchate::{Declined, UserAction};
use crate::provider::scripted::{Reply, Script};
use crate::provider::{ProviderSource, Usage};
use crate::record::{
    AgentCommand, AgentId, Commit, Control, Cursor, Forensic, Record, Sender, Survivors,
    Transcript, ViewEvent, Voice,
};
use ral_core::test_helper::eventually;
use std::sync::{Barrier, OnceLock, mpsc};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(10);

/// The example of the skill `exarch-agents`, whole: one call starts it and one wake-up ends it.
fn the_skills_stages_run<K>(made: impl FnOnce(TestLaunch) -> (Agent, K)) {
    let skill = include_str!("../../data/skills/exarch-agents/SKILL.md");
    let mut blocks = skill
        .split("```")
        .filter_map(|block| block.strip_prefix("ral\n"));
    let stages = blocks
        .find(|block| block.contains("await \"find-$area\""))
        .unwrap();
    let address = Arc::<OnceLock<AgentAddress>>::default();
    // Each replies once all of its stage are awaited.
    let stage = |size: usize, value: &str| {
        let all = Arc::new(Barrier::new(size));
        let reply = |_| {
            let (root, all) = (address.clone(), all.clone());
            let call = ral_call("reply", &format!("exarch-agents `reply {value}"));
            let answer = Reply::tool_calls(vec![call]).meanwhile(move || {
                let awaited = || (root.get()?.awaited() == size).then_some(());
                eventually(WAIT, awaited).expect("awaited");
                all.wait();
            });
            Script::new().then(answer).then(Reply::text("replied"))
        };
        (0..size).map(reply).collect::<Vec<_>>()
    };
    let finders = stage(2, "[bugs: [[file: 'a', line: 1, why: 'leaks']]]");
    let judge = stage(1, "[real: [[file: 'a', line: 1, why: 'truly']]]");
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = false;
    launch.policy.provider_source =
        Arc::new(ProviderSource::scripted(finders.into_iter().chain(judge)));
    let (mut root, _kept) = made(launch);
    let script = Script::new()
        .then(Reply::tool_calls(vec![ral_call("spawn", stages)]))
        .then(Reply::text("waiting"))
        .then(Reply::tool_calls(vec![ral_call("await", "await $review")]))
        .then(Reply::text("done"));
    set_provider(&mut root, scripted("test-model", script));
    address.set(root.address().clone()).ok().unwrap();
    let host = testkit::host(root);
    root_of(&host).say("review").unwrap();
    let rows = testkit::until_lines(&host.fleet().exarchate, begun(&host), |commits, _| {
        let mut rows = commits.iter().flat_map(Commit::values);
        rows.any(|row| testkit::answers(row, "done"))
    });
    let (mut prompts, mut told, mut verdict) = (Vec::new(), 0, false);
    for row in testkit::rows(rows) {
        match row {
            Record::Transcript(Transcript::UserPrompt { text, .. }) => prompts.push(text),
            Record::Display(ViewEvent::SubagentDone { .. }) => told += 1,
            Record::Transcript(Transcript::ToolResult(result)) if result.id == "await" => {
                verdict = result.content.contains("truly");
            }
            _ => {}
        }
    }
    // The person's, three tasks and one wake-up: no report was a prompt.
    assert_eq!((prompts.len(), told, verdict), (5, 3, true), "{prompts:?}");
    let judged = |text: &String| text.contains("Judge each") && text.contains("leaks");
    assert!(prompts.iter().any(judged), "{prompts:?}");
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn the_skills_workflow_runs_in_this_process() {
    the_skills_stages_run(|launch| (Agent::for_test_with(launch).unwrap(), ()));
}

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
        !fleet.exarchate.all_names_free(),
        "a cut does not release committed names"
    );
    assert_eq!(Arc::strong_count(&fleet), 1);
    assert!(fleet.join_children().is_empty(), "drop consumes every join");
}

/// The agents of `host` that have been born.
fn born(host: &Host) -> Vec<AgentId> {
    let born = (host.fleet().exarchate.live())
        .look(|state| state.agents.changed(&mut SentStates::default()));
    born.into_iter().map(|update| update.agent).collect()
}

/// The agent born to `host` besides `known`.
fn await_born(host: &Host, known: &[AgentId]) -> AgentId {
    let deadline = Instant::now() + WAIT;
    let born = host.fleet().exarchate.live().wait(Some(deadline), |state| {
        let mut all = state.agents.changed(&mut SentStates::default()).into_iter();
        all.find_map(|update| (!known.contains(&update.agent)).then_some(update.agent))
    });
    born.expect("an agent is born")
}

/// Ask `root` to take a folder back, and hear what its rebinding said.
fn rebind(
    root: &AgentAddress,
    told: &mpsc::Receiver<RebindOutcome>,
    survivors: Survivors,
) -> RebindOutcome {
    testkit::withdraw(root, survivors).unwrap();
    told.recv_timeout(WAIT).expect("the root makes the change")
}

fn root_of(host: &Host) -> AgentAddress {
    host.fleet().exarchate.address(host.children()[0]).unwrap()
}

/// [`trunk`], its folder changed by [`testkit::plain_folder_host`].
fn with_folder_host(mut launch: TestLaunch) -> (Agent, mpsc::Receiver<RebindOutcome>) {
    let (folder_host, told) = testkit::plain_folder_host();
    launch.policy.folder_host = folder_host;
    launch.policy.returns = false;
    (Agent::for_test_with(launch).unwrap(), told)
}

fn open_unnamed(host: &Host, expected_name: &str) -> AgentAddress {
    let main = host.children()[0];
    let known = born(host);
    host.fleet()
        .exarchate
        .address(main)
        .unwrap()
        .act(UserAction::Command(AgentCommand::New { name: None }))
        .unwrap();
    let child = await_born(host, &known);
    let child = host.fleet().exarchate.address(child).unwrap();
    assert_eq!(child.name(), expected_name);
    child
}

#[test]
fn unnamed_children_are_adopted_in_order_and_end_joins_all_three() {
    let host = testkit::host(trunk(false));
    let fleet = host.fleet().clone();
    let main = fleet.exarchate.address(host.children()[0]).unwrap();
    assert_eq!(main.name(), "exarch");
    let first = open_unnamed(&host, "agent-1");
    assert_eq!(host.children(), [main.id(), first.id()]);
    let second = open_unnamed(&host, "agent-2");
    let children = [main.id(), first.id(), second.id()];
    assert_eq!(host.children(), children);

    host.fleet()
        .exarchate
        .address(first.id())
        .unwrap()
        .act(UserAction::Command(AgentCommand::Close))
        .unwrap();
    let _ = testkit::until_died(&fleet.exarchate, first.id());
    assert!(!first.is_live());
    assert_eq!(host.children(), children, "ended children remain adopted");

    let failures = host.end();

    assert!(failures.is_empty(), "{failures:?}");
    for root in [main, first, second] {
        assert!(!root.is_live());
        assert!(root.say("too late").is_err());
    }
    assert!(
        !fleet.exarchate.all_names_free(),
        "the cut roots are still open on disk"
    );
    assert_eq!(Arc::strong_count(&fleet), 1);
    assert!(fleet.join_children().is_empty(), "end consumes every join");
}

#[test]
fn an_unnamed_human_child_skips_a_live_helpers_name() {
    let main = trunk(false);
    let child = main.fresh_child_named("agent-1").unwrap();
    let helper = testkit::launch_child(&main, child, None);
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
    let (release, gate) = mpsc::channel();
    let owner = testkit::test_agent(&fleet, "retained", None).unwrap();
    fleet.launch.adopt(
        Arc::clone(owner.who()),
        ChildThread::new(std::thread::spawn(move || {
            drop(owner);
            gate.recv_timeout(WAIT)
                .expect("release the retained root thread");
            vec!["uncertified teardown".into()]
        })),
    );
    let host = Host {
        system_size: 0,
        resumed: std::collections::BTreeMap::new(),
        signals: None,
        fleet: fleet.clone(),
    };

    release.send(()).expect("release the retained root thread");
    assert_eq!(host.end(), ["uncertified teardown"]);
    assert_eq!(Arc::strong_count(&fleet), 1);
}

/// Where the log stood when `host`'s exarchate began.
fn begun(host: &Host) -> Cursor {
    host.fleet().exarchate.live().begun()
}

/// What the first root recorded past `since`, once a job of its has settled.
fn until_settled(host: &Host, since: Cursor) -> Vec<Record> {
    let root = host.children()[0];
    let settled = |r: &Record| matches!(r, Record::Control(Control::JobSettled { .. }));
    let mine = |commits: &[Commit]| {
        let mine = commits.iter().filter(|commit| commit.agent() == root);
        testkit::rows(mine.cloned().collect())
    };
    let exarchate = &host.fleet().exarchate;
    mine(&testkit::until_lines(exarchate, since, |commits, _| {
        mine(commits).iter().any(settled)
    }))
}

#[cfg(unix)]
#[test]
fn a_retained_port_does_not_retain_the_factory_after_end() {
    use crate::test_helper::{FakeFactory, Guest};
    let factory = FakeFactory::new([Guest::Spawns]);
    let mut launch = crate::agent::TestLaunch::new("system");
    launch.policy.returns = false;
    launch.policy.fuel = 0;
    let (root, _scratch) = Agent::socket_for_test(launch, factory.clone());
    let weak_factory = Arc::downgrade(&factory);
    drop(factory);
    let host = testkit::host(root);
    let directory = host.directory();
    let root = host.children()[0];

    assert_eq!(host.end(), Vec::<String>::new());
    assert_eq!(directory.selected(root), None);
    assert!(
        weak_factory.upgrade().is_none(),
        "the retained directory does not hold the launch's factory"
    );
}

#[test]
fn a_port_retained_across_host_end_keeps_final_usage_but_no_live_rows() {
    let mut root = trunk(false);
    set_provider(
        &mut root,
        scripted("test-model", Script::new().then(Reply::stopped("partial"))),
    );
    let host = testkit::host(root);
    let id = host.children()[0];
    let directory = host.directory();
    host.fleet()
        .exarchate
        .address(id)
        .unwrap()
        .say("go")
        .unwrap();
    let settled = |r: &Record| matches!(r, Record::Control(Control::JobSettled { .. }));
    let commits = testkit::until_lines(&host.fleet().exarchate, begun(&host), |commits, _| {
        testkit::rows(commits.to_vec()).iter().any(settled)
    });
    let mut expected = Usage::default();
    for record in testkit::rows(commits) {
        if let Record::Forensic(Forensic::UsageDelta { usage, .. }) = record {
            expected += usage;
        }
    }
    assert_eq!(
        expected.unreported, 1,
        "the exarchate's usage is not an empty total"
    );
    assert_eq!(host.end(), [] as [String; 0]);
    assert_eq!(directory.selected(id), None);
    let final_usage = directory.usage();
    assert_eq!(
        serde_json::to_value(final_usage).unwrap(),
        serde_json::to_value(expected).unwrap()
    );
}

#[test]
fn a_due_wakeup_opens_a_job_at_rest() {
    let launch = TestLaunch::new("system");
    let mut root = Agent::for_test_with(launch).unwrap();
    set_provider(
        &mut root,
        scripted("test-model", Script::new().then(Reply::text("awake"))),
    );
    let soon = crate::schedule::Trigger::After(Duration::from_millis(10));
    let origin = crate::record::ScheduleOrigin::Agent;
    testkit::book(&root.mailbox, &soon, "stir".into(), "soon", origin).unwrap();
    let host = testkit::host(root);
    let records = until_settled(&host, begun(&host));
    let opened = |r: &&Record| matches!(r, Record::Control(Control::JobOpened));
    assert_eq!(records.iter().filter(opened).count(), 1);
    assert!(records.iter().any(|record| matches!(record,
        Record::Transcript(Transcript::UserPrompt { voice: Voice::Wakeup, text, .. })
            if text.contains("stir")
    )));
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn clear_through_the_host_ends_helpers_drops_reports_and_keeps_human_text() {
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = false;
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
        .act(UserAction::Command(AgentCommand::Clear))
        .unwrap();
    root.address().say("human text").unwrap();
    let helper = testkit::launch_child(&root, child, None);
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
        .exarchate
        .address(host.children()[0])
        .expect("a live root");
    let id = root.id();
    let cleared = |commit: &&Commit| {
        let clears = |record: &_| matches!(record, Record::Transcript(Transcript::Cleared));
        commit.agent() == id && commit.values().into_iter().any(clears)
    };
    let commits = testkit::until_lines(&host.fleet().exarchate, begun(&host), |commits, _| {
        commits.iter().any(|commit| cleared(&commit))
    });
    let commit = commits.iter().find(cleared).expect("just seen");
    assert!(
        commit
            .records()
            .iter()
            .any(|record| matches!(record.value(), Record::Control(Control::Withdrawn { .. })))
    );
    let first = commits.iter().find(|c| c.number() == commit.number());
    assert_eq!(
        first.map(Commit::agent),
        Some(helper.id()),
        "descendants close before the epoch owner"
    );
    let since = Cursor {
        commit: commit.number(),
        end: commit.bytes().end,
    };
    assert!(!helper.is_live());
    let records = until_settled(&host, since);
    let prompts: Vec<_> = records
        .iter()
        .filter_map(|record| match record {
            Record::Transcript(Transcript::UserPrompt { text, voice, .. }) => {
                Some((text.as_str(), *voice))
            }
            _ => None,
        })
        .collect();
    assert_eq!(prompts, [("human text", Voice::Human)]);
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
        &[],
    )
    .unwrap();
    let (grants_b, cwd_b) = crate::policy::for_workspace(
        crate::policy::Profile::Reasonable,
        &[(dir_b.path().to_path_buf(), false)],
        &scratch,
        &[],
    )
    .unwrap();

    let dir = scratch.test_sibling("exarchate").unwrap();
    let updated_system = format!("rebound-system\n{}", crate::prompt::GRANT_PLACEHOLDER);
    let (folder_host, told) = testkit::test_folder_host(grants_b.clone(), cwd_b, &updated_system);
    let cfg = LaunchConfig {
        folder_host,
        tools: crate::provider::Toolset::offered(false),
        ..LaunchConfig::for_test(&dir)
    };
    let _keep_test_dirs = Arc::clone(&scratch);
    let engine = LaunchEngine::home(
        scratch,
        cwd_a,
        grants_a,
        ral_core::io::terminal::TerminalState::default(),
    )
    .unwrap();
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
    let log_file = host.dir().path().join(crate::record::RECORD);

    host.fleet()
        .exarchate
        .address(root)
        .unwrap()
        .say("turn one")
        .unwrap();
    let first = until_settled(&host, begun(&host));
    assert!(first.iter().any(|r| testkit::answers(r, "turn one ok")));

    let outcome = rebind(&root_of(&host), &told, Survivors::Spare);
    assert_eq!(outcome, RebindOutcome::Rebound);
    let since = testkit::here(&host.fleet().exarchate);
    let recipe = host.fleet().launch.recipe();
    assert!(recipe.template.starts_with("rebound-system"));
    assert_eq!(
        recipe.engine.ceiling, grants_b,
        "later engines boot under the new grants"
    );

    host.fleet()
        .exarchate
        .address(root)
        .unwrap()
        .say("turn two")
        .unwrap();
    let second = until_settled(&host, since);
    assert!(second.iter().any(|r| testkit::answers(r, "turn two ok")));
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

/// Its result goes with the shell; only a command still running holds the folders.
#[test]
fn a_finished_worker_does_not_hold_a_rebind() {
    let (mut root, told) = with_folder_host(TestLaunch {
        definition: testkit::dressed(|_| {}),
        ..TestLaunch::new("system")
    });
    set_provider(
        &mut root,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::tool_calls(vec![ral_call(
                    "w1",
                    "let h = spawn \"done-worker\" { return 7 }",
                )]))
                .then(Reply::text("spawned")),
        ),
    );
    let host = testkit::host(root);
    let root = root_of(&host);
    root.say("start worker").unwrap();
    let _ = until_settled(&host, begun(&host));
    let outcome = ral_core::test_helper::eventually(WAIT, || {
        let outcome = rebind(&root, &told, Survivors::Spare);
        (!matches!(outcome, RebindOutcome::Busy { .. })).then_some(outcome)
    });
    assert_eq!(outcome, Some(RebindOutcome::Rebound));
    assert_eq!(host.end(), Vec::<String>::new());
}

#[test]
fn rebind_engine_spare_busy_checks_workers_and_unjoined_helpers() {
    let (mut root, told) = with_folder_host(TestLaunch {
        definition: testkit::dressed(|rt| {
            rt.install_builtins(testkit::WORKER_REGISTRY_TEST_BUILTINS);
        }),
        ..TestLaunch::new("system")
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
    let root = root_of(&host);
    root.say("start worker").unwrap();
    let _ = until_settled(&host, begun(&host));

    let busy = rebind(&root, &told, Survivors::Spare);
    assert!(
        matches!(busy, RebindOutcome::Busy { ref workers } if workers.iter().any(|w| w.contains("busy-worker"))),
        "expected Busy naming live worker, got {busy:?}"
    );
    let rebound = rebind(&root, &told, Survivors::Stop);
    assert_eq!(rebound, RebindOutcome::Rebound);
    assert_eq!(host.end(), Vec::<String>::new());

    // Helper case: unjoined helper triggers Busy; settled/joined helper is ignored.
    let (root, told) = with_folder_host(TestLaunch::new("system"));
    let child = testkit::marshalled_child(&root, "busy-helper", "`inherit");
    let helper = testkit::launch_child(&root, child, None);
    let host = testkit::host(root);
    let root = root_of(&host);
    let busy = rebind(&root, &told, Survivors::Spare);
    assert!(
        matches!(busy, RebindOutcome::Busy { ref workers } if workers == &["busy-helper"]),
        "expected Busy naming unjoined helper, got {busy:?}"
    );

    host.fleet()
        .exarchate
        .address(helper.id())
        .unwrap()
        .act(UserAction::Command(AgentCommand::Close))
        .unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        let outcome = rebind(&root, &told, Survivors::Spare);
        if !matches!(outcome, RebindOutcome::Busy { .. }) {
            assert_eq!(outcome, RebindOutcome::Rebound);
            break;
        }
        assert!(Instant::now() < deadline, "root did not join the helper");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(host.end(), Vec::<String>::new());
}

#[test]
fn rebind_engine_on_ended_root_returns_ended() {
    let (root, told) = with_folder_host(TestLaunch::new("system"));
    let host = testkit::host(root);
    let root = root_of(&host);
    root.act(UserAction::Command(AgentCommand::Close)).unwrap();
    let deadline = Instant::now() + WAIT;
    while root.is_live() {
        assert!(Instant::now() < deadline, "root did not finish closing");
        std::thread::sleep(Duration::from_millis(5));
    }
    let refused = testkit::withdraw(&root, Survivors::Stop);
    assert!(
        matches!(refused, Err(Declined::Ended(id)) if id == root.id()),
        "{refused:?}"
    );
    assert!(told.try_recv().is_err(), "nothing was rebound");
    assert_eq!(host.end(), Vec::<String>::new());
}

#[test]
fn rebind_engine_ends_a_root_whose_log_refuses_the_new_prompt() {
    let (root, told) = with_folder_host(TestLaunch::new("system"));
    let recorder = root.emitter().clone();
    let host = testkit::host(root);
    let root = root_of(&host);
    // The asking is committed and certified before the log starts refusing.
    let bar = host.fleet().exarchate.bar(root.id());
    testkit::withdraw(&root, Survivors::Stop).unwrap();
    recorder.fail_after(0);
    drop(bar);
    let outcome = told.recv_timeout(WAIT).expect("the root makes the change");
    assert!(
        matches!(&outcome, RebindOutcome::LogRefused(why) if why.contains("injected record write failure")),
        "expected the log failure to be reported as such, got {outcome:?}"
    );
    let deadline = Instant::now() + WAIT;
    while root.is_live() {
        assert!(
            Instant::now() < deadline,
            "a root whose log refused did not end"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let _failures = host.end();
}

#[test]
fn rebind_engine_refuses_multi_root_fleet() {
    let (root, told) = with_folder_host(TestLaunch::new("system"));
    let host = testkit::host(root);
    let _second = open_unnamed(&host, "agent-1");
    let first = root_of(&host);
    let outcome = rebind(&first, &told, Survivors::Stop);
    assert!(
        matches!(&outcome, RebindOutcome::Failed(why) if why.contains("2 roots share this fleet")),
        "expected multi-root refusal, got {outcome:?}"
    );
    assert!(host.directory().selected(first.id()).is_some());
    assert_eq!(host.end(), Vec::<String>::new());
}

#[test]
fn rebind_returns_ended_when_prior_helper_already_recorded_uncertified_teardown() {
    const PRIOR: &str = "agent 'prior-helper' ended without certified engine teardown: survived";
    let (mut root, told) = with_folder_host(TestLaunch::new("system"));
    root.body.failures.push(PRIOR.into());
    let system = root.body.log.context().system().clone();
    let recorder = root.emitter().clone();
    let host = testkit::host(root);
    let root = root_of(&host);
    assert_eq!(
        rebind(&root, &told, Survivors::Spare),
        RebindOutcome::Ended {
            teardown_failures: vec![PRIOR.into()],
        }
    );
    let deadline = Instant::now() + WAIT;
    while root.is_live() {
        assert!(Instant::now() < deadline, "the root did not end");
        std::thread::sleep(Duration::from_millis(5));
    }
    let records = crate::exarchate::commits(&recorder);
    let prompts = records.iter().flat_map(crate::record::Commit::values);
    assert!(
        prompts
            .filter_map(|record| match record {
                Record::Transcript(Transcript::System { text }) => Some(text),
                _ => None,
            })
            .all(|text| *text == *system),
        "a refused rebind records no new prompt"
    );
    let _failures = host.end();
}

#[test]
fn a_launch_failure_reports_what_is_left_of_its_submission() {
    use super::{SubmissionState, before_commit, unwritten};
    use crate::record::recover::Unwritten;

    assert_eq!(before_commit(false, false), None);
    assert_eq!(before_commit(true, false), Some(SubmissionState::NotStaged));
    assert_eq!(before_commit(true, true), Some(SubmissionState::Uncertain));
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
