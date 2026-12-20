use super::*;
use crate::agent::testkit::*;
use crate::bus::Emitter;
use crate::provider::scripted::Script;
use crate::record::{AgentId, AgentLog, Memory, RECORD, Selected, Voice};
#[cfg(unix)]
use crate::record::{Forensic, Record, read_records};
#[cfg(unix)]
use crate::test_helper::{FakeFactory, Guest};
use genai::chat::ChatMessage;
use ral_core::process::SessionScope;
use ral_core::protocol::probe::Grants;
use ral_core::test_access::worker_is_cancelled;
use ral_core::test_helper::absolute;
use std::fs;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;

mod clear;
mod resume;
mod resume_refusals;
mod startup;

fn launch_config(run_dir: &OwnDir, fuel: u32) -> LaunchConfig {
    LaunchConfig {
        system: "system".into(),
        run_dir: run_dir.clone(),
        returns: false,
        admission: Admission::Free,
        helper_idle: HELPER_IDLE,
        max_tokens: None,
        tools: Toolset::offered(false),
        allow_schedule: false,
        resume_on_reset: false,
        disk_warn_bytes: None,
        fuel,
        search: true,
        bureau: Arc::new(crate::provider::Bureau::scripted([])),
        roles: crate::provider::roles::Roles::default(),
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
    assert_eq!(parent.handle.0.fuel, SPAWN_FUEL);
    for _ in 0..3 {
        let child = parent.fresh_child().unwrap();
        assert_eq!(child.handle.0.fuel, SPAWN_FUEL - 1);
    }
    assert_eq!(parent.handle.0.fuel, SPAWN_FUEL);
    let mut chain = vec![parent];
    for expected in (0..SPAWN_FUEL).rev() {
        let child = chain.last().unwrap().fresh_child().unwrap();
        assert_eq!(child.handle.0.fuel, expected);
        chain.push(child);
    }
    assert_eq!(chain.last().unwrap().handle.0.fuel, 0);
}

#[test]
fn fork_inherits_its_provider_independently_of_later_parent_changes() {
    let mut parent = Agent::for_test("system").unwrap();
    set_provider(&mut parent, scripted("p-a", Script::new()));
    let child = parent.fresh_child().unwrap();
    assert_eq!(
        child
            .mailbox
            .transact(|txn| txn.model().name().to_string())
            .unwrap(),
        "p-a"
    );
    set_provider(&mut parent, scripted("p-b", Script::new()));
    assert_eq!(
        parent
            .mailbox
            .transact(|txn| txn.model().name().to_string())
            .unwrap(),
        "p-b"
    );
    assert_eq!(
        child
            .mailbox
            .transact(|txn| txn.model().name().to_string())
            .unwrap(),
        "p-a"
    );
}

#[test]
fn mnemon_root_imports_context_withholds_reply_and_resumes() {
    let mut parent = trunk(false);
    {
        let log = &mut parent.body.log;
        log.append_user("what did we learn?".into(), None, Voice::Human, None)
            .unwrap();
        log.append_assistant(ChatMessage::assistant("the invariant matters"), None)
            .unwrap();
    }
    let child =
        crate::agent::testkit::human_child(&parent, Memory::Mnemon, Some("fork".into())).unwrap();
    let view = serde_json::to_string(&child.rendered_messages()).unwrap();
    assert!(view.contains("what did we learn?"));
    assert!(view.contains("the invariant matters"));
    assert!(view.rfind("the invariant matters") > view.rfind("what did we learn?"));
    assert!(
        !child
            .handle
            .0
            .address
            .transact(|txn| txn.mail().returns())
            .unwrap()
    );
    assert!(child.handle.parent().is_none());
    assert_eq!(
        child.engine().read(|t| t.grants()).unwrap(),
        parent.engine().read(|t| t.grants()).unwrap()
    );
    assert_eq!(child.handle.0.fuel, parent.handle.0.fuel);
    let sessions = parent.fleet.launch.sessions_root.clone();
    let live = AgentLog::human_children(&sessions).unwrap();
    let names: Vec<_> = live.iter().map(|(_, name, _)| name.as_str()).collect();
    assert_eq!(names, ["main", "fork"]);
    let id = child.id();
    let before = child.rendered_messages();
    drop(child);
    let (resumed, _, _, _) = AgentLog::reopen(
        &sessions,
        id,
        parent.body.client.selected(),
        false,
        parent.body.log.context().system(),
        crate::app::now_unix_ms(),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_vec(&resumed.context().rendered()).unwrap(),
        serde_json::to_vec(&before).unwrap()
    );
}

#[test]
fn a_closed_root_is_not_resumable() {
    let session = Agent::for_test("system").unwrap();
    let fleet = session.fleet.clone();
    let sessions = &fleet.launch.sessions_root;
    assert_eq!(AgentLog::human_children(sessions).unwrap().len(), 1);
    session
        .handle()
        .command(crate::bus::Command::Rewrite(crate::bus::Rewrite::Close))
        .unwrap();
    let (emit, _rx) = crate::bus::dummy_emitter();
    assert_eq!(session.run(&emit).failures, [] as [String; 0]);
    assert_eq!(AgentLog::human_children(sessions).unwrap(), vec![]);
}

#[test]
fn agent_drop_cancels_its_own_unclosed_workers() {
    let mut agent =
        dressed_trunk(|runtime| runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS));
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, agent.id());
    agent.ral(
        &SessionScope::default().child(),
        "spawn \"blocker\" { test-clear-block-forever }",
        30,
        &emit,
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
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    session.ral(
        &SessionScope::default().child(),
        "let pre_clear_x = 1",
        5,
        &emit,
    );
    session.clear().unwrap();
    assert!(!scope_has(&mut session, "pre_clear_x"));
}

#[test]
fn fork_child_inherited_scratch_is_baseline() {
    let mut session = Agent::for_test("system").unwrap();
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    session.ral(
        &SessionScope::default().child(),
        "let parent_scratch = 1",
        5,
        &emit,
    );
    let mut child = marshalled_child(&session, "child", "`inherit");
    assert!(scope_has(&mut child, "parent_scratch"));
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, child.id());
    for _ in 0..(crate::shell_eval::BINDING_IDLE_CALLS + 5) {
        child.ral(
            &SessionScope::default().child(),
            "let _child_spin = 0",
            5,
            &emit,
        );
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
        let (emit, _rx) = crate::bus::dummy_emitter();
        for _ in 0..2 {
            let result = session.ral(&SessionScope::default().child(), "cd .", 5, &emit);
            assert!(
                result.failed && result.text.contains("denied"),
                "{}",
                result.text
            );
        }
        let result = session.ral(&SessionScope::default().child(), "$[1 + 1]", 5, &emit);
        assert!(
            !result.failed && result.text.contains("VALUE:\n2"),
            "{}",
            result.text
        );
    };
    check(&mut session);
    session.clear().unwrap();
    check(&mut session);
    let mut root =
        crate::agent::testkit::human_child(&session, Memory::Amnemon, Some("new-root".into()))
            .unwrap();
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
    let (emit, _rx) = crate::bus::dummy_emitter();
    let result = child.ral(
        &SessionScope::default().child(),
        &format!("view-text '{}' 1 2", shown(&b)),
        5,
        &emit,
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
    let handle = agent.handle();
    let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _agent = agent;
        panic!("unwind the owner");
    }));
    assert!(unwind.is_err());
    assert!(!handle.is_live());
}

#[test]
fn failed_inherited_opening_never_assembles_or_binds_a_child() {
    use crate::record::Record;
    use ral_core::fact::Reason;

    let mut parent = trunk(false);
    parent
        .body
        .log
        .append_user("ancestor".into(), None, Voice::Human, None)
        .unwrap();
    parent
        .body
        .log
        .append_assistant(ChatMessage::assistant("answer"), None)
        .unwrap();
    let inherited = parent.body.log.inherited_context();
    let source = parent.log_dir().path().join(RECORD);
    let moved = parent.log_dir().path().join("ancestor-unavailable");
    fs::rename(&source, &moved).unwrap();
    let fleet = &parent.fleet;
    let name = fleet.registry.name("unopened").unwrap();
    let recipe = fleet.launch.recipe();
    let engine = fleet
        .launch
        .location
        .make(Origin::Fresh(ral_core::protocol::FreshSession {
            console: false,
            ..recipe.engine
        }))
        .unwrap();
    let error = Agent::born(
        fleet,
        Parent::Agent(&parent.handle, parent.mailbox.home().child()),
        name,
        engine,
        &recipe.template,
        parent.body.client.clone(),
        Some(inherited),
    )
    .err()
    .expect("the inherited ancestor cannot be opened");
    fs::rename(&moved, &source).unwrap();

    let Reason::Host(host) = &error.reason else {
        panic!("expected host refusal, got {:?}", error.reason);
    };
    assert_eq!(host.host(), "exarch");
    let expected_prefix = format!(
        "context: turn 1 could not be read back from {} (source agent {}): ",
        ral_core::text::quote_native(source.as_os_str()),
        parent.id().get(),
    );
    assert!(
        host.message().starts_with(&expected_prefix)
            && host.message().ends_with("no such file or directory"),
        "got: {}",
        host.message(),
    );
    assert_eq!(
        host.advice(),
        [
            "check that the recorded session file is present, readable, and unchanged; was its directory moved, copied or edited?"
        ]
    );
    assert!(error.context().unwrap().contains("unopened"));
    assert_eq!(error.hints(), []);
    assert!(fleet.registry.resolve("unopened").is_none());
    assert!(
        fleet.registry.name("unopened").is_ok(),
        "failed construction releases its reservation"
    );
    assert!(parent.body.nursery.named("unopened").is_none());
    let orphan = AgentLog::session_ids(&fleet.launch.sessions_root)
        .unwrap()
        .into_iter()
        .find(|id| *id != parent.id())
        .unwrap();
    let prefix = crate::record::read_records(
        &fleet
            .launch
            .sessions_root
            .path()
            .join(orphan.to_string())
            .join(RECORD),
    )
    .unwrap();
    assert!(matches!(prefix.as_slice(), [
        Record::Control(crate::record::Control::SessionStarted(started)),
        Record::Transcript(crate::record::Transcript::Inherited { .. }),
        Record::Transcript(crate::record::Transcript::System { .. }),
    ] if started.name == "unopened"));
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
    let (emit, _rx) = crate::bus::dummy_emitter();
    let cd = parent.ral(
        &SessionScope::default().child(),
        &format!("cd {}", ral_core::syntax::quote_word(&dir(&files[1]))),
        5,
        &emit,
    );
    assert!(!cd.failed, "{}", cd.text);
    let grant = format!("`restrict [fs: [read: [`absolute '{}']]]", dir(&files[0]));
    marshalled_child(parent, "helper", &grant)
}

/// How many forensics in the record at `path` pass `test`.
#[cfg(unix)]
fn forensics(path: &Path, test: impl Fn(&Forensic) -> bool) -> usize {
    read_records(path)
        .unwrap()
        .iter()
        .filter(|record| matches!(record, Record::Forensic(forensic) if test(forensic)))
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
    let (mut parent, _scratch) = Agent::wire_for_test(
        TestLaunch {
            returns: false,
            fuel: 3,
            ..TestLaunch::new("system")
        },
        factory.engine().unwrap(),
        factory.clone(),
    );
    let mut helper = narrowed_helper(&mut parent, &files);
    close_exchange(&mut helper, "kept-question", "kept-answer");
    let (emit, _rx) = crate::bus::dummy_emitter();
    let pin = helper.ral(
        &SessionScope::default().child(),
        r#"exarch-pins `set [key: "goal", body: `text [spans: [[text: "wire-pin"]]]]"#,
        5,
        &emit,
    );
    assert!(!pin.failed, "{}", pin.text);
    schedule(
        &mut helper,
        crate::schedule::Trigger::After(Duration::from_hours(1)),
        "ping".into(),
        "ping".into(),
    );
    let record = helper.log_dir().path().join(RECORD);
    factory.before_reap(move || {
        assert_eq!(
            forensics(&record, |f| matches!(f, Forensic::EngineReplacing { .. })),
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
    let (mut root, _scratch) = Agent::wire_for_test(
        TestLaunch {
            returns: false,
            fuel: 0,
            ..TestLaunch::new("system")
        },
        outgoing.engine().unwrap(),
        factory.clone(),
    );
    let record = root.log_dir().path().join(RECORD);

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
    drop(root);
    let teardown = forensics(&record, |f| matches!(f, Forensic::TeardownFailed { .. }));
    let disconnected = forensics(&record, |f| {
        matches!(f, Forensic::EngineDisconnected { .. })
    });
    assert_eq!((teardown, disconnected), (1, 1));
}
