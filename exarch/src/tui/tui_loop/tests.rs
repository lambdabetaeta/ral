use super::*;
use crate::agent::testkit::{self, scripted};
use crate::exarchate::UserAction;
use crate::host::{Host, LaunchConfig, LaunchEngine};
use crate::picture::tests::pictured;
use crate::provider::{Toolset, Tuning, scripted::Script};
use crate::record::{AgentCommand, AgentId};
use crate::tui::App;
use crate::tui::app::tests::{WAIT, app_for_host, ctx, text, until};
use crate::tui::app::{Handoff, Overlay};
use crate::tui::matrix::Matrix;
use crate::window::messages::ExarchateInfo;
use crate::window::{Answer, WindowEvent};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ral_core::own::OwnDir;
use std::collections::BTreeMap;
use std::sync::Arc;

fn submit(app: &mut App, text: &str) -> Option<Handoff> {
    app.prompt_state.set_prompt(text);
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &ctx())
}

/// Hear the window up to the first event at which `done` holds, and no end of
/// the exarchate before it.
fn hear_until(app: &mut App, mut done: impl FnMut(&App, &WindowEvent) -> bool) {
    loop {
        let event = app.window.within(WAIT).expect("the awaited event");
        let finished = done(app, &event);
        let ended = app
            .hear(event)
            .expect("the exarchate is not lost")
            .is_break();
        if finished {
            return;
        }
        assert!(!ended, "over too soon");
    }
}

fn died(event: &WindowEvent, agent: AgentId) -> bool {
    matches!(event, WindowEvent::Gone(id, _) if *id == agent)
}

#[test]
fn quit_asks_the_exarchate_to_end_for_its_host_to_join() {
    let host = testkit::host(testkit::trunk(false));
    let (mut app, _served) = app_for_host(&host);

    assert_eq!(submit(&mut app, "/quit"), Some(Handoff::Quit));
    hear_until(&mut app, |_, event| matches!(event, WindowEvent::Ended));
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn without_a_link_nothing_waits_for_the_exarchate_and_the_words_are_kept() {
    ral_core::isolated!(
        without_a_link_nothing_waits_for_the_exarchate_and_the_words_are_kept,
        || {
            let state = tempfile::tempdir().unwrap();
            // SAFETY: the test has a process of its own.
            unsafe { std::env::set_var("XDG_STATE_HOME", state.path()) };
            let host = testkit::host(testkit::trunk(false));
            let (mut app, _served) = app_for_host(&host);
            // The exarchate of a script has no accounts, and answers nothing.
            assert_eq!(submit(&mut app, "/limits"), None);
            app.window.cut_off();
            while let Some(event) = app.window.within(Duration::ZERO) {
                let _ = app.hear(event).unwrap();
            }
            assert_eq!(submit(&mut app, "/model"), None);
            assert!(app.overlay.is_none());
            assert_eq!(submit(&mut app, "/quit"), None);
            assert_eq!(submit(&mut app, "/export notes.md"), None);
            let shown = text(&mut app, AgentId::new(0));
            for why in [
                "the link was lost before /limits was answered",
                "not asked: there is no link",
                "could not be told to end",
                "nothing was exported: no link to box",
            ] {
                assert!(shown.contains(why), "{shown}");
            }
            let began = Instant::now();
            app.prompt_state = PromptState::new(false, History::open().unwrap());
            app.window.post(AgentId::new(0), "parsley");
            assert!(leave(app, Err(Exit::Detach)).is_ok());
            assert!(began.elapsed() < PARTING);
            let kept = state.path().join("exarch/prompt-history.json");
            let kept = std::fs::read_to_string(kept).unwrap();
            assert!(kept.contains("parsley"), "{kept}");
        }
    );
}

#[test]
fn with_no_agent_left_ctrl_d_leaves() {
    let host = testkit::host(testkit::trunk(false));
    let (mut app, _served) = app_for_host(&host);
    let leave = |app: &mut App| {
        let key = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
        app.key(key, &ctx())
    };
    assert_eq!(leave(&mut app), None);
    app.tabs.freeze(AgentId::new(0));
    assert_eq!(leave(&mut app), Some(Handoff::Detach));
    app.matrix = Matrix::Navigating(AgentId::new(0));
    assert_eq!(leave(&mut app), Some(Handoff::Detach));
}

#[test]
fn an_answer_goes_to_whoever_asked_and_to_no_later_picker() {
    let host = testkit::host(testkit::trunk(false));
    let (mut app, _served) = app_for_host(&host);
    submit(&mut app, "/model");
    let first = app.overlay_gen;
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &ctx());
    submit(&mut app, "/model");
    let loads = |app: &App| match &app.overlay {
        Some(Overlay::Picker(picker, _)) => picker.is_loading(),
        _ => panic!("the picker is open"),
    };
    app.answered(first, Answer::Models(Vec::new()));
    assert!(loads(&app));
    app.answered(app.overlay_gen, Answer::Models(Vec::new()));
    assert!(!loads(&app));
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &ctx());
    for _ in 0..2 {
        submit(&mut app, "/limits");
    }
    let main = AgentId::new(0);
    for (tab, waiting, cards) in [(7, 2, 0), (0, 1, 1), (0, 0, 2)] {
        app.answered(tab, Answer::Limits(Vec::new()));
        assert_eq!(app.awaiting.len(), waiting);
        let shown = text(&mut app, main).matches("no accounts to check").count();
        assert_eq!(shown, cards);
    }
}

#[test]
fn a_new_root_is_born_before_its_creator_dies_and_the_first_stays() {
    let host = testkit::host(testkit::trunk(false));
    let (mut app, _served) = app_for_host(&host);
    let first = app.tabs.focused();
    submit(&mut app, "/new second");
    let named = |app: &App, name: &str| app.tabs.by_name(name, |id| app.window.lives(id));
    until(&mut app, |app| named(app, "second").is_some());
    let second = named(&app, "second").expect("second root was born");

    app.tabs.set_focus(second);
    submit(&mut app, "/new");
    submit(&mut app, "/dismiss");
    let mut new_root = None;
    hear_until(&mut app, |app, event| match event {
        WindowEvent::Born(id) if app.window.log().parent(*id).is_none() => {
            new_root = Some(*id);
            false
        }
        event if died(event, second) => {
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

    app.tabs.set_focus(new_root);
    submit(&mut app, "/dismiss");
    hear_until(&mut app, |_, event| died(event, new_root));
    assert!(app.window.lives(first));
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn stop_typed_does_what_escape_does() {
    let (mut app, _served, mut root) = crate::tui::app::tests::app();
    let id = root.id();
    submit(&mut app, "/stop");
    assert!(
        !app.window.taking_back(id),
        "once quiesced there is no job to stop"
    );

    root.say("busy").unwrap();
    let (_, exchange) = testkit::take_job(&mut root.mailbox).unwrap();
    until(&mut app, |app| app.window.log().job(id).is_some());
    root.say("queued").unwrap();
    until(&mut app, |app| {
        app.window.log().recallable(id) == ["queued"]
    });
    submit(&mut app, "/stop");
    until(&mut app, |app| !app.window.taking_back(id));
    assert!(exchange.is_cancelled());
    assert_eq!(app.prompt_state.prompt_text(), "queued");
}

#[test]
fn a_resumed_exarchate_shows_every_root_with_its_note_in_its_first_frame() {
    let dir = OwnDir::for_test("tui-resumed-roots").unwrap();
    let config = || LaunchConfig {
        tools: Toolset::offered(false),
        ..LaunchConfig::for_test(&dir)
    };
    let provider = scripted("test-model", Script::new());
    let lock = crate::app::ExarchateLock::try_acquire(&dir).unwrap();
    let scratch = Arc::new(crate::app::Scratch::start(crate::app::EXARCH, &dir, lock).unwrap());
    let (host, _) = Host::start(
        config(),
        "system".into(),
        LaunchEngine::for_test(scratch.clone()),
        provider.clone(),
        ral_core::protocol::RecordedGrants::default(),
        None,
    )
    .unwrap();
    host.fleet()
        .exarchate
        .address(host.children()[0])
        .unwrap()
        .act(UserAction::Command(AgentCommand::New {
            name: Some("second".into()),
        }))
        .unwrap();
    let (mut app, served) = app_for_host(&host);
    until(&mut app, |app| {
        app.tabs
            .by_name("second", |id| app.window.lives(id))
            .is_some()
    });
    assert_eq!(host.end(), [] as [String; 0]);
    drop((app, served));

    drop(scratch);
    let (lock, mut tree) = crate::exarchates::locked_scan(&dir, std::time::Instant::now())
        .unwrap()
        .unwrap();
    let options = crate::record::recover::ResumeOptions {
        now: crate::app::now_unix_ms(),
        headless: false,
        seed: None,
        resume_on_reset: false,
        shells: crate::record::recover::OldShellStatus::Here,
    };
    let admitted = crate::exarchates::admit_resume(&mut tree, &options).unwrap();
    let scratch = Arc::new(crate::app::Scratch::resumed(crate::app::EXARCH, &dir, lock).unwrap());
    let (host, staged) = Host::resume(
        config(),
        "system".into(),
        LaunchEngine::for_test(scratch),
        Some(&provider),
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
    let (mut app, _served) = app_for_host(&host);
    for root in [first, second] {
        let shown = text(&mut app, root);
        assert!(shown.contains("resumed: 0 turns"), "{shown}");
        app.tabs.set_focus(root);
        let line = app.copy_line().expect("nothing streams");
        host.directory()
            .certify(line)
            .expect("resumed history is copyable without a prompt");
        let commits = crate::exarchate::commits(&host.fleet().exarchate.emitter(root));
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
    let recorder = trunk.emitter().clone();
    let host = testkit::host(trunk);
    let (mut app, _served) = app_for_host(&host);
    let root = app.tabs.focused();
    assert!(app.copy_line().is_ok(), "an idle root is copyable at once");
    submit(&mut app, "/context");
    let mut context = None;
    hear_until(&mut app, |_, event| match event {
        WindowEvent::Slice(commit) => {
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
                        Record::Display(crate::record::ViewEvent::Readout { .. })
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
    host.directory().certify(line).expect("its line certifies");
    assert!(app.window.lives(root));

    submit(&mut app, "/new second");
    let named = |app: &App| app.tabs.by_name("second", |id| app.window.lives(id));
    until(&mut app, |app| named(app).is_some());
    let second = named(&app).expect("second root was born");
    app.tabs.set_focus(second);
    submit(&mut app, "/dismiss");
    let mut closed = None;
    hear_until(&mut app, |app, event| {
        match event {
            WindowEvent::Slice(commit) if commit.agent() == second => {
                assert!(closed.is_none(), "no durable rows follow SessionClosed");
                if commit
                    .records()
                    .iter()
                    .any(|record| matches!(record.value(), Record::Control(Control::SessionClosed)))
                {
                    closed = Some(commit.number());
                }
            }
            event if died(event, second) => {
                assert!(app.tabs.lingering(second), "commit freezes before Gone");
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
    launch.definition = dressed(move |runtime| runtime.install_captured_builtins(&builtins));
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
    testkit::launch_child(&parent, prepared, None);
    let host = testkit::host(parent);
    ready
        .recv_timeout(WAIT)
        .expect("helper entered its real dispatch");
    let (mut app, _served) = app_for_host(&host);
    let root = app.tabs.focused();
    submit(&mut app, "please help");
    // The answer is recorded and its unfinished text retired.
    until(&mut app, |app| {
        app.latest_reply() == "waiting for help" && app.copy_line().is_ok()
    });
    helper
        .inspect(|view| assert!(view.owes(), "helper is still held, not reported"))
        .unwrap();
    assert!(app.window.lives(root));
    assert!(
        app.window.log().job(root).is_some(),
        "helper debt prevents settlement"
    );
    let line = app.copy_line().expect("copyable");
    host.directory().certify(line).expect("its line certifies");
    release.send(()).unwrap();
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn the_choice_of_a_first_model_takes_the_pictures_along() {
    let window = Window::before(ExarchateInfo::for_test(BTreeMap::new())).unwrap();
    let (jobs, _inbox) = mpsc::channel();
    let prompt = PromptState::new(false, History::default());
    let mut app = App::new(window, AgentId::new(0), prompt, jobs);
    let said = pictured("why?", &[1]);
    app.prompt_state.pictures = said.pictures.clone();
    submit(&mut app, "why?");
    assert_eq!(app.waiting, std::slice::from_ref(&said));
    let pick = PickByName {
        account: "a".into(),
        model: "m".into(),
        via: None,
        tuning: Tuning::default(),
    };
    let left = leave(app, Err(Exit::Start(Box::new(pick))));
    assert!(matches!(left, Ok((WindowExit::Picked(_, kept), _)) if kept == said));
}
