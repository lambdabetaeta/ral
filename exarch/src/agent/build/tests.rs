use super::*;
#[cfg(unix)]
use crate::agent::Successor;
use crate::agent::testkit::*;
use crate::exarchate::UserAction;
use crate::provider::scripted::Script;
use crate::record::{AgentCommand, AgentId, Cause, Forensic, Lineage, Memory, RECORD, Record};
#[cfg(unix)]
use crate::test_helper::{FakeFactory, Guest};
#[cfg(unix)]
use ral_core::carrier::Disconnect;
#[cfg(unix)]
use ral_core::process::RootCause;
use ral_core::process::SessionScope;
use ral_core::protocol::probe::Grants;
use ral_core::test_access::worker_is_cancelled;
use ral_core::test_helper::absolute;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

mod clear;
mod resume;
mod resume_refusals;
mod startup;

fn launch_config(dir: &OwnDir, fuel: u32) -> LaunchConfig {
    LaunchConfig {
        tools: Toolset::offered(false),
        fuel,
        search: true,
        ..LaunchConfig::for_test(dir)
    }
}

fn identity_engine(tag: &str) -> LaunchEngine {
    LaunchEngine::for_test(Arc::new(
        Scratch::for_test(crate::app::EXARCH, tag).expect("scratch"),
    ))
}

#[test]
fn branch_is_an_independent_root_whose_inherited_context_survives_resume() {
    let dir = tmp("resume-branch");
    let mut parent = resume::started(&dir, "resume-branch");
    close_exchange(&mut parent, "what did we learn?", "the invariant matters");
    pin(&parent, "goal");
    let branch = human_child(&mut parent, Memory::Mnemon, Some("fork".into())).unwrap();
    assert_eq!(pins(&branch), [""; 0]);
    let before = branch.rendered_messages();
    let view = serde_json::to_string(&before).unwrap();
    assert!(view.contains("what did we learn?"));
    assert!(view.contains("the invariant matters"));
    assert!(view.rfind("the invariant matters") > view.rfind("what did we learn?"));
    assert!(branch.address().parent().is_none());
    let written = branch.fleet.exarchate.written().unwrap();
    branch
        .mailbox
        .deliver_report(crate::record::Status::Replied(
            ral_core::data::FOValue::Unit,
        ))
        .unwrap();
    assert_eq!(
        branch.fleet.exarchate.written().unwrap(),
        written,
        "an unstaged root cannot publish a reply"
    );
    assert_eq!(
        branch
            .engine()
            .read(&SessionScope::default(), |t| t.grants())
            .unwrap(),
        parent
            .engine()
            .read(&SessionScope::default(), |t| t.grants())
            .unwrap()
    );
    assert_eq!(branch.address().who().fuel, parent.address().who().fuel);
    let (actor, id) = (parent.id(), branch.id());
    assert_eq!(actor, FIRST_ID);
    drop((branch, parent));

    let host = resume::resume(&dir, "resume-branch");
    assert_eq!(host.end(), [] as [String; 0]);
    let tree = resume::scan_exarchate(&dir);
    let node = tree.replay.forest().get(id).unwrap();
    assert_eq!(node.lineage, Lineage::Branch { actor });
    assert_eq!(node.root, id);
    assert!(node.is_open());
    let after = tree.replay.context(id).unwrap().rendered();
    assert_eq!(
        serde_json::to_vec(&after[..before.len()]).unwrap(),
        serde_json::to_vec(&before).unwrap()
    );
}

#[test]
fn a_resume_sends_a_gist_with_the_same_times() {
    let dir = tmp("resume-gist");
    let mut agent = resume::started(&dir, "resume-gist");
    close_exchange(&mut agent, "one", "two");
    agent.body.log.gist(&[(1, 2, "mine")]).unwrap();
    agent.body.log.fold(0, None).unwrap();
    let before = agent.rendered_messages();
    assert!(
        serde_json::to_string(&before)
            .unwrap()
            .contains("Turns 1–2, 2")
    );
    let id = agent.id();
    drop(agent);

    let host = resume::resume(&dir, "resume-gist");
    assert_eq!(host.end(), [] as [String; 0]);
    let tree = resume::scan_exarchate(&dir);
    let after = tree.replay.context(id).unwrap().rendered();
    assert_eq!(
        serde_json::to_vec(&after[..before.len()]).unwrap(),
        serde_json::to_vec(&before).unwrap()
    );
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

/// Inherited bindings never expire; bindings made by the helper can expire.
#[test]
fn a_helpers_inherited_bindings_outlive_the_idle_lease_its_own_do_not() {
    let lease = ral_core::shell::runtime::BindingLease {
        idle_calls: 2,
        large_binding_bytes: u64::MAX,
    };
    let mut parent = dressed_trunk_over(|_| {}, move |shell| shell.arm_binding_lease(lease));
    let run = |agent: &mut Agent, source: &str| {
        let ran = agent.ral(&SessionScope::default().child(), source, 5);
        assert!(!ran.failed, "{}", ran.text);
    };
    run(&mut parent, "let inherited = 1");
    let mut child = marshalled_child(&parent, "child", "`inherit");
    for source in [
        "let own = 1",
        "let spin = 0",
        "let spin = 1",
        "let spin = 2",
    ] {
        run(&mut child, source);
    }
    assert!(!scope_has(&mut child, "own"));
    assert!(scope_has(&mut child, "inherited"));
}

#[test]
fn a_root_runs_under_its_launch_grants() {
    use ral_core::authority::grant::value::{Grant, Side, listed};
    let cwd = ral_core::host::cwd().unwrap();
    let grants = ral_core::test_helper::stack([ral_core::test_helper::layer(Grant {
        allow: Side {
            read: listed([absolute(cwd.as_path())]),
            shell: listed(std::collections::BTreeSet::new()),
            ..Side::default()
        },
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
                .read(&SessionScope::default(), |t| t
                    .path_entries(tmp.path().to_str().unwrap()))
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
    use ral_core::authority::grant::value::{Grant, Side, Target, listed};
    use ral_core::path::shown;
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("a");
    let b = tmp.path().join("b");
    fs::write(&a, "a").unwrap();
    fs::write(&b, "child-readable-b").unwrap();
    let ungranted = tmp.path().join("c");
    fs::write(&ungranted, "granted to neither").unwrap();
    let cwd = ral_core::host::cwd().unwrap();
    let here = absolute(cwd.as_path());
    let a_path = absolute(&a);
    let b_path = absolute(&b);
    let mut grants = ral_core::test_helper::stack([ral_core::test_helper::layer(Grant {
        allow: Side {
            read: listed([here.clone()]),
            run: listed([Target::File(a_path.clone()), Target::File(b_path.clone())]),
            ..Side::default()
        },
        ..Grant::default()
    })]);
    let parent = Agent::for_test_with(TestLaunch {
        grants: grants.clone(),
        ..TestLaunch::new("system")
    })
    .unwrap();
    assert_eq!(
        parent
            .engine()
            .read(&SessionScope::default(), |t| t.grants())
            .unwrap(),
        Grants::of(&grants, &ral_core::environ::EnvVars::new())
    );
    let c = format!(
        "`restrict [allow: [read: [`cwd ., `absolute '{}'], run: [`absolute '{}']]]",
        shown(&b),
        shown(&a)
    );
    let mut child = marshalled_child(&parent, "child", &c);
    let scratch = parent.engine().read(&SessionScope::default(), |t| {
        t.env_var(crate::app::SCRATCH_VAR)
    });
    let scratch = ral_core::test_helper::real(scratch.unwrap().unwrap());
    let printed = format!("{scratch}/output");
    grants.push(ral_core::test_helper::layer(Grant {
        allow: Side {
            read: listed([here, b_path]),
            run: listed([Target::File(a_path)]),
            ..Side::default()
        },
        deny: Side {
            read: listed([absolute(printed)]),
            ..Side::default()
        },
    }));
    assert_eq!(
        child
            .engine()
            .read(&SessionScope::default(), |t| t.grants())
            .unwrap(),
        Grants::of(&grants, &ral_core::environ::EnvVars::new())
    );
    assert!(
        view_text(&mut child, &b)
            .unwrap()
            .contains("child-readable-b")
    );
    assert!(view_text(&mut child, &ungranted).is_err());
    let grandchild = marshalled_child(&child, "grandchild", "`restrict [allow: [shell: []]]");
    grants.push(ral_core::test_helper::layer(Grant {
        allow: Side {
            shell: listed(std::collections::BTreeSet::new()),
            ..Side::default()
        },
        ..Grant::default()
    }));
    assert_eq!(
        grandchild
            .engine()
            .read(&SessionScope::default(), |t| t.grants())
            .unwrap(),
        Grants::of(&grants, &ral_core::environ::EnvVars::new())
    );
}

#[test]
fn a_shell_and_its_helpers_see_the_named_variable_and_no_other() {
    use ral_core::authority::grant::value::{Grant, Side, listed};
    ral_core::isolated!(
        a_shell_and_its_helpers_see_the_named_variable_and_no_other,
        || {
            // SAFETY: the only test of its process, before any engine starts.
            unsafe {
                std::env::set_var("EXARCH_NAMED", "1");
                std::env::set_var("EXARCH_UNNAMED", "1");
            }
            let grants = ral_core::test_helper::stack([ral_core::test_helper::layer(Grant {
                allow: Side {
                    env: listed(["EXARCH_NAMED".into()]),
                    ..Side::default()
                },
                ..Grant::default()
            })]);
            let root = Agent::for_test_with(TestLaunch {
                grants,
                ..TestLaunch::new("system")
            })
            .unwrap();
            let narrowed = marshalled_child(&root, "narrowed", "`read-only");
            let heir = marshalled_child(&root, "heir", "`inherit");
            for agent in [&root, &narrowed, &heir] {
                let seen = |name: &'static str| {
                    agent
                        .engine()
                        .read(&SessionScope::default(), move |t| t.env_var(name))
                        .unwrap()
                };
                assert_eq!(seen("EXARCH_NAMED").as_deref(), Some("1"));
                assert_eq!(seen("EXARCH_UNNAMED"), None);
            }
        }
    );
}

#[test]
fn a_helper_kept_off_the_network_is_offered_no_hosted_search() {
    for (grant, offered) in [
        ("`inherit", true),
        ("`confined", false),
        ("`restrict [deny: [net: [`any]]]", false),
    ] {
        let parent = Agent::for_test_with(TestLaunch::new("system")).unwrap();
        assert!(parent.may_search());
        let child = marshalled_child(&parent, "child", grant);
        assert_eq!(child.may_search(), offered, "{grant}");
    }
}

/// A place's `--restrict` is beneath the session: neither the profile nor the record tells of it.
#[cfg(unix)]
#[test]
fn no_hosted_search_where_the_engine_is_off_the_network_beneath_the_record() {
    use ral_core::authority::grant::value::{Grant, Item, Side};
    let offline = Grant {
        deny: Side {
            net: Some(vec![Item::Any]),
            ..Side::default()
        },
        ..Grant::default()
    };
    let cfg = TestLaunch {
        grants: ral_core::test_helper::stack([ral_core::test_helper::layer(offline)]),
        ..TestLaunch::new("system")
    };
    let (agent, _scratch) = Agent::socket_for_test(cfg, FakeFactory::new([Guest::Spawns]));
    assert!(agent.body.log.grants().open().unwrap().is_empty());
    assert!(!agent.may_search());
}

#[test]
fn a_fork_inherits_from_memory_without_reading_the_record() {
    let mut parent = trunk(false);
    close_exchange(&mut parent, "ancestor", "answer");
    let post = parent
        .address()
        .act(UserAction::Command(AgentCommand::Branch {
            name: Some("branch".into()),
        }))
        .unwrap();
    let dir = parent.dir().clone();
    let before = dir.read(RECORD).unwrap();
    let source = dir.path().join(RECORD);
    let moved = dir.path().join("ancestor-unavailable");
    let result = {
        let mut offered = parent.mailbox.drain().unwrap();
        fs::rename(&source, &moved).unwrap();
        let result = crate::agent::command::take_front(
            &mut offered,
            &mut parent.body,
            &parent.state,
            &parent.fleet,
            &SessionScope::default(),
        );
        fs::rename(&moved, &source).unwrap();
        result
    };
    assert!(matches!(result, Ok(None)), "the hatch is taken whole");
    assert!(parent.address().is_live());
    let child = parent
        .fleet
        .exarchate
        .named("branch")
        .expect("the hatch starts a root")
        .id();
    parent.fleet.exarchate.exit_root(child, Cause::Ended);
    assert_eq!(parent.fleet.join_children(), [] as [String; 0]);
    let after = dir.read(RECORD).unwrap();
    assert!(after.len() > before.len() && after.starts_with(&before));
    let tree = resume::scan_exarchate(&dir);
    assert!(tree.replay.control(parent.id()).mail().post(post).is_none());
    let inherited = tree
        .replay
        .context(child)
        .expect("an open newborn has a context")
        .rendered();
    let texts: Vec<_> = inherited
        .iter()
        .skip_while(|message| is_began(message))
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
    let grant = format!(
        "`restrict [allow: [read: [`absolute '{}']]]",
        dir(&files[0])
    );
    marshalled_child(parent, "helper", &grant)
}

fn forensics(emitter: &crate::exarchate::Emitter, test: impl Fn(&Forensic) -> bool) -> usize {
    crate::exarchate::commits(emitter)
        .iter()
        .flat_map(|commit| commit.records().iter())
        .filter(|row| matches!(row.value(), Record::Forensic(forensic) if test(forensic)))
        .count()
}

#[cfg(unix)]
fn disconnect(agent: &Agent) -> Disconnect {
    agent.engine().transport().disconnect(dropped())
}

#[cfg(unix)]
#[test]
fn narrowed_socket_helper_replacement_syncs_forensic_before_reap_and_preserves_grants() {
    let (_tmp, files) = two_dirs();
    let factory = FakeFactory::new([Guest::Spawns]);
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = false;
    launch.policy.fuel = 3;
    let (mut parent, _scratch) = Agent::socket_for_test(launch, factory.clone());
    let mut helper = narrowed_helper(&mut parent, &files);
    close_exchange(&mut helper, "kept-question", "kept-answer");
    let pin = helper.ral(
        &SessionScope::default().child(),
        r#"exarch-pins `set [key: "goal", body: `text [spans: [[role: `plain, text: "socket-pin"]]]]"#,
        5,
    );
    assert!(!pin.failed, "{}", pin.text);
    schedule(
        &helper,
        &crate::schedule::Trigger::After(Duration::from_hours(1)),
        "ping".into(),
        "ping",
    );
    let emitter = helper.emitter().clone();
    factory.before_reap(move || {
        assert!(emitter.is_synced());
        assert_eq!(
            forensics(&emitter, |f| matches!(f, Forensic::EngineReplacing { .. })),
            1,
            "EngineReplacing is synced before the outgoing engine is reaped"
        );
    });

    let lost = disconnect(&helper);
    let successor = helper.replace_engine(&lost, &SessionScope::default());
    assert_eq!(successor, Successor::Here);

    assert_eq!(factory.reaped(), 1);
    assert_eq!(helper.generation(), 1);
    assert!(view_text(&mut helper, &files[0]).unwrap().contains("alpha"));
    let denied = view_text(&mut helper, &files[1]).unwrap_err();
    assert!(denied.contains("does not allow read access"), "{denied}");
    assert_eq!(pins(&helper), ["goal"]);
    assert_eq!(schedules(&helper).len(), 1);
    let transcript = serde_json::to_string(&helper.rendered_messages()).unwrap();
    assert!(transcript.contains("kept-question"), "{transcript}");
}

/// The window is told wherever the shell was; the agent is woken only if that was a machine.
#[cfg(unix)]
#[test]
fn a_quiesced_agent_hears_that_its_machines_shell_was_lost_with_its_jobs() {
    let machine = FakeFactory::new([Guest::Spawns]);
    let elsewhere = FakeFactory::here([Guest::Spawns]);
    for (factory, wakes) in [(machine, true), (elsewhere, false)] {
        let (agent, _scratch) = Agent::socket_for_test(TestLaunch::new("system"), factory);
        agent.mailbox.quiesced_with(None, true);
        disconnect(&agent);
        let known = || {
            let posts = agent.address().inspect(|view| {
                let posts = view.mail().pending().map(|(_, post)| post.text.clone());
                (!view.background()).then(|| posts.collect::<Vec<_>>())
            });
            posts.unwrap()
        };
        let posts = ral_core::test_helper::eventually(Duration::from_secs(10), known);
        let posts = posts.expect("the loss is noted");
        assert_eq!(posts.len(), usize::from(wakes));
        assert!(posts.iter().all(|post| post.contains("shell was lost")));
        let (_, vitals) = seen(&agent.fleet.exarchate, agent.id()).unwrap();
        assert!(vitals.silent.is_some());
    }
}

/// The log names an engine that could outlive this process before it is sent a command.
#[cfg(unix)]
#[test]
fn a_remote_engine_is_certified_in_the_log_before_the_agent_has_it() {
    let factory = FakeFactory::new([Guest::Freezes(Arc::default())]);
    let (mut root, _scratch) = Agent::socket_for_test(TestLaunch::new("system"), factory);
    let emitter = root.emitter().clone();
    let made = || {
        let commits = crate::exarchate::commits(&emitter);
        let made = |commit: &&crate::record::Commit| {
            let mut rows = commit.records().iter();
            rows.any(|row| {
                matches!(
                    row.value(),
                    Record::Control(crate::record::Control::EngineMade(_))
                )
            })
        };
        commits
            .iter()
            .filter(made)
            .map(crate::record::Commit::number)
            .collect::<Vec<_>>()
    };
    let before = made().len();
    let lost = disconnect(&root);
    let successor = root.replace_engine(&lost, &SessionScope::default());
    assert_eq!(successor, Successor::Here);
    let made = made();
    assert_eq!(made.len(), before + 1);
    emitter.assert_synced_through(*made.last().unwrap());
}

#[cfg(unix)]
#[test]
fn a_stop_ends_the_wait_for_a_lost_engine_that_has_no_successor() {
    use crate::failure::LocationError;
    let factory = FakeFactory::new([
        Guest::Lingers,
        Guest::Refuses(LocationError::NotReaped(
            guest_abi::init::NotReaped::TimedOut,
        )),
    ]);
    let (mut root, _scratch) = Agent::socket_for_test(TestLaunch::new("system"), factory.clone());
    let lost = disconnect(&root);
    let exchange = Arc::new(SessionScope::default());
    let stop = Arc::clone(&exchange);
    factory.before_reap(move || stop.cancel(ral_core::process::RootCause::Cancelled));

    assert_eq!(root.replace_engine(&lost, &exchange), Successor::Due);
    assert_eq!(root.disconnect_cause(), Some(lost), "the engine stays");
}

#[cfg(unix)]
#[test]
fn uncertified_socket_reap_refuses_replacement_and_ends_cleanly() {
    let factory = FakeFactory::new([Guest::Lingers, Guest::Spawns]);
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = false;
    launch.policy.fuel = 0;
    let (mut root, _scratch) = Agent::socket_for_test(launch, factory.clone());
    let emitter = root.emitter().clone();
    let lost = disconnect(&root);

    let stopped = SessionScope::default();
    stopped.cancel(ral_core::process::RootCause::Cancelled);
    assert_eq!(root.replace_engine(&lost, &stopped), Successor::Due);
    assert!(root.address().is_live());
    assert_eq!(
        root.disconnect_cause(),
        Some(lost.clone()),
        "the lost engine stays for the next exchange to replace"
    );

    let successor = root.replace_engine(&lost, &SessionScope::default());
    assert_eq!(successor, Successor::None);
    assert_eq!(factory.dialled(), 3, "each time a successor was booted");
    assert!(
        matches!(
            root.state,
            EngineState::Lost(crate::agent::Loss::Disconnected(_))
        ),
        "and never installed"
    );
    assert_eq!(root.generation(), 2, "the old generation remains fenced");
    root.end_after_work(Cause::Ended);
    assert!(!root.address().is_live());
    assert!(emitter.closed_at().is_none(), "terminal loss cuts the root");
    assert_eq!(root.end(Cause::Ended).len(), 1);
    assert_eq!(factory.reaped(), 2);
    let teardown = forensics(&emitter, |f| matches!(f, Forensic::TeardownFailed { .. }));
    let disconnected = forensics(&emitter, |f| {
        matches!(f, Forensic::EngineDisconnected { .. })
    });
    assert_eq!((teardown, disconnected), (1, 1));
}

#[cfg(unix)]
#[test]
fn a_stop_ends_a_launch_that_waits_for_a_silent_engine() {
    let factory = FakeFactory::new([Guest::Freezes(Arc::new(true.into()))]);
    let engine = LaunchEngine::remote(
        factory,
        ral_core::path::RemotePath::from_static("/work"),
        ral_core::environ::EnvVars::new(),
        vec![],
    );
    let scratch = Scratch::for_test(crate::app::EXARCH, "silent-launch").unwrap();
    let mut cfg = launch_config(&scratch.test_sibling("run").unwrap(), 0);
    let signal = SessionScope::default();
    cfg.stop = Scope::clone(&signal);
    signal.cancel(RootCause::Terminated);
    let began = std::time::Instant::now();
    let launched = Fleet::prepare(cfg, "system".into(), engine, RecordedGrants::default());
    assert!(launched.is_err());
    assert!(began.elapsed() < Duration::from_secs(10), "it waited on");
}
