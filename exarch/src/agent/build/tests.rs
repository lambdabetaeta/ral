use super::*;
use crate::agent::testkit::*;
use crate::bus::Emitter;
use crate::provider::scripted::Script;
use crate::record::read_records;
use crate::record::{AgentId, AgentLog, Forensic, Memory, RECORD, Record, Selected, Voice};
#[cfg(unix)]
use crate::test_helper::{FakeFactory, Guest};
use genai::chat::ChatMessage;
use ral_core::fact::{ConnectionClosed, ProtocolPeer};
use ral_core::process::DurableRoot;
use ral_core::protocol::probe::Grants;
use std::fs;
use std::path::{Path, PathBuf};

mod clear;
mod founding;
mod resume;
mod resume_refusals;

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
        log.append_assistant(
            ChatMessage::assistant("the invariant matters"),
            vec![],
            None,
        )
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
    let mut session = Agent::for_test("system").unwrap();
    let sessions = session.fleet.launch.sessions_root.clone();
    assert_eq!(AgentLog::human_children(&sessions).unwrap().len(), 1);
    let (emit, _rx) = crate::bus::dummy_emitter();
    assert!(
        session
            .rewrite(&crate::bus::Rewrite::Close, &emit)
            .is_break()
    );
    assert_eq!(AgentLog::human_children(&sessions).unwrap(), vec![]);
}

#[test]
fn a_reborn_engine_carries_the_life() {
    use ral_core::carrier::{Severed, Transport as _};
    let mut session = Agent::for_test("system").unwrap();
    let outgoing = Arc::clone(session.engine().identity());
    session.clear().unwrap();
    assert!(session.handle().is_live());
    outgoing.sever(Severed::Closed(
        ral_core::fact::ConnectionClosed::TransportDropped,
    ));
    assert!(
        session.handle().is_live(),
        "the outgoing engine does not hold the agent's life"
    );
    session.engine().transport().sever(Severed::Closed(
        ral_core::fact::ConnectionClosed::TransportDropped,
    ));
    assert!(
        session.handle().is_live(),
        "an engine transport is unbound from the agent's life"
    );
}

#[test]
fn agent_drop_cancels_its_own_unclosed_workers() {
    let mut agent =
        dressed_trunk(|runtime| runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS));
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, agent.id());
    agent.ral(
        &DurableRoot::default().child(),
        "spawn \"blocker\" { test-clear-block-forever }",
        30,
        &emit,
    );
    let entries = workers(&agent);
    assert_eq!(entries.len(), 1);
    assert!(!entries[0].handle.home.is_cancelled());
    drop(agent);
    assert!(entries[0].handle.home.is_cancelled());
}

#[test]
fn clear_reseals_baseline_and_forgets_ledger() {
    let mut session = Agent::for_test("system").unwrap();
    let (tx, _rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    session.ral(
        &DurableRoot::default().child(),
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
        &DurableRoot::default().child(),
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
            &DurableRoot::default().child(),
            "let _child_spin = 0",
            5,
            &emit,
        );
    }
    assert!(scope_has(&mut child, "parent_scratch"));
}

#[test]
fn a_root_runs_under_its_launch_grants() {
    use ral_core::authority::policy::{Capabilities, FsPolicy};
    use ral_core::path::FrozenPath;
    let cwd = ral_core::host::cwd().unwrap();
    let grants = ral_core::test_helper::stack([ral_core::test_helper::layer(Capabilities {
        shell: Some(std::collections::BTreeSet::new()),
        fs: Some(FsPolicy {
            read_prefixes: vec![FrozenPath::freeze(cwd.as_path()).unwrap()],
            ..FsPolicy::default()
        }),
        ..Capabilities::default()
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
            let result = session.ral(&DurableRoot::default().child(), "cd .", 5, &emit);
            assert!(
                result.failed && result.text.contains("denied"),
                "{}",
                result.text
            );
        }
        let result = session.ral(&DurableRoot::default().child(), "$[1 + 1]", 5, &emit);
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
    use ral_core::authority::policy::{Capabilities, ExecGrant, ExecKey, FsPolicy};
    use ral_core::path::{FrozenPath, shown};
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("a");
    let b = tmp.path().join("b");
    fs::write(&a, "a").unwrap();
    fs::write(&b, "child-readable-b").unwrap();
    let cwd = ral_core::host::cwd().unwrap();
    let here = FrozenPath::freeze(cwd.as_path()).unwrap();
    let a_path = FrozenPath::freeze(&a).unwrap();
    let b_path = FrozenPath::freeze(&b).unwrap();
    let runtime = crate::shell_eval::builtins::host_surface()
        .runtime(ral_core::io::terminal::TerminalState::default())
        .unwrap();
    let explicit_reads =
        ral_core::test_helper::stack([ral_core::test_helper::layer(Capabilities {
            fs: Some(FsPolicy {
                read_prefixes: vec![here.clone()],
                ..FsPolicy::default()
            }),
            ..Capabilities::default()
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
    let mut grants = ral_core::test_helper::stack([ral_core::test_helper::layer(Capabilities {
        exec: Some(ExecGrant::of(
            [ExecKey::Path(a_path.clone()), ExecKey::Path(b_path.clone())],
            [],
        )),
        fs: Some(FsPolicy {
            read_prefixes: vec![here.clone()],
            ..FsPolicy::default()
        }),
        ..Capabilities::default()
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
    grants.push(ral_core::test_helper::layer(Capabilities {
        exec: Some(ExecGrant::of([ExecKey::Path(a_path)], [])),
        fs: Some(FsPolicy {
            read_prefixes: vec![here, b_path],
            ..FsPolicy::default()
        }),
        ..Capabilities::default()
    }));
    assert_eq!(
        child.engine().read(|t| t.grants()).unwrap(),
        Grants::of(&grants)
    );
    let (emit, _rx) = crate::bus::dummy_emitter();
    let result = child.ral(
        &DurableRoot::default().child(),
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
    grants.push(ral_core::test_helper::layer(Capabilities {
        shell: Some(std::collections::BTreeSet::new()),
        ..Capabilities::default()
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
    use ral_core::carrier::Transport as _;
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
        .append_assistant(ChatMessage::assistant("answer"), vec![], None)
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
        .make(Origin::Recipe(recipe.engine.with_console(false)))
        .unwrap();
    let transport = Arc::clone(engine.identity());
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
    ] if started.name == "unopened"));
    assert!(
        transport.session_ended().unwrap().is_some(),
        "failed birth retired its UninstalledEngine before returning"
    );
}

/// Two dirs holding `a.txt` ("alpha") and `b.txt` ("beta"), and a grant to
/// `cd` and to read both and the cwd.
fn two_dirs() -> (tempfile::TempDir, [PathBuf; 2], GrantStack) {
    use ral_core::authority::policy::{Capabilities, FsPolicy, ShellVerb};
    use ral_core::path::FrozenPath;
    let tmp = tempfile::tempdir().unwrap();
    let files = [("a", "alpha"), ("b", "beta")].map(|(name, text)| {
        let file = tmp.path().join(name).join(format!("{name}.txt"));
        fs::create_dir(file.parent().unwrap()).unwrap();
        fs::write(&file, text).unwrap();
        file
    });
    let cwd = ral_core::host::cwd().unwrap();
    let readable = [
        cwd.as_path(),
        files[0].parent().unwrap(),
        files[1].parent().unwrap(),
    ];
    let grants = ral_core::test_helper::stack([ral_core::test_helper::layer(Capabilities {
        shell: Some([ShellVerb::Chdir].into()),
        fs: Some(FsPolicy {
            read_prefixes: readable.map(|dir| FrozenPath::freeze(dir).unwrap()).into(),
            ..FsPolicy::default()
        }),
        ..Capabilities::default()
    })]);
    (tmp, files, grants)
}

/// A helper that may read only `files[0]`'s dir, marshalled from `parent`
/// once it has moved into `files[1]`'s.
fn narrowed_helper(parent: &mut Agent, files: &[PathBuf; 2]) -> Agent {
    let dir = |file: &PathBuf| ral_core::path::shown(file.parent().unwrap());
    let (emit, _rx) = crate::bus::dummy_emitter();
    let cd = parent.ral(
        &DurableRoot::default().child(),
        &format!("cd {}", ral_core::syntax::quote_word(&dir(&files[1]))),
        5,
        &emit,
    );
    assert!(!cd.failed, "{}", cd.text);
    let grant = format!("`restrict [fs: [read: [`absolute '{}']]]", dir(&files[0]));
    marshalled_child(parent, "helper", &grant)
}

/// How many forensics in the record at `path` pass `test`.
fn forensics(path: &Path, test: impl Fn(&Forensic) -> bool) -> usize {
    read_records(path)
        .unwrap()
        .iter()
        .filter(|record| matches!(record, Record::Forensic(forensic) if test(forensic)))
        .count()
}

fn sever(agent: &Agent) -> Severed {
    agent
        .engine()
        .transport()
        .sever(Severed::Closed(ConnectionClosed::TransportDropped))
}

#[test]
fn narrowed_identity_helper_replacement_preserves_grants_and_agent_state() {
    let (_tmp, files, grants) = two_dirs();
    let mut parent = Agent::for_test_with(TestLaunch {
        grants,
        fuel: 3,
        ..TestLaunch::new("system")
    })
    .unwrap();
    let mut helper = narrowed_helper(&mut parent, &files);
    let record = helper.log_dir().path().join(RECORD);
    close_exchange(&mut helper, "kept-question", "kept-answer");
    let (emit, _rx) = crate::bus::dummy_emitter();
    let setup = helper.ral(
        &DurableRoot::default().child(),
        r#"let transient_binding = 7; exarch-pins `set [key: "goal", body: `text [spans: [[text: "keep-pin"]]]]"#,
        5,
        &emit,
    );
    assert!(!setup.failed, "{}", setup.text);
    schedule(
        &mut helper,
        crate::schedule::Trigger::After(Duration::from_hours(1)),
        "ping".into(),
        "ping".into(),
    );
    let grandchild = helper.fresh_child_named("grandchild").unwrap();
    let grandchild = launch_child(&mut helper, grandchild, None, &emit);

    helper.replace_engine(sever(&helper)).unwrap();

    assert_eq!(helper.generation(), 1);
    assert!(view_text(&mut helper, &files[0]).unwrap().contains("alpha"));
    let denied = view_text(&mut helper, &files[1]).unwrap_err();
    assert!(denied.contains("does not allow read access"), "{denied}");
    assert!(!scope_has(&mut helper, "transient_binding"));
    assert!(helper.body.pins.contains_key("goal"));
    assert_eq!(schedules(&helper).len(), 1);
    assert!(grandchild.is_live());
    let transcript = serde_json::to_string(&helper.rendered_messages()).unwrap();
    assert!(transcript.contains("kept-question") && transcript.contains("kept-answer"));
    assert_eq!(
        forensics(&record, |f| matches!(f, Forensic::EngineReplacing { .. })),
        1
    );
    assert_eq!(
        forensics(&record, |f| matches!(f, Forensic::TeardownFailed { .. })),
        0
    );
}

#[cfg(unix)]
#[test]
fn narrowed_wire_helper_replacement_syncs_forensic_before_reap_and_preserves_grants() {
    let (_tmp, files, grants) = two_dirs();
    let factory = FakeFactory::new(Guest::Spawns);
    let (mut parent, _scratch) = Agent::wire_for_test(
        TestLaunch {
            grants,
            returns: false,
            fuel: 3,
            ..TestLaunch::new("system")
        },
        factory.engine().unwrap(),
        factory.clone(),
    );
    let mut helper = narrowed_helper(&mut parent, &files);
    let (emit, _rx) = crate::bus::dummy_emitter();
    let pin = helper.ral(
        &DurableRoot::default().child(),
        r#"exarch-pins `set [key: "goal", body: `text [spans: [[text: "wire-pin"]]]]"#,
        5,
        &emit,
    );
    assert!(!pin.failed, "{}", pin.text);
    let record = helper.log_dir().path().join(RECORD);
    factory.before_reap(move || {
        assert_eq!(
            forensics(&record, |f| matches!(f, Forensic::EngineReplacing { .. })),
            1,
            "EngineReplacing is synced before the outgoing engine is reaped"
        );
    });

    helper.replace_engine(sever(&helper)).unwrap();

    assert_eq!(factory.reaped(), 1);
    assert_eq!(helper.generation(), 1);
    assert!(view_text(&mut helper, &files[0]).unwrap().contains("alpha"));
    let denied = view_text(&mut helper, &files[1]).unwrap_err();
    assert!(denied.contains("does not allow read access"), "{denied}");
    assert!(helper.body.pins.contains_key("goal"));
}

#[cfg(unix)]
#[test]
fn uncertified_wire_reap_refuses_replacement_without_dialling_and_ends_cleanly() {
    let outgoing = FakeFactory::uncertified(Guest::Spawns);
    let factory = FakeFactory::new(Guest::Spawns);
    let (mut root, _scratch) = Agent::wire_for_test(
        TestLaunch {
            returns: false,
            fuel: 2,
            ..TestLaunch::new("system")
        },
        outgoing.engine().unwrap(),
        factory.clone(),
    );
    let record = root.log_dir().path().join(RECORD);
    let (emit, _rx) = crate::bus::dummy_emitter();
    let helper = root.fresh_child_named("helper").unwrap();
    let helper = launch_child(&mut root, helper, None, &emit);
    let dials = factory.dialled();

    let _ = root
        .replace_engine(sever(&root))
        .expect_err("an uncertified reap refuses replacement");

    assert_eq!(factory.dialled(), dials, "no engine is dialled");
    assert_eq!(outgoing.reaped(), 1);
    assert!(!root.handle().is_live());
    let teardown = root.teardown();
    assert!(!helper.is_live(), "teardown dismisses helpers");
    assert_eq!(outgoing.reaped(), 1, "a lost engine is not reaped twice");
    assert_eq!(teardown.failures.len(), 1);
    assert!(teardown.failures[0].contains("ended without certified engine teardown"));
    drop(root);
    assert_eq!(
        forensics(&record, |f| matches!(f, Forensic::TeardownFailed { .. })),
        1
    );
}

#[cfg(unix)]
#[test]
fn post_dial_birth_failures_discharge_uninstalled_engine_reaper() {
    use crate::agent::location::Unbooted;
    let (spec, recipe) = crate::boot::test_attach();
    let lost = |spec: EngineSpec, factory: &Arc<FakeFactory>| {
        let failure = Location::Wire {
            spec,
            factory: factory.clone(),
        }
        .make(Origin::Recipe(recipe.clone().with_console(false)))
        .err()
        .expect("an engine that never attached");
        match failure.cause {
            Unbooted::Severed { lost, .. } => lost,
            unmade @ Unbooted::Unmade(_) => panic!("not a severance: {unmade:?}"),
        }
    };

    // An EOF before attach keeps its severance, which a start may retry.
    let closes = FakeFactory::new(Guest::Closes);
    assert!(matches!(lost(spec.clone(), &closes), Severed::Closed(_)));
    assert_eq!(closes.reaped(), 1);

    // An unknown installer reads as a refusal.
    let spawns = FakeFactory::new(Guest::Spawns);
    let unknown = EngineSpec::new("unknown-installer-tag", recipe.cwd.clone());
    assert!(matches!(lost(unknown, &spawns), Severed::Refused(_)));
    assert_eq!(spawns.reaped(), 1);

    // Founding fails after attach: the recipe names no scratch.
    let founding = FakeFactory::new(Guest::Spawns);
    let dir = tmp("found-missing-scratch");
    let found = Fleet::found(
        launch_config(&dir, 1),
        LaunchEngine::Wire(WireLaunch {
            first: founding.engine().unwrap(),
            factory: founding.clone(),
            spec,
            recipe: ral_core::protocol::Recipe::new(recipe.cwd.clone()),
        }),
        &crate::INSTALLERS,
    );
    assert!(found.is_err());
    assert_eq!(founding.reaped(), 1);

    // Births and reopenings that fail after dialling, on a live wire fleet.
    let factory = FakeFactory::new(Guest::Spawns);
    let (mut parent, _scratch) = Agent::wire_for_test(
        TestLaunch {
            returns: false,
            fuel: 2,
            ..TestLaunch::new(&format!("system\n{}", crate::prompt::GRANT_PLACEHOLDER))
        },
        factory.engine().unwrap(),
        factory.clone(),
    );
    let template = parent.fleet.launch.recipe().template;
    let boot = |parent: &Agent, console| {
        let launch = &parent.fleet.launch;
        launch
            .location
            .make(Origin::Recipe(launch.recipe().engine.with_console(console)))
            .unwrap()
    };
    let severed = |parent: &Agent, console| {
        let engine = boot(parent, console);
        engine
            .transport()
            .sever(Severed::Closed(ConnectionClosed::Eof(ProtocolPeer::Engine)));
        engine
    };
    let born = |parent: &Agent, name: &str, engine, inherited| {
        Agent::born(
            &parent.fleet,
            Parent::Agent(&parent.handle, parent.mailbox.home().child()),
            parent.fleet.registry.name(name).unwrap(),
            engine,
            &template,
            parent.body.client.clone(),
            inherited,
        )
    };

    // The grant probe in `Agent::born`.
    assert!(born(&parent, "failed-grant-stack", severed(&parent, false), None).is_err());
    assert_eq!(factory.reaped(), 1);

    // The `{{grants}}` probe in `Agent::reopen`.
    let name = parent.fleet.registry.name("failed-prompt-for").unwrap();
    let reopened = Agent::reopen(
        &parent.fleet,
        name,
        severed(&parent, true),
        &template,
        parent.id(),
        parent.body.client.clone(),
    );
    assert!(reopened.is_err());
    assert_eq!(factory.reaped(), 2);

    // `AgentLog::create`, once both probes have passed.
    close_exchange(&mut parent, "turn", "reply");
    let inherited = Some(parent.body.log.inherited_context());
    let record = parent.log_dir().path().join(RECORD);
    let moved = parent.log_dir().path().join("record-moved");
    fs::rename(&record, &moved).unwrap();
    let created = born(
        &parent,
        "failed-log-create",
        boot(&parent, false),
        inherited,
    );
    fs::rename(&moved, &record).unwrap();
    assert!(created.is_err());
    assert_eq!(factory.reaped(), 3);
}

#[test]
fn atomic_replacement_of_excluded_files_never_breaks_rebirth_or_resume_and_keeps_mask() {
    use ral_core::authority::grant::freeze::{FreezeCtx, Place, host_absolute};
    use ral_core::authority::grant::value::{Axes, ExecTable, FsTable, Target};
    use ral_core::authority::policy::GrantLayer;

    let scratch =
        Arc::new(Scratch::for_test(crate::app::EXARCH, "atomic-exclusion").expect("scratch"));
    let work = scratch.test_sibling("work").unwrap();
    let run_dir = scratch.test_sibling("run").unwrap();
    let [allowed, credentials, own_binary] =
        ["allowed.txt", "credentials.json", "exarch-bin"].map(|name| work.path().join(name));
    for file in [&allowed, &credentials, &own_binary] {
        fs::write(file, "v1").unwrap();
    }
    let (mut grants, cwd) = crate::policy::for_workspace(
        crate::policy::Base::Reasonable,
        &[(work.path().to_path_buf(), false)],
        &scratch,
    )
    .unwrap();
    let ctx = FreezeCtx::at(ral_core::environ::EnvVars::new(), cwd.clone())
        .with_scratch(Some(scratch.spelling()));
    let place = |path: &PathBuf| Place::from(&host_absolute(path).unwrap());
    let exclusions = Axes {
        fs: Some(FsTable {
            deny: vec![place(&credentials)],
            ..FsTable::default()
        }),
        exec: Some(ExecTable {
            deny: vec![Target::File(place(&own_binary))],
            ..ExecTable::default()
        }),
        ..Axes::default()
    };
    grants.push(GrantLayer::root().extend(exclusions.fragment("test-exclusions", &ctx).unwrap()));
    let engine = || LaunchEngine::Identity {
        scratch: Arc::clone(&scratch),
        cwd: cwd.clone(),
        grants: grants.clone(),
        terminal: ral_core::io::terminal::TerminalState::default(),
    };
    let masked = |agent: &mut Agent| {
        assert!(view_text(agent, &allowed).unwrap().contains("v1"));
        let denied = view_text(agent, &credentials).unwrap_err();
        assert!(denied.contains("denied"), "{denied}");
    };
    let mut root = Agent::born_for_test(
        launch_config(&run_dir, 2),
        engine(),
        scripted("test-model", Script::new()),
    )
    .unwrap();
    masked(&mut root);

    // Stage and rename both excluded files while the session is live.
    for file in [&credentials, &own_binary] {
        let staged = file.with_extension("tmp");
        fs::write(&staged, "v2").unwrap();
        fs::rename(&staged, file).unwrap();
    }

    root.replace_engine(sever(&root)).unwrap();
    masked(&mut root);
    root.clear().unwrap();
    masked(&mut root);
    masked(&mut human_child(&root, Memory::Amnemon, Some("second".into())).unwrap());
    masked(&mut marshalled_child(&root, "helper", "`inherit"));
    drop(root);
    let mut resumed = Agent::resume(
        launch_config(&run_dir, 2),
        engine(),
        &scripted("test-model", Script::new()),
    )
    .unwrap();
    assert_eq!(resumed.len(), 2);
    for (agent, _) in &mut resumed {
        masked(agent);
    }
}

#[cfg(unix)]
#[test]
fn replace_engine_records_teardown_failed_when_failed_candidate_reap_is_uncertified() {
    let candidates = FakeFactory::uncertified(Guest::Closes);
    let (mut root, _scratch) = Agent::wire_for_test(
        TestLaunch {
            returns: false,
            fuel: 0,
            ..TestLaunch::new("system")
        },
        FakeFactory::new(Guest::Spawns).engine().unwrap(),
        candidates.clone(),
    );
    let record = root.log_dir().path().join(RECORD);

    let _ = root
        .replace_engine(sever(&root))
        .expect_err("a failed candidate ends the agent");

    assert_eq!(candidates.reaped(), 1);
    assert!(!root.handle().is_live());
    let teardown = root.teardown();
    assert_eq!(teardown.failures.len(), 1);
    assert!(
        teardown.failures[0].contains("could not be certified"),
        "{}",
        teardown.failures[0]
    );
    drop(root);
    assert_eq!(
        forensics(&record, |f| matches!(f, Forensic::TeardownFailed { .. })),
        1
    );
}

#[test]
fn unwind_leaving_replacing_state_runs_full_teardown_and_abort_unready_ends_handle() {
    // `teardown` on `Replacing` ends the handle, pays what it owes, dismisses
    // helpers, and retires.
    let parent = trunk(false);
    let mut helper = parent.fresh_child_named("helper").unwrap();
    take_task(&helper.handle(), &helper.mailbox);
    let (emit, _rx) = crate::bus::dummy_emitter();
    let grandchild = helper.fresh_child_named("grandchild").unwrap();
    let grandchild = launch_child(&mut helper, grandchild, None, &emit);
    helper.body.failures.push("staged-failure".into());
    if let EngineState::Live { engine, .. } =
        std::mem::replace(&mut helper.state, EngineState::Replacing)
    {
        engine.end().unwrap();
    }
    let handle = helper.handle();
    assert_eq!(helper.teardown().failures, ["staged-failure"]);
    assert!(!handle.is_live() && !grandchild.is_live());
    assert!(matches!(helper.state, EngineState::Retired));
    assert!(matches!(
        handle.status().unwrap().report,
        Some(crate::record::ChildStatus::Failed(_))
    ));

    // `abort_unready` on `Replacing` loses the engine and quiesces an unready turn.
    let mut root = trunk(false);
    root.body
        .log
        .append_user("open".into(), None, Voice::Human, None)
        .unwrap();
    root.body
        .log
        .append_assistant(
            ChatMessage::assistant(vec![genai::chat::ContentPart::ToolCall(ral_call(
                "owed", "pwd",
            ))]),
            vec!["owed".into()],
            None,
        )
        .unwrap();
    if let EngineState::Live { engine, .. } =
        std::mem::replace(&mut root.state, EngineState::Replacing)
    {
        engine.end().unwrap();
    }
    root.abort_unready().unwrap();
    assert!(!root.handle().is_live());
    assert!(matches!(
        root.state,
        EngineState::Lost(crate::agent::Loss::Uncertified)
    ));
    assert!(root.body.log.context().is_ready());
}
