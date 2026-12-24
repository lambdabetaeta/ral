use crate::agent::testkit::{self, scripted};
use crate::host::{Admission, HELPER_IDLE, Host, LaunchConfig, LaunchEngine};
use crate::port::{Command, Read};
use crate::provider::{Bureau, Toolset, roles::Roles, scripted::Script};
use crate::record::{AgentId, Memory};
use crate::tui::App;
use crate::tui::app::Handoff;
use crate::tui::app::tests::{WAIT, app_for_host, ctx, text, until};
use crate::window::News;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ral_core::own::OwnDir;
use std::sync::Arc;

fn submit(app: &mut App, text: &str) -> Option<Handoff> {
    app.prompt_state.set_prompt(text);
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &ctx())
}

/// Hear the window up to the first news at which `done` holds, and no end of
/// the run before it.
fn hear_until(app: &mut App, mut done: impl FnMut(&App, &News) -> bool) {
    loop {
        let news = app.window.wait_within(WAIT).expect("the awaited news");
        let finished = done(app, &news);
        let over = app.hear(news).expect("the run is not lost").is_break();
        if finished {
            return;
        }
        assert!(!over, "over too soon");
    }
}

fn died(news: &News, agent: AgentId) -> bool {
    matches!(news, News::Gone(id) if *id == agent)
}

#[test]
fn quit_asks_the_run_to_end_for_its_host_to_join() {
    let mut host = testkit::host(testkit::trunk(false));
    let (mut app, _served) = app_for_host(&mut host);

    assert_eq!(submit(&mut app, "/quit"), Some(Handoff::Quit));
    hear_until(&mut app, |_, news| matches!(news, News::Over));
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn over_waits_for_the_last_root_including_a_new_root_born_before_its_creator_dies() {
    let mut host = testkit::host(testkit::trunk(false));
    let (mut app, _served) = app_for_host(&mut host);
    let first = app.tabs.focused();
    submit(&mut app, "/new second");
    let named = |app: &App, name: &str| app.tabs.by_name(name, |id| app.window.lives(id));
    until(&mut app, |app| named(app, "second").is_some());
    let second = named(&app, "second").expect("second root was born");

    submit(&mut app, "/new");
    submit(&mut app, "/close");
    let mut new_root = None;
    hear_until(&mut app, |app, news| match news {
        News::Born(id) if app.window.seen().parent(*id).is_none() => {
            new_root = Some(*id);
            false
        }
        news if died(news, first) => {
            assert!(
                new_root.is_some(),
                "the new root's birth precedes its creator's death"
            );
            true
        }
        _ => false,
    });
    let new_root = new_root.expect("/new launched a root");
    assert!(app.window.lives(new_root));

    app.tabs.set_focus(second);
    submit(&mut app, "/close");
    hear_until(&mut app, |_, news| died(news, second));
    assert!(app.window.lives(new_root));

    app.tabs.set_focus(new_root);
    submit(&mut app, "/close");
    let mut ended = false;
    hear_until(&mut app, |_, news| {
        ended |= died(news, new_root);
        matches!(news, News::Over)
    });
    assert!(ended, "every death is told before the end");
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn a_resumed_run_shows_every_root_with_its_note_in_its_first_frame() {
    let run = OwnDir::for_test("tui-resumed-roots").unwrap();
    let config = || LaunchConfig {
        run_dir: (*run).clone(),
        returns: false,
        admission: Admission::Free,
        helper_idle: HELPER_IDLE,
        tools: Toolset::offered(false),
        resume_on_reset: false,
        disk_warn_bytes: None,
        fuel: 0,
        search: false,
        bureau: Arc::new(Bureau::scripted([])),
        max_tokens: None,
        roles: Roles::default(),
    };
    let engine = |scratch| LaunchEngine::Identity {
        scratch,
        cwd: ral_core::host::cwd().unwrap(),
        grants: ral_core::authority::policy::GrantStack::default(),
        terminal: ral_core::io::terminal::TerminalState::default(),
    };
    let provider = scripted("test-model", Script::new());
    let lock = crate::app::RunLock::try_acquire(&run).unwrap();
    let scratch = Arc::new(crate::app::Scratch::found(crate::app::EXARCH, &run, lock).unwrap());
    let (mut host, _) = Host::start(
        config(),
        "system".into(),
        engine(scratch.clone()),
        provider.clone(),
        ral_core::protocol::RecordedGrants::default(),
        None,
    )
    .unwrap();
    host.port()
        .command(
            host.children()[0],
            Command::Read(Read::Hatch {
                memory: Memory::Amnemon,
                name: Some("second".into()),
            }),
        )
        .unwrap();
    let (mut app, served) = app_for_host(&mut host);
    until(&mut app, |app| {
        app.tabs
            .by_name("second", |id| app.window.lives(id))
            .is_some()
    });
    assert_eq!(host.end(), [] as [String; 0]);
    drop((app, served));

    drop(scratch);
    let (lock, mut tree) = crate::locked_scan(&run).unwrap().unwrap();
    let options = crate::record::recover::ResumeOptions {
        now: crate::app::now_unix_ms(),
        headless: false,
        seed: None,
        resume_on_reset: false,
        shells: crate::record::recover::Shells::Here,
    };
    let admitted = crate::admit_resume(&mut tree, &options).unwrap();
    let scratch = Arc::new(crate::app::Scratch::resumed(crate::app::EXARCH, &run, lock).unwrap());
    let (mut host, staged) = Host::resume(
        config(),
        "system".into(),
        engine(scratch),
        &provider,
        tree,
        admitted,
        &options,
    )
    .unwrap();
    assert_eq!(
        staged,
        [] as [(crate::record::AgentId, crate::record::PostId); 0]
    );
    let [first, second] = *host.children().as_slice() else {
        panic!("both recorded roots resume")
    };
    let (mut app, _served) = app_for_host(&mut host);
    for root in [first, second] {
        let shown = text(&mut app, root);
        assert!(shown.contains("resumed: 0 turns"), "{shown}");
        app.tabs.set_focus(root);
        let line = app.copy_line().expect("nothing streams");
        host.port()
            .certify(line)
            .expect("resumed history is copyable without a prompt");
        let commits = crate::bus::commits(&host.fleet().log.emitter(root));
        assert!(
            commits
                .iter()
                .all(|commit| commit.records().iter().all(|record| !matches!(
                    record.value(),
                    crate::record::Record::Forensic(crate::record::Forensic::TurnStarted { .. })
                ))),
            "resume did not start a provider turn"
        );
    }
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn idle_context_and_terminal_suffix_are_certified_before_copy_or_death() {
    use crate::record::{Control, Forensic, Record};

    let trunk = testkit::trunk(false);
    let recorder = trunk.seam().clone();
    let mut host = testkit::host(trunk);
    let (mut app, _served) = app_for_host(&mut host);
    let root = app.tabs.focused();
    assert!(app.copy_line().is_ok(), "an idle root is copyable at once");
    submit(&mut app, "/context");
    let mut context = None;
    hear_until(&mut app, |_, news| match news {
        News::Slice(commit) => {
            if commit.agent() == root {
                for record in commit.records() {
                    assert!(
                        !matches!(
                            record.value(),
                            Record::Forensic(Forensic::TurnStarted { .. })
                        ),
                        "a command needs no provider turn"
                    );
                    if matches!(
                        record.value(),
                        Record::Display(crate::record::Display::Context { .. })
                    ) {
                        context = Some(commit.number());
                    }
                }
            }
            context.is_some()
        }
        _ => false,
    });
    let line = app
        .copy_line()
        .expect("the idle command is copyable before termination or a prompt");
    host.port().certify(line).expect("its line certifies");
    assert!(app.window.lives(root));

    submit(&mut app, "/close");
    let mut closed = None;
    hear_until(&mut app, |app, news| {
        match news {
            News::Slice(commit) if commit.agent() == root => {
                assert!(closed.is_none(), "no durable rows follow SessionClosed");
                if commit
                    .records()
                    .iter()
                    .any(|record| matches!(record.value(), Record::Control(Control::SessionClosed)))
                {
                    closed = Some(commit.number());
                }
            }
            news if died(news, root) => {
                assert!(app.tabs.lingering(root), "commit freezes before Gone");
                recorder.assert_synced_through(closed.expect("SessionClosed precedes Gone"));
                return true;
            }
            _ => {}
        }
        false
    });
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn parent_prose_is_copyable_while_its_helper_still_owes_a_report() {
    use crate::agent::testkit::{dressed, ral_call, set_provider};
    use crate::provider::scripted::Reply;
    use ral_core::builtin::{BuiltinBody, BuiltinEntry};
    use std::borrow::Cow;
    use std::sync::{Mutex, mpsc};

    let (entered, ready) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let held = Mutex::new(held);
    let builtins: Arc<[BuiltinEntry]> = Arc::new([BuiltinEntry::new(
        Cow::Borrowed("test-held-helper"),
        testkit::scheme_test_clear_block_forever,
        "test-only: hold a helper until released.",
        BuiltinBody::Captured(Arc::new(move |_, _, shell| {
            entered.send(()).unwrap();
            held.lock()
                .unwrap()
                .recv_timeout(WAIT)
                .expect("release helper");
            shell.poll()?;
            Ok(ral_core::Value::UNIT)
        })),
    )]);
    let mut launch = crate::agent::TestLaunch::new("system");
    launch.policy.returns = false;
    launch.definitions = dressed(move |runtime| runtime.install_captured_builtins(&builtins));
    let mut parent = crate::agent::Agent::for_test_with(launch).unwrap();
    set_provider(
        &mut parent,
        scripted(
            "test-model",
            Script::new().then(Reply::text("waiting for help")),
        ),
    );
    // The conversing parent may finish prose without replying or settling.
    let mut prepared = testkit::marshalled_child(&parent, "held-helper", "`inherit");
    set_provider(
        &mut prepared,
        scripted(
            "test-model",
            Script::new().then(Reply::tool_calls(vec![ral_call(
                "hold",
                "test-held-helper",
            )])),
        ),
    );
    let helper = prepared.address().clone();
    testkit::launch_child(&mut parent, prepared, None);
    let mut host = testkit::host(parent);
    ready
        .recv_timeout(WAIT)
        .expect("helper entered its real dispatch");
    let (mut app, _served) = app_for_host(&mut host);
    let root = app.tabs.focused();
    submit(&mut app, "please help");
    // The answer is recorded and its open line retired.
    until(&mut app, |app| {
        app.latest_reply() == "waiting for help" && app.copy_line().is_ok()
    });
    helper
        .inspect(|view| assert!(view.owes(), "helper is still held, not reported"))
        .unwrap();
    assert!(app.window.lives(root));
    assert!(
        app.window.seen().job(root).is_some(),
        "helper debt prevents settlement"
    );
    let line = app.copy_line().expect("copyable");
    host.port().certify(line).expect("its line certifies");
    release.send(()).unwrap();
    assert_eq!(host.end(), [] as [String; 0]);
}
