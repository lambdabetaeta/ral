use super::*;
use crate::agent::SPAWN_FUEL;
use crate::agent::testkit::*;
use crate::provider::scripted::Script;
use crate::record::{AgentId, Cause, Forensic, Lineage, Memory, RECORD, Record};
#[cfg(unix)]
use crate::test_helper::{FakeFactory, Guest};
#[cfg(unix)]
use ral_core::carrier::Disconnect;
use ral_core::process::SessionScope;
use ral_core::protocol::probe::Grants;
use ral_core::test_access::worker_is_cancelled;
use ral_core::test_helper::absolute;
use std::fs;
use std::path::PathBuf;

mod clear;
mod resume;
mod resume_refusals;
mod startup;

fn launch_config(run_dir: &OwnDir, fuel: u32) -> LaunchConfig {
    LaunchConfig {
        admission: Admission::Free,
        tools: Toolset::offered(false),
        fuel,
        search: true,
        ..LaunchConfig::for_test(run_dir)
    }
}

fn identity_engine(tag: &str) -> LaunchEngine {
    LaunchEngine::Identity {
        scratch: Arc::new(Scratch::for_test(crate::app::EXARCH, tag).expect("scratch")),
        cwd: ral_core::host::cwd().expect("test process has a cwd"),
        grants: GrantStack::default(),
        terminal: ral_core::io::terminal::TerminalState::default(),
    }
}

#[test]
fn fork_inherits_host_builtins() {
    let names = |session: &Agent| session.engine().read(|t| t.builtin_names()).unwrap();
    let session = Agent::for_test("system").unwrap();
    assert!(names(&session).iter().any(|n| n == "view-text"));
    let child = names(&session.fresh_child().expect("fresh child"));
    for name in ["view-text", "grep-files", "edit-hash", "explore-dir"] {
        assert!(
            child.iter().any(|n| n == name),
            "the child inherits `{name}`"
        );
    }
}

#[test]
fn fork_fans_out_without_spending_the_parents_fuel() {
    let parent = Agent::for_test("system").unwrap();
    assert_eq!(parent.address().fuel(), SPAWN_FUEL);
    let siblings: [_; 3] = std::array::from_fn(|_| parent.fresh_child().unwrap());
    assert!(
        siblings
            .iter()
            .all(|child| child.address().fuel() == SPAWN_FUEL - 1)
    );
    assert_eq!(parent.address().fuel(), SPAWN_FUEL);
    let mut chain = vec![parent];
    for expected in (0..SPAWN_FUEL).rev() {
        let child = chain.last().unwrap().fresh_child().unwrap();
        assert_eq!(child.address().fuel(), expected);
        chain.push(child);
    }
    assert_eq!(chain.last().unwrap().address().fuel(), 0);
}

#[test]
fn fork_inherits_its_provider_independently_of_later_parent_changes() {
    let mut parent = Agent::for_test("system").unwrap();
    set_provider(&mut parent, scripted("p-a", Script::new()));
    let child = parent.fresh_child().unwrap();
    assert_eq!(
        child
            .address()
            .inspect(|view| view.model().name().to_string())
            .unwrap(),
        "p-a"
    );
    set_provider(&mut parent, scripted("p-b", Script::new()));
    assert_eq!(
        parent
            .address()
            .inspect(|view| view.model().name().to_string())
            .unwrap(),
        "p-b"
    );
    assert_eq!(
        child
            .address()
            .inspect(|view| view.model().name().to_string())
            .unwrap(),
        "p-a"
    );
}

#[test]
fn branch_is_an_independent_root_whose_inherited_context_survives_resume() {
    let dir = tmp("resume-branch");
    let mut parent = resume::founded(&dir, "resume-branch");
    close_exchange(&mut parent, "what did we learn?", "the invariant matters");
    let branch = human_child(&mut parent, Memory::Mnemon, Some("fork".into())).unwrap();
    let before = branch.rendered_messages();
    let view = serde_json::to_string(&before).unwrap();
    assert!(view.contains("what did we learn?"));
    assert!(view.contains("the invariant matters"));
    assert!(view.rfind("the invariant matters") > view.rfind("what did we learn?"));
    assert!(branch.address().parent().is_none());
    let written = branch.fleet.log.written().unwrap();
    branch
        .address()
        .deliver_report(crate::record::Status::Replied(
            ral_core::data::FOValue::Unit,
        ))
        .unwrap();
    assert_eq!(
        branch.fleet.log.written().unwrap(),
        written,
        "an unstaged root cannot publish a reply"
    );
    assert_eq!(
        branch.engine().read(|t| t.grants()).unwrap(),
        parent.engine().read(|t| t.grants()).unwrap()
    );
    assert_eq!(branch.address().fuel(), parent.address().fuel());
    let (actor, id) = (parent.id(), branch.id());
    assert_eq!(actor, FIRST_ID);
    drop((branch, parent));

    let host = resume::resume(&dir, "resume-branch");
    assert_eq!(host.end(), [] as [String; 0]);
    let tree = resume::scan_run(&dir);
    let node = tree.forest.get(id).unwrap();
    assert_eq!(node.lineage, Lineage::Branch { actor });
    assert_eq!(node.root, id);
    assert!(node.is_open());
    let after = tree.agents[&id].context.as_ref().unwrap().rendered();
    assert_eq!(
        serde_json::to_vec(&after[..before.len()]).unwrap(),
        serde_json::to_vec(&before).unwrap()
    );
}

#[test]
fn close_command_durably_closes_the_root_before_it_retires() {
    use crate::record::Control;

    let mut session = Agent::for_test("system").unwrap();
    let id = session.id();
    let command = session
        .address()
        .command(crate::bus::Command::Rewrite(crate::bus::Rewrite::Close))
        .unwrap();
    assert_eq!(session.run(), Cause::Ended);
    assert!(session.seam().is_synced());
    let close = crate::bus::commits(session.seam()).pop().unwrap();
    assert!(matches!(close.values().as_slice(), [
        Record::Control(Control::Taken { posts }),
        Record::Control(Control::SessionClosed),
    ] if posts.iter().copied().eq([command])));
    let tree = resume::scan_run(session.run_dir());
    assert!(!tree.forest.get(id).unwrap().is_open());
    assert!(tree.agents[&id].context.is_none());
    assert_eq!(session.teardown().failures, [] as [String; 0]);
}

#[test]
fn agent_drop_cancels_its_own_unclosed_workers() {
    let mut agent =
        dressed_trunk(|runtime| runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS));
    agent.ral(
        &SessionScope::default().child(),
        "spawn \"blocker\" { test-clear-block-forever }",
        30,
    );
    let entries = workers(&agent);
    assert_eq!(entries.len(), 1);
    assert!(!worker_is_cancelled(&entries[0].handle));
    drop(agent);
    assert!(worker_is_cancelled(&entries[0].handle));
}

#[test]
fn clear_reseals_baseline_and_forgets_ledger() {
    let mut session = Agent::for_test("system").unwrap();
    session.ral(&SessionScope::default().child(), "let pre_clear_x = 1", 5);
    session.clear().unwrap();
    assert!(!scope_has(&mut session, "pre_clear_x"));
}

#[test]
fn fork_child_inherited_scratch_is_baseline() {
    let mut session = Agent::for_test("system").unwrap();
    session.ral(
        &SessionScope::default().child(),
        "let parent_scratch = 1",
        5,
    );
    let mut child = marshalled_child(&session, "child", "`inherit");
    assert!(scope_has(&mut child, "parent_scratch"));
    for _ in 0..(crate::shell_eval::BINDING_IDLE_CALLS + 5) {
        child.ral(&SessionScope::default().child(), "let _child_spin = 0", 5);
    }
    assert!(scope_has(&mut child, "parent_scratch"));
}

#[test]
fn a_root_runs_under_its_launch_grants() {
    use ral_core::authority::grant::value::{FsTable, Grant};
    let cwd = ral_core::host::cwd().unwrap();
    let grants = ral_core::test_helper::stack([ral_core::test_helper::layer(Grant {
        shell: Some(std::collections::BTreeSet::new()),
        fs: Some(FsTable {
            read: vec![absolute(cwd.as_path())],
            ..FsTable::default()
        }),
        ..Grant::default()
    })]);
    let mut session = Agent::for_test_with(TestLaunch {
        grants,
        ..TestLaunch::new("system")
    })
    .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("file"), "hidden").unwrap();
    let check = |session: &mut Agent| {
        assert_eq!(
            session
                .engine()
                .read(|t| t.path_entries(tmp.path().to_str().unwrap()))
                .unwrap(),
            [] as [ral_core::protocol::probe::PathEntry; 0]
        );
        for _ in 0..2 {
            let result = session.ral(&SessionScope::default().child(), "cd .", 5);
            assert!(
                result.failed && result.text.contains("denied"),
                "{}",
                result.text
            );
        }
        let result = session.ral(&SessionScope::default().child(), "$[1 + 1]", 5);
        assert!(
            !result.failed && result.text.contains("VALUE:\n2"),
            "{}",
            result.text
        );
    };
    check(&mut session);
    session.clear().unwrap();
    check(&mut session);
    let mut root = human_child(&mut session, Memory::Amnemon, Some("new-root".into())).unwrap();
    check(&mut root);
}

#[test]
fn a_child_gets_parent_meet_narrowing_without_replay_at_any_depth() {
    use ral_core::authority::grant::value::{ExecTable, FsTable, Grant, Target};
    use ral_core::path::shown;
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("a");
    let b = tmp.path().join("b");
    fs::write(&a, "a").unwrap();
    fs::write(&b, "child-readable-b").unwrap();
    let cwd = ral_core::host::cwd().unwrap();
    let here = absolute(cwd.as_path());
    let a_path = absolute(&a);
    let b_path = absolute(&b);
    let runtime = crate::shell_eval::builtins::host_surface()
        .runtime(ral_core::io::terminal::TerminalState::default())
        .unwrap();
    let explicit_reads = ral_core::test_helper::stack([ral_core::test_helper::layer(Grant {
        fs: Some(FsTable {
            read: vec![here.clone()],
            ..FsTable::default()
        }),
        ..Grant::default()
    })]);
    for path in [&a, &b] {
        assert!(
            !explicit_reads.admits_fs(
                runtime.baseline(),
                ral_core::authority::policy::FsOp::Read,
                &ral_core::test_helper::trace(path)
            ),
            "{}",
            shown(path)
        );
    }
    let mut grants = ral_core::test_helper::stack([ral_core::test_helper::layer(Grant {
        exec: Some(ExecTable {
            allow: vec![Target::File(a_path.clone()), Target::File(b_path.clone())],
            ..ExecTable::default()
        }),
        fs: Some(FsTable {
            read: vec![here.clone()],
            ..FsTable::default()
        }),
        ..Grant::default()
    })]);
    let parent = Agent::for_test_with(TestLaunch {
        grants: grants.clone(),
        ..TestLaunch::new("system")
    })
    .unwrap();
    assert_eq!(
        parent.engine().read(|t| t.grants()).unwrap(),
        Grants::of(&grants)
    );
    let c = format!(
        "`restrict [exec: [allow: [`absolute '{}']], fs: [read: [`cwd ., `absolute '{}']]]",
        shown(&a),
        shown(&b)
    );
    let mut child = marshalled_child(&parent, "child", &c);
    grants.push(ral_core::test_helper::layer(Grant {
        exec: Some(ExecTable {
            allow: vec![Target::File(a_path)],
            ..ExecTable::default()
        }),
        fs: Some(FsTable {
            read: vec![here, b_path],
            ..FsTable::default()
        }),
        ..Grant::default()
    }));
    assert_eq!(
        child.engine().read(|t| t.grants()).unwrap(),
        Grants::of(&grants)
    );
    let result = child.ral(
        &SessionScope::default().child(),
        &format!("view-text '{}' 1 2", shown(&b)),
        5,
    );
    assert!(
        !result.failed && result.text.contains("child-readable-b"),
        "{}",
        result.text
    );
    let grandchild = marshalled_child(&child, "grandchild", "`restrict [shell: []]");
    grants.push(ral_core::test_helper::layer(Grant {
        shell: Some(std::collections::BTreeSet::new()),
        ..Grant::default()
    }));
    assert_eq!(
        grandchild.engine().read(|t| t.grants()).unwrap(),
        Grants::of(&grants)
    );
}

#[test]
fn unwind_ends_non_owing_agents_with_schedules() {
    let mut agent = trunk(false);
    crate::agent::testkit::schedule(
        &mut agent,
        crate::schedule::Trigger::After(std::time::Duration::from_hours(1)),
        "ping".into(),
        "ping".into(),
    );
    let handle = agent.address().clone();
    let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _agent = agent;
        panic!("unwind the owner");
    }));
    assert!(unwind.is_err());
    assert!(!handle.is_live());
}

#[test]
fn a_fork_inherits_from_memory_without_reading_the_record() {
    use crate::bus::{Command, Read};

    let mut parent = trunk(false);
    close_exchange(&mut parent, "ancestor", "answer");
    let post = parent
        .address()
        .command(Command::Read(Read::Hatch {
            memory: Memory::Mnemon,
            name: Some("branch".into()),
        }))
        .unwrap();
    let run = parent.run_dir().clone();
    let before = run.read(RECORD).unwrap();
    let source = run.path().join(RECORD);
    let moved = run.path().join("ancestor-unavailable");
    let result = {
        let mut hand = parent.mailbox.drain();
        fs::rename(&source, &moved).unwrap();
        let result = crate::agent::command::take_command(
            &mut hand,
            &mut parent.body,
            &parent.state,
            &parent.fleet,
        );
        fs::rename(&moved, &source).unwrap();
        result
    };
    assert!(matches!(result, Ok(None)), "the hatch is taken whole");
    assert!(parent.address().is_live());
    let child = parent
        .fleet
        .registry
        .resolve("branch")
        .expect("the hatch starts a root")
        .id();
    parent.fleet.registry.exit_root(child, Cause::Ended);
    assert_eq!(parent.fleet.join_children(), [] as [String; 0]);
    let after = run.read(RECORD).unwrap();
    assert!(after.len() > before.len() && after.starts_with(&before));
    let tree = resume::scan_run(&run);
    assert!(
        tree.agents[&parent.id()]
            .control
            .mail()
            .post(post)
            .is_none()
    );
    let inherited = tree.agents[&child]
        .context
        .as_ref()
        .expect("an open newborn has a context")
        .rendered();
    let texts: Vec<_> = inherited
        .iter()
        .filter_map(|message| message.content.first_text())
        .collect();
    assert_eq!(texts, ["ancestor", "answer"]);
}

/// Two dirs holding `a.txt` ("alpha") and `b.txt` ("beta").
fn two_dirs() -> (tempfile::TempDir, [PathBuf; 2]) {
    let tmp = tempfile::tempdir().unwrap();
    let files = [("a", "alpha"), ("b", "beta")].map(|(name, text)| {
        let file = tmp.path().join(name).join(format!("{name}.txt"));
        fs::create_dir(file.parent().unwrap()).unwrap();
        fs::write(&file, text).unwrap();
        file
    });
    (tmp, files)
}

/// A helper that may read only `files[0]`'s dir, marshalled from `parent`
/// once it has moved into `files[1]`'s.
#[cfg(unix)]
fn narrowed_helper(parent: &mut Agent, files: &[PathBuf; 2]) -> Agent {
    let dir = |file: &PathBuf| ral_core::path::shown(file.parent().unwrap());
    let cd = parent.ral(
        &SessionScope::default().child(),
        &format!("cd {}", ral_core::syntax::quote_word(&dir(&files[1]))),
        5,
    );
    assert!(!cd.failed, "{}", cd.text);
    let grant = format!("`restrict [fs: [read: [`absolute '{}']]]", dir(&files[0]));
    marshalled_child(parent, "helper", &grant)
}

fn forensics(seam: &crate::bus::Emitter, test: impl Fn(&Forensic) -> bool) -> usize {
    crate::bus::commits(seam)
        .iter()
        .flat_map(|commit| commit.records().iter())
        .filter(|row| matches!(row.value(), Record::Forensic(forensic) if test(forensic)))
        .count()
}

#[cfg(unix)]
fn disconnect(agent: &Agent) -> Disconnect {
    use ral_core::fact::{ConnectionClosed, ConnectionFailure};

    agent
        .engine()
        .transport()
        .disconnect(Disconnect::Lost(ConnectionFailure::Closed(
            ConnectionClosed::TransportDropped,
        )))
}

#[cfg(unix)]
#[test]
fn narrowed_wire_helper_replacement_syncs_forensic_before_reap_and_preserves_grants() {
    let (_tmp, files) = two_dirs();
    let factory = FakeFactory::new(Guest::Spawns);
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = false;
    launch.policy.fuel = 3;
    let (mut parent, _scratch) =
        Agent::wire_for_test(launch, factory.engine().unwrap(), factory.clone());
    let mut helper = narrowed_helper(&mut parent, &files);
    close_exchange(&mut helper, "kept-question", "kept-answer");
    let pin = helper.ral(
        &SessionScope::default().child(),
        r#"exarch-pins `set [key: "goal", body: `text [spans: [[text: "wire-pin"]]]]"#,
        5,
    );
    assert!(!pin.failed, "{}", pin.text);
    schedule(
        &mut helper,
        crate::schedule::Trigger::After(Duration::from_hours(1)),
        "ping".into(),
        "ping".into(),
    );
    let seam = helper.seam().clone();
    factory.before_reap(move || {
        assert!(seam.is_synced());
        assert_eq!(
            forensics(&seam, |f| matches!(f, Forensic::EngineReplacing { .. })),
            1,
            "EngineReplacing is synced before the outgoing engine is reaped"
        );
    });

    helper.replace_engine(disconnect(&helper)).unwrap();

    assert_eq!(factory.reaped(), 1);
    assert_eq!(helper.generation(), 1);
    assert!(view_text(&mut helper, &files[0]).unwrap().contains("alpha"));
    let denied = view_text(&mut helper, &files[1]).unwrap_err();
    assert!(denied.contains("does not allow read access"), "{denied}");
    assert!(helper.body.pins.contains_key("goal"));
    assert_eq!(schedules(&helper).len(), 1);
    let transcript = serde_json::to_string(&helper.rendered_messages()).unwrap();
    assert!(transcript.contains("kept-question"), "{transcript}");
}

#[cfg(unix)]
#[test]
fn uncertified_wire_reap_refuses_replacement_and_ends_cleanly() {
    let outgoing = FakeFactory::new(Guest::Lingers);
    let factory = FakeFactory::new(Guest::Spawns);
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = false;
    launch.policy.fuel = 0;
    let (mut root, _scratch) =
        Agent::wire_for_test(launch, outgoing.engine().unwrap(), factory.clone());
    let seam = root.seam().clone();

    let _ = root
        .replace_engine(disconnect(&root))
        .expect_err("an uncertified reap refuses replacement");

    assert_eq!(factory.dialled(), 1, "a successor was booted");
    assert!(
        matches!(
            root.state,
            EngineState::Lost(crate::agent::Loss::Disconnected(_))
        ),
        "and never installed"
    );
    assert_eq!(root.generation(), 1, "the old generation remains fenced");
    root.end_after_work(Cause::Ended);
    assert!(!root.address().is_live());
    assert!(seam.closed_at().is_none(), "terminal loss cuts the root");
    assert_eq!(root.teardown().failures.len(), 1);
    assert_eq!(outgoing.reaped(), 1);
    let teardown = forensics(&seam, |f| matches!(f, Forensic::TeardownFailed { .. }));
    let disconnected = forensics(&seam, |f| matches!(f, Forensic::EngineDisconnected { .. }));
    assert_eq!((teardown, disconnected), (1, 1));
}
