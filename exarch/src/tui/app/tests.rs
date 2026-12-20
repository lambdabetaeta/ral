use super::*;
use crate::agent::fleet::Fleet;
use crate::agent::testkit::{
    TestAgent, TestAgentSpec, single_input, take_input_without_job, take_job, test_agent,
};
use crate::bus::{FleetBus, Next, Signal, Then, Unit, UsageMeter};
use crate::record::AgentState;
use crate::record::Control;
use crate::tui::palette::READ_W;
use crate::tui::row::Row;
use crate::tui::status::StateSpan;
use std::sync::Arc;

fn prompt(vi: bool) -> PromptState {
    PromptState::new(vi, crate::tui::prompt::History::default())
}

/// The root is returned alongside its `App` because the frontend resolves
/// it through the fleet only: dropping it here would settle the agent mid-test.
pub(in crate::tui) fn app() -> (App, FleetBus, TestAgent) {
    app_born(&Born::for_test("main", None))
}

/// [`app`] over a root announced as `born`.
pub(in crate::tui) fn app_born(born: &Born) -> (App, FleetBus, TestAgent) {
    let (app, feed, root, _fleet) = app_in_fleet(born);
    (app, feed, root)
}

/// [`app_born`], with the fleet a test adds helpers to.
fn app_in_fleet(born: &Born) -> (App, FleetBus, TestAgent, Arc<Fleet>) {
    let fleet = Fleet::for_test();
    let feed = fleet.take_feed().expect("the fixture's unclaimed feed");
    let root = test_agent(&fleet, TestAgentSpec::new("main")).expect("a fresh root");
    let mut app = App::new(
        root.id(),
        born,
        Port::new(fleet.registry.clone(), UsageMeter::default()),
        Err("no project in this fixture".into()),
        prompt(false),
        Card(Vec::new()),
        mpsc::channel().0,
    );
    app.copy_sink = Some(Box::new(|_| Ok(clipboard::Copied::Whole)));
    (app, feed, root, fleet)
}

pub(in crate::tui) fn app_for_host(host: &crate::host::Host) -> App {
    let Signal::Born(id, born) = host
        .feed()
        .recv_timeout(Duration::from_secs(5))
        .expect("the host announces its root")
    else {
        panic!("the first signal is the root's birth")
    };
    App::new(
        id,
        &born,
        host.port(),
        Err("no project in this fixture".into()),
        prompt(false),
        Card(Vec::new()),
        mpsc::channel().0,
    )
}

const REST: bool = false;

fn job_commit(app: &mut App, id: AgentId, number: u64, fact: crate::record::Control) {
    app.commit(
        id,
        &Commit::placeholder(
            number,
            crate::record::NonEmpty::one(crate::record::Record::Control(fact)),
        ),
    );
}

/// Keep the exchange lease alive while the UI addresses its recorded job.
fn open_exchange(app: &mut App, root: &mut TestAgent) -> crate::bus::Lease {
    root.steer("busy".into(), None).unwrap();
    let (_, exchange) = take_job(&mut root.mailbox, REST).expect("the queued prompt starts a job");
    let job = root
        .inspect(|view| view.mail().job())
        .expect("the cell is available")
        .expect("taking the prompt records a job");
    job_commit(app, root.id(), job.get(), crate::record::Control::JobOpened);
    exchange
}

pub(in crate::tui) fn apply_signal(app: &mut App, rx: &BusReceiver, signal: Signal) {
    match signal {
        Signal::Synced { agent, through } => app.synced(agent, through),
        Signal::Born(id, born) => app.born(id, &born),
        Signal::Commit(id, commit) => app.commit(id, &commit),
        Signal::Transient(id, transient) => app.transient(id, transient, rx),
    }
}

/// A scripted bureau and a bare session: the handles a command is serviced against.
pub(in crate::tui) fn ctx() -> CommandCtx<'static> {
    static BUREAU: Bureau =
        Bureau::Scripted(std::sync::Mutex::new(std::collections::VecDeque::new()));
    static CWD: std::sync::LazyLock<ral_core::path::CwdPath> =
        std::sync::LazyLock::new(|| ral_core::host::cwd().expect("test process has a cwd"));
    static INFO: std::sync::LazyLock<SessionInfo<'static>> =
        std::sync::LazyLock::new(|| SessionInfo {
            system_size: 0,
            system_files: &[],
            profile: "",
            extend: None,
            restrict_files: &[],
            cwd: &CWD,
        });
    CommandCtx {
        bureau: &BUREAU,
        info: &INFO,
    }
}

fn born(app: &mut App, id: AgentId, name: &str, parent: AgentId) {
    app.born(id, &Born::for_test(name, Some(parent)));
}

fn text(app: &mut App, id: AgentId) -> String {
    let w = app
        .tabs
        .scrollback_mut(id)
        .expect("the tab under test has a scrollback")
        .render_window(READ_W, 40);
    w.lines
        .iter()
        .map(Row::plain)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn recording_failure_ends_only_its_tab_and_leaves_an_independent_root_usable() {
    for poison in [false, true] {
        recording_failure_with_independent_root(poison);
    }
}

fn recording_failure_with_independent_root(poison: bool) {
    use crate::agent::Prompt;
    use crate::agent::outcome::Outcome;
    use crate::agent::testkit::human_child;
    use crate::agent::testkit::{attach, scripted, set_provider, trunk};
    use crate::provider::scripted::{Reply, Script};
    use crate::record::Memory;
    use ral_core::process::SessionScope;

    let root = trunk(false);
    let id = root.id();
    let fleet = root.fleet.clone();
    let mut other = human_child(&root, Memory::Amnemon, Some("independent".into()))
        .expect("an independent root");
    let feed = fleet.take_feed().expect("the fleet's unclaimed feed");
    let born = Born {
        log_dir: root.log_dir().clone(),
        name: "main".into(),
        parent: None,
        resumed: None,
        reader: root.seam().reader(),
    };
    let other_born = Born {
        log_dir: other.log_dir().clone(),
        name: other.address().name().to_owned(),
        parent: None,
        resumed: None,
        reader: other.seam().reader(),
    };
    if poison {
        root.seam().poison_append();
    } else {
        root.seam().fail_after(7);
    }
    let recorder = root.seam().clone();
    let thread = root
        .launch(
            born,
            Some(crate::bus::Input::Human {
                text: "must be recorded before sending".into(),
                preface: None,
            }),
        )
        .expect("the owner thread starts");
    let rx = feed.rx();
    let Signal::Born(born_id, born) = rx.recv_timeout(Duration::from_secs(5)).unwrap() else {
        panic!("birth precedes the owner's output");
    };
    assert_eq!(born_id, id);
    let mut app = App::new(
        id,
        &born,
        Port::new(fleet.registry.clone(), fleet.bus.meter()),
        Err("no project in this fixture".into()),
        prompt(false),
        Card(Vec::new()),
        mpsc::channel().0,
    );
    app.born(other.id(), &other_born);
    if !poison {
        let initial = rx.try_recv().expect("birth installs the initial watermark");
        assert!(matches!(initial, Signal::Synced { agent, .. } if agent == id));
        apply_signal(&mut app, rx, initial);
    }
    let mut faults = 0;
    loop {
        let signal = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the failed owner ends");
        assert!(!matches!(&signal, Signal::Born(agent, _) if *agent == id));
        if poison {
            assert!(!matches!(
                &signal,
                Signal::Commit(..) | Signal::Synced { .. }
            ));
        }
        let died = match &signal {
            Signal::Transient(agent, Transient::Fault { .. }) if *agent == id => {
                faults += 1;
                false
            }
            Signal::Transient(agent, Transient::Died { failures }) if *agent == id => {
                let cause = recorder.check_available().unwrap_err().to_string();
                assert!(
                    failures.contains(&cause),
                    "Died carries the recording failure"
                );
                assert!(
                    fleet.registry.resolve("main").is_none(),
                    "the name leaves before Died"
                );
                assert_eq!(faults, 1, "the fault precedes Died");
                true
            }
            _ => false,
        };
        apply_signal(&mut app, rx, signal);
        if died {
            break;
        }
    }
    thread.join().unwrap();
    assert!(rx.drain_pending().is_empty(), "Died is the final signal");
    assert!(matches!(
        app.tabs.status(id).unwrap().state,
        StateSpan::Ended
    ));
    assert!(app.tabs.lingering(id));
    assert_eq!(app.tabs.focused(), other.id());
    assert!(other.address().is_live() && app.is_steerable());

    let provider = scripted(
        "test-model",
        Script::new().then(Reply::text("still usable")),
    );
    set_provider(&mut other, provider);
    attach(&other);
    assert!(matches!(
        other.deliberate_with_prompt(
            &SessionScope::default().child(),
            Prompt::human("independent work".into()),
        ),
        Ok(Outcome::Complete)
    ));
    other
        .check_available()
        .expect("the independent writer remains usable");
    assert!(format!("{:?}", other.rendered_messages()).contains("still usable"));
    drop(other);
    assert!(fleet.registry.is_empty());
}

#[test]
fn resting_helper_delivers_late_write_failure_and_poison_before_death() {
    use crate::agent::Prompt;
    use crate::agent::outcome::Outcome;
    use crate::agent::testkit::{attach, ral_call, scripted, set_provider, trunk};
    use crate::bus::Input;
    use crate::provider::scripted::{Reply, Script};
    use crate::record::{ChildStatus, Display};
    use ral_core::process::SessionScope;
    use ral_core::test_helper::eventually;

    for poison in [false, true] {
        let mut parent = trunk(false);
        let fleet = parent.fleet.clone();
        let mut child = parent.fresh_child_named("failing").unwrap();
        let id = child.id();
        let recorder = child.seam().clone();
        let handle = child.address().clone();
        let path = child.log_dir().path().join("record.jsonl");
        set_provider(
            &mut child,
            scripted(
                "test-model",
                Script::new().then(Reply::tool_calls(vec![ral_call(
                    "reply",
                    "exarch-agents `reply ()",
                )])),
            ),
        );
        let feed = fleet.take_feed().expect("the fleet's unclaimed feed");
        let parent_born = Born {
            log_dir: parent.log_dir().clone(),
            name: parent.address().name().to_owned(),
            parent: None,
            resumed: None,
            reader: parent.seam().reader(),
        };
        let mut app = App::new(
            parent.id(),
            &parent_born,
            Port::new(fleet.registry.clone(), fleet.bus.meter()),
            Err("no project in this fixture".into()),
            prompt(false),
            Card(Vec::new()),
            mpsc::channel().0,
        );
        let born = Born {
            log_dir: child.log_dir().clone(),
            name: "failing".into(),
            parent: Some(parent.id()),
            resumed: None,
            reader: recorder.reader(),
        };
        let thread = child
            .launch(
                born,
                Some(Input::Task(crate::bus::AgentMessage {
                    from: parent.id(),
                    from_name: parent.address().name().to_owned(),
                    text: "reply then rest".into(),
                })),
            )
            .unwrap();
        assert!(
            eventually(Duration::from_secs(5), || {
                handle
                    .inspect(|view| {
                        (view.mail().job().is_none()
                            && matches!(view.report(), Some(ChildStatus::Replied(_))))
                        .then_some(())
                    })
                    .expect("the cell is available")
            })
            .is_some(),
            "the helper replies and rests before its writer fails"
        );
        recorder.check_available().unwrap();
        if poison {
            recorder.poison_append();
        } else {
            recorder.fail_after(11);
            assert!(
                recorder
                    .emit(Display::Answer {
                        text: "late".into()
                    })
                    .is_err()
            );
        }
        let cause = recorder.check_available().unwrap_err().to_string();
        let bytes = std::fs::read(&path).unwrap();
        let rx = feed.rx();
        let mut faults = 0;
        loop {
            let signal = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("the failed owner retires");
            let died =
                matches!(&signal, Signal::Transient(agent, Transient::Died { .. }) if *agent == id);
            match &signal {
                Signal::Born(agent, _) => {
                    let agent = *agent;
                    apply_signal(&mut app, rx, signal);
                    app.tabs.set_focus(agent);
                    continue;
                }
                Signal::Transient(agent, Transient::Fault { text }) if *agent == id => {
                    faults += 1;
                    assert!(text.contains(&cause), "{text}");
                }
                _ => {}
            }
            if died {
                assert_eq!(faults, 1, "the fault precedes Died");
                assert!(!handle.is_live());
                let reply = take_input_without_job(&mut parent.mailbox, REST)
                    .expect("the already-owed reply precedes retirement");
                assert!(matches!(reply, Input::Child {
                    id: child_id, status: ChildStatus::Replied(_), ..
                } if child_id == id));
            }
            apply_signal(&mut app, rx, signal);
            if died {
                break;
            }
        }
        thread.join().unwrap();
        assert_eq!(faults, 1);
        assert!(app.tabs.lingering(id));
        assert_eq!(app.tabs.focused(), parent.id());
        let frozen = text(&mut app, id);
        app.transient(id, Transient::State(AgentState::Ready), rx);
        app.transient(id, Transient::Token("must not revive".into()), rx);
        assert!(matches!(
            app.tabs.status(id).unwrap().state,
            StateSpan::Ended
        ));
        assert_eq!(text(&mut app, id), frozen);
        assert_eq!(
            recorder
                .emit(Display::Answer {
                    text: "refused".into()
                })
                .unwrap_err()
                .to_string(),
            cause
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(app.is_steerable() && parent.address().is_live());
        let provider = scripted(
            "test-model",
            Script::new().then(Reply::text("still usable")),
        );
        set_provider(&mut parent, provider);
        attach(&parent);
        assert!(matches!(
            parent.deliberate_with_prompt(
                &SessionScope::default().child(),
                Prompt::human("independent work".into()),
            ),
            Ok(Outcome::Complete)
        ));
        assert!(parent.check_available().is_ok());
        assert!(format!("{:?}", parent.rendered_messages()).contains("still usable"));
        drop(parent);
        assert!(fleet.registry.is_empty());
    }
}

#[test]
fn escape_and_ctrl_c_stop_the_recorded_root_or_helper_job_and_recall_text() {
    use crate::bus::AgentAddress;
    use crate::bus::Input;
    use ral_core::process::CancelCause;

    for helper_focused in [false, true] {
        for key in [
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        ] {
            let fleet = Fleet::for_test();
            let mut root = test_agent(&fleet, TestAgentSpec::new("main")).unwrap();
            let mut app = App::new(
                root.id(),
                &Born::for_test("main", None),
                Port::new(fleet.registry.clone(), UsageMeter::default()),
                Err("no project in this fixture".into()),
                prompt(false),
                Card(Vec::new()),
                mpsc::channel().0,
            );
            let mut child = test_agent(
                &fleet,
                TestAgentSpec::child("child", &root, root.mailbox.home().child()),
            )
            .unwrap();
            born(&mut app, child.id(), "child", root.id());
            let root_exchange = open_exchange(&mut app, &mut root);
            let child_exchange = open_exchange(&mut app, &mut child);
            let root_handle = AgentAddress::clone(&root);
            let child_handle = AgentAddress::clone(&child);
            let (focused, mailbox, exchange, untouched) = if helper_focused {
                (
                    &child_handle,
                    &mut child.mailbox,
                    &child_exchange,
                    &root_exchange,
                )
            } else {
                (
                    &root_handle,
                    &mut root.mailbox,
                    &root_exchange,
                    &child_exchange,
                )
            };
            app.tabs.set_focus(focused.id());
            let job = app.tabs.focused_job().expect("JobOpened addresses Stop");
            focused.steer("one".into(), None).unwrap();
            focused.command(Command::Read(Read::Resources)).unwrap();
            focused.steer("two\n界\n".into(), None).unwrap();
            app.prompt_state.set_prompt("unfinished draft");

            app.key(key, &ctx());

            assert_eq!(exchange.cause(), Some(CancelCause::Interrupted));
            assert!(!untouched.is_cancelled());
            assert!(
                root_handle.is_live() && child_handle.is_live(),
                "Stop ends no lives"
            );
            assert_eq!(focused.queued(), ["/resources"]);
            let recalled = app.prompt_state.prompt_text();
            ["one", "two\n界", "unfinished draft"]
                .iter()
                .try_fold(0, |from, part| {
                    recalled[from..].find(part).map(|at| from + at + part.len())
                })
                .unwrap_or_else(|| {
                    panic!("queued prompts and draft are all recalled: {recalled:?}")
                });
            assert_eq!(app.tabs.focused_job(), Some(job), "Stop is not settlement");
            let Next::Hand(mut hand) = mailbox.next(REST) else {
                panic!("the unrecalled command is lent");
            };
            assert!(matches!(
                hand.take(Then::Nothing, vec![]).unwrap(),
                Some((_, Unit::Command(_, Command::Read(Read::Resources))))
            ));
            drop(hand);
            assert!(matches!(
                mailbox.next(REST),
                Next::Settled { stopped: true, .. }
            ));
            job_commit(
                &mut app,
                focused.id(),
                job.get() + 1,
                Control::JobSettled { job, stopped: true },
            );
            assert_eq!(app.tabs.focused_job(), None);
            app.key(key, &ctx());
            assert_eq!(app.prompt_state.prompt_text(), recalled);

            focused.steer("next".into(), None).unwrap();
            let Next::Take {
                mut hand,
                exchange: next,
            } = mailbox.next(REST)
            else {
                panic!("a new exchange takes the next prompt");
            };
            let prompt = single_input(hand.take(Then::Nothing, vec![]).unwrap().unwrap().1);
            drop(hand);
            assert!(matches!(prompt, Input::Human { text, .. } if text == "next"));
            assert!(!next.is_cancelled());
            assert!(child_handle.is_live());
        }
    }
}

#[test]
fn escape_on_a_root_with_a_working_helper_keeps_the_helper_and_its_report_continues_the_job() {
    use crate::bus::Input;
    use crate::record::ChildStatus;
    use ral_core::process::CancelCause;

    let (mut app, _rx, mut root, fleet) = app_in_fleet(&Born::for_test("main", None));
    let mut helper = test_agent(
        &fleet,
        TestAgentSpec::child("helper", &root, root.mailbox.home().child()),
    )
    .unwrap();
    crate::agent::testkit::take_task(&mut helper.mailbox);
    born(&mut app, helper.id(), "helper", root.id());
    let root_exchange = open_exchange(&mut app, &mut root);
    let job = root
        .inspect(|view| view.mail().job())
        .expect("the cell is available")
        .expect("the root's job is open");

    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &ctx());

    assert_eq!(root_exchange.cause(), Some(CancelCause::Interrupted));
    assert!(helper.is_live(), "Stop preserves helpers");
    assert!(!helper.mailbox.home().is_cancelled());
    helper
        .deliver_report(ChildStatus::Stopped)
        .expect("the helper reports");
    let Some((Input::Child { id, .. }, exchange)) = take_job(&mut root.mailbox, REST) else {
        panic!("the helper's report wakes the stopped root");
    };
    assert_eq!(id, helper.id());
    assert!(!exchange.is_cancelled(), "the report runs a live exchange");
    assert_eq!(
        root.inspect(|view| view.mail().job())
            .expect("the cell is available"),
        Some(job),
        "the same job continues"
    );
    assert!(matches!(
        root.mailbox.next(REST),
        Next::Settled { stopped: true, .. }
    ));
    job_commit(
        &mut app,
        root.id(),
        job.get() + 1,
        Control::JobSettled { job, stopped: true },
    );
    assert_eq!(app.tabs.focused_job(), None);
}

#[test]
fn escape_waits_for_job_opened_and_does_nothing_after_job_settled() {
    let (mut app, _, mut root) = app();
    let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
    root.steer("waiting at rest".into(), None).unwrap();
    app.prompt_state.set_prompt("draft");
    app.key(esc, &ctx());
    assert_eq!(root.queued(), ["waiting at rest"]);
    let (_, exchange) = take_job(&mut root.mailbox, REST).expect("the queued prompt starts a job");
    let job = root
        .inspect(|view| view.mail().job())
        .expect("the cell is available")
        .unwrap();
    app.key(esc, &ctx());
    assert!(
        !exchange.is_cancelled(),
        "the UI has not observed JobOpened"
    );
    job_commit(&mut app, root.id(), job.get(), Control::JobOpened);
    app.key(esc, &ctx());
    assert!(exchange.is_cancelled());
    assert!(matches!(
        root.mailbox.next(REST),
        Next::Settled { stopped: true, .. }
    ));
    job_commit(
        &mut app,
        root.id(),
        job.get() + 1,
        Control::JobSettled { job, stopped: true },
    );
    root.steer("future prompt".into(), None).unwrap();
    app.key(esc, &ctx());
    assert_eq!(root.queued(), ["future prompt"]);
    assert_eq!(app.prompt_state.prompt_text(), "draft");
}

#[test]
fn popup_and_overlay_own_escape_before_stop() {
    use crate::record::{NonEmpty, Record, Transcript, Voice};

    let mut root = crate::agent::Agent::for_test("system").unwrap();
    let born = Born {
        log_dir: root.log_dir().clone(),
        name: "main".into(),
        parent: None,
        resumed: None,
        reader: root.seam().reader(),
    };
    let mut app = App::new(
        root.id(),
        &born,
        Port::new(root.fleet.registry.clone(), UsageMeter::default()),
        Err("no project in this fixture".into()),
        prompt(false),
        Card(Vec::new()),
        mpsc::channel().0,
    );
    let feed = crate::agent::testkit::observe(&root);
    let rx = feed.rx();
    root.address().steer("busy".into(), None).unwrap();
    let (_, exchange) = take_job(&mut root.mailbox, REST).expect("the queued prompt starts a job");
    let handle = root.address();
    handle.steer("queued".into(), None).unwrap();
    for signal in rx.drain_pending() {
        apply_signal(&mut app, rx, signal);
    }
    app.prompt_state.set_prompt("/th");
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &ctx());
    assert!(app.prompt_state.menu().is_none());
    assert!(!exchange.is_cancelled());
    assert_eq!(handle.queued(), ["queued"]);
    assert_eq!(app.prompt_state.prompt_text(), "/th");

    let commit = root
        .seam()
        .commit(NonEmpty::one(Record::Transcript(Transcript::UserPrompt {
            turn: 1,
            text: "hello".into(),
            voice: Voice::Human,
            preface: None,
        })))
        .unwrap();
    app.commit(root.id(), &commit);
    for cancel in [
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
    ] {
        rewind::rewind(&mut app);
        assert!(app.overlay.is_some());
        app.key(cancel, &ctx());
        assert!(app.overlay.is_none());
        assert!(!exchange.is_cancelled());
        assert_eq!(handle.queued(), ["queued"]);
        assert_eq!(app.prompt_state.prompt_text(), "/th");
    }
}

#[test]
fn unbracketed_burst_controls_reach_the_draft_without_accepting_completion() {
    use crate::tui::paste_burst::{Input, PasteBurst};
    use std::time::Instant;

    let (mut app, _, _root) = app();
    app.prompt_state.set_prompt("/t");
    assert!(app.prompt_state.menu().is_some());
    let now = Instant::now();
    let mut burst = PasteBurst::default();
    for code in [KeyCode::Char('h'), KeyCode::Enter, KeyCode::Tab] {
        assert_eq!(burst.key(KeyEvent::new(code, KeyModifiers::NONE), now), []);
    }
    for input in burst.flush_due(burst.deadline().expect("pending burst")) {
        match input {
            Input::Key(key) => assert_eq!(app.key(key, &ctx()), None),
            Input::Paste(text) => app.paste(&text, &ctx()),
        }
    }
    assert_eq!(app.prompt_state.prompt_text(), "/th\n\t");
    assert!(app.prompt_state.menu().is_none());
}

#[test]
fn watch_only_tabs_cannot_paste_or_accept_a_popup() {
    let (mut app, _, root) = app();
    app.prompt_state.set_prompt("/th");
    let child = AgentId::new(root.id().get() + 1);
    born(&mut app, child, "watch", root.id());
    app.tabs.set_focus(child);
    assert!(!app.is_steerable());
    app.paste("must not enter the draft", &ctx());
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &ctx());
    assert_eq!(app.prompt_state.prompt_text(), "/th");
}

#[test]
fn modified_enter_neither_submits_nor_accepts_completion() {
    for modifiers in [
        KeyModifiers::SHIFT,
        KeyModifiers::ALT,
        KeyModifiers::CONTROL,
    ] {
        let (mut app, _, _root) = app();
        app.prompt_state.set_prompt("/th");
        app.key(KeyEvent::new(KeyCode::Enter, modifiers), &ctx());
        let draft = app.prompt_state.prompt_text();
        assert_ne!(draft, "");
        assert_ne!(draft, "/thinking");
        assert_eq!(
            key_action(&KeyEvent::new(KeyCode::Enter, modifiers), true),
            KeyAction::Edit
        );
    }
}

#[test]
fn routing_boundaries_disarm_the_external_editor_prefix() {
    for code in [
        KeyCode::Enter,
        KeyCode::Esc,
        KeyCode::Char('c'),
        KeyCode::Tab,
    ] {
        let (mut app, _, root) = app();
        born(
            &mut app,
            AgentId::new(root.id().get() + 1),
            "child",
            root.id(),
        );
        app.prefix = Some(Prefix::CtrlX);
        let modifiers = if code == KeyCode::Char('c') {
            KeyModifiers::CONTROL
        } else {
            KeyModifiers::NONE
        };
        assert_eq!(app.key(KeyEvent::new(code, modifiers), &ctx()), None);
        assert_eq!(app.prefix, None, "{code:?} must disarm C-x");
    }
}

#[test]
fn external_editor_chords_return_to_the_loop_without_submitting() {
    let (mut app, _, mut root) = app();
    let exchange = open_exchange(&mut app, &mut root);
    app.prompt_state.set_prompt("draft");
    let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
    assert_eq!(app.key(ctrl('g'), &ctx()), Some(Handoff::Compose));
    assert_eq!(app.key(ctrl('x'), &ctx()), None);
    assert_eq!(app.key(ctrl('e'), &ctx()), Some(Handoff::Compose));
    assert_eq!(app.prefix, None);
    assert!(!exchange.is_cancelled());
    assert_eq!(app.prompt_state.prompt_text(), "draft");
}

#[test]
fn transcript_clipboard_refuses_provisional_records_and_unrecorded_streams() {
    let (mut app, _, _root) = app();
    let id = app.tabs.focused();
    app.commit(
        id,
        &Commit::placeholder(
            1,
            crate::record::NonEmpty::one(crate::record::Record::Display(
                crate::record::Display::Answer {
                    text: "recorded\\n".into(),
                },
            )),
        ),
    );
    let copied = Arc::new(std::sync::Mutex::new(Vec::new()));
    let output = copied.clone();
    app.copy_sink = Some(Box::new(move |text| {
        output.lock().unwrap().push(text.to_string());
        Ok(clipboard::Copied::Whole)
    }));
    app.apply(Effect::Copy("recorded".into()));
    assert!(copied.lock().unwrap().is_empty());
    app.synced(id, 1);
    app.apply(Effect::Copy("recorded".into()));
    assert_eq!(*copied.lock().unwrap(), ["recorded"]);
    app.with_scrollback(id, |sb| sb.push_token("unrecorded"));
    app.apply(Effect::Copy("unrecorded".into()));
    assert_eq!(*copied.lock().unwrap(), ["recorded"]);
    assert!(!app.copy_ready(), "/copy shares the same gate");
}

fn copy_chords() -> Vec<KeyEvent> {
    let mut chords = Vec::new();
    for c in ['c', 'C'] {
        for modifiers in [
            KeyModifiers::CONTROL,
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            KeyModifiers::SUPER,
        ] {
            chords.push(KeyEvent::new(KeyCode::Char(c), modifiers));
        }
    }
    chords.push(KeyEvent::new(KeyCode::Insert, KeyModifiers::CONTROL));
    chords
}

fn select_prompt(app: &mut App) -> String {
    app.prompt_state.set_prompt("select this draft");
    mouse_frame(app);
    for (kind, column) in [
        (MouseEventKind::Down(MouseButton::Left), 2),
        (MouseEventKind::Drag(MouseButton::Left), 8),
        (MouseEventKind::Up(MouseButton::Left), 8),
    ] {
        left_mouse(app, kind, column, 10);
    }
    app.prompt_state.selection_text().expect("selected prompt")
}

#[test]
fn every_copy_alias_preserves_failed_selection_and_retries_without_interrupting() {
    for chord in copy_chords() {
        let (mut app, _, mut root) = app();
        let exchange = open_exchange(&mut app, &mut root);
        let selected = select_prompt(&mut app);
        let expected = selected.clone();
        let attempts = std::rc::Rc::new(std::cell::Cell::new(0));
        let writes = attempts.clone();
        app.copy_sink = Some(Box::new(move |text| {
            assert_eq!(text, expected);
            let attempt = writes.get();
            writes.set(attempt + 1);
            if attempt == 0 {
                Err(std::io::Error::other("scripted clipboard failure"))
            } else {
                Ok(clipboard::Copied::Whole)
            }
        }));
        app.key(chord, &ctx());
        assert_eq!(attempts.get(), 1);
        assert_eq!(app.prompt_state.selection_text(), Some(selected));
        assert!(!exchange.is_cancelled());
        app.key(chord, &ctx());
        assert_eq!(attempts.get(), 2);
        assert!(app.prompt_state.selection_text().is_none());
        assert!(!exchange.is_cancelled());
        assert_eq!(app.prompt_state.prompt_text(), "select this draft");
    }
}

#[test]
fn copy_chord_is_gated_like_right_click_copy() {
    let (mut app, _, mut root) = app();
    let exchange = open_exchange(&mut app, &mut root);
    let selected = select_prompt(&mut app);
    app.copy_sink = Some(Box::new(|_| panic!("copy is gated")));
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);

    let child = AgentId::new(root.id().get() + 1);
    born(&mut app, child, "watch", root.id());
    app.tabs.set_focus(child);
    assert!(!app.is_steerable());
    app.key(ctrl_c, &ctx());
    app.tabs.set_focus(root.id());
    assert_eq!(app.prompt_state.selection_text(), Some(selected.clone()));

    app.matrix_nav(Nav::Toggle);
    assert!(app.matrix_navigating());
    app.key(ctrl_c, &ctx());
    assert!(app.matrix_navigating());
    assert_eq!(app.prompt_state.selection_text(), Some(selected));
    assert!(
        exchange.is_cancelled(),
        "Ctrl-C interrupts under the matrix"
    );
}

#[test]
fn right_click_copies_only_an_explicit_prompt_selection() {
    let (mut app, _, mut root) = app();
    let exchange = open_exchange(&mut app, &mut root);
    let selected = select_prompt(&mut app);
    app.copy_sink = Some(Box::new(|_| panic!("right click outside prompt")));
    left_mouse(&mut app, MouseEventKind::Down(MouseButton::Right), 2, 1);
    assert_eq!(app.prompt_state.selection_text(), Some(selected.clone()));
    app.copy_sink = Some(Box::new(|_| Err(std::io::Error::other("try again"))));
    left_mouse(&mut app, MouseEventKind::Down(MouseButton::Right), 4, 10);
    assert_eq!(app.prompt_state.selection_text(), Some(selected.clone()));
    app.copy_sink = Some(Box::new(move |text| {
        assert_eq!(text, selected);
        Ok(clipboard::Copied::Whole)
    }));
    left_mouse(&mut app, MouseEventKind::Down(MouseButton::Right), 4, 10);
    assert!(app.prompt_state.selection_text().is_none());
    app.copy_sink = Some(Box::new(|_| panic!("no selection to copy")));
    left_mouse(&mut app, MouseEventKind::Down(MouseButton::Right), 4, 10);
    assert!(app.mouse_owner.is_none());
    assert!(!exchange.is_cancelled());
}

#[test]
fn right_click_does_not_steal_an_owned_drag() {
    let (mut app, _, _root) = app();
    select_prompt(&mut app);
    left_mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 2, 10);
    left_mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 8, 10);
    let selected = app.prompt_state.selection_text();
    assert!(selected.is_some());
    app.copy_sink = Some(Box::new(|_| panic!("a left drag owns the gesture")));
    left_mouse(&mut app, MouseEventKind::Down(MouseButton::Right), 4, 10);
    assert!(matches!(app.mouse_owner, Some(MouseOwner::Prompt(_))));
    assert_eq!(app.prompt_state.selection_text(), selected);
    left_mouse(&mut app, MouseEventKind::Up(MouseButton::Left), 8, 10);
    assert!(app.mouse_owner.is_none());
}

#[test]
fn history_search_enter_accepts_without_submitting() {
    let (mut app, _, _root) = app();
    app.prompt_state.set_prompt("historical prompt");
    assert!(app.prompt_state.submit().is_some());
    app.prompt_state.set_prompt("draft");
    app.key(
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
        &ctx(),
    );
    assert!(app.prompt_state.is_searching());
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &ctx());
    assert!(!app.prompt_state.is_searching());
    assert_eq!(app.prompt_state.prompt_text(), "historical prompt");
}

#[test]
fn history_search_cancel_preserves_the_draft_without_interrupting() {
    for cancel in [
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
    ] {
        let (mut app, _, mut root) = app();
        let exchange = open_exchange(&mut app, &mut root);
        app.prompt_state.set_prompt("historical prompt");
        assert!(app.prompt_state.submit().is_some());
        app.prompt_state.set_prompt("unfinished draft");
        app.key(
            KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
            &ctx(),
        );
        assert!(app.prompt_state.is_searching());
        assert_eq!(app.key(cancel, &ctx()), None);
        assert!(!app.prompt_state.is_searching());
        assert_eq!(app.prompt_state.prompt_text(), "unfinished draft");
        assert!(!exchange.is_cancelled());
    }
}

#[test]
fn matrix_cursor_does_not_change_focus_until_enter() {
    let (mut app, _, root) = app();
    let child = AgentId::new(root.id().get() + 1);
    born(&mut app, child, "child", root.id());

    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
    app.key(key(KeyCode::Tab), &ctx());
    assert!(app.matrix_navigating(), "Tab enters the matrix");
    assert_eq!(
        app.matrix_cursor(&app.tabs.rows()),
        Some(root.id()),
        "the cursor starts on the attached agent"
    );

    app.key(key(KeyCode::Down), &ctx());
    assert_eq!(
        app.matrix_cursor(&app.tabs.rows()),
        Some(child),
        "arrows move the matrix cursor"
    );
    assert_eq!(
        app.tabs.focused(),
        root.id(),
        "moving the cursor does not retarget the prompt"
    );

    app.key(key(KeyCode::Enter), &ctx());
    assert_eq!(app.tabs.focused(), child, "Enter attaches to the cursor");
    assert!(!app.matrix_navigating(), "and leaves the matrix");
}

#[test]
fn esc_leaves_the_matrix_without_moving_focus_or_stopping_the_job() {
    let (mut app, _, mut root) = app();
    let exchange = open_exchange(&mut app, &mut root);
    root.steer("queued".into(), None).unwrap();
    born(
        &mut app,
        AgentId::new(root.id().get() + 1),
        "child",
        root.id(),
    );

    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
    app.key(key(KeyCode::Tab), &ctx());
    app.key(key(KeyCode::Down), &ctx());
    app.key(key(KeyCode::Esc), &ctx());

    assert!(!app.matrix_navigating(), "Esc leaves the surface");
    assert!(!exchange.is_cancelled());
    assert_eq!(root.queued(), ["queued"]);
    assert_eq!(
        app.tabs.focused(),
        root.id(),
        "an abandoned cursor attaches to nothing"
    );
}

#[test]
fn matrix_mode_swallows_prompt_editing() {
    let (mut app, _, root) = app();
    born(
        &mut app,
        AgentId::new(root.id().get() + 1),
        "child",
        root.id(),
    );
    app.prompt_state.set_prompt("draft");
    app.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &ctx());
    app.key(
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
        &ctx(),
    );
    assert_eq!(
        app.prompt_state.prompt_text(),
        "draft",
        "matrix keys cannot edit the prompt"
    );
}

/// A tab in the linger window has rendered its final frame: a straggler
/// from a worker whose cancel it outran must not paint into it.
#[test]
fn a_dying_tab_admits_no_straggler() {
    use crate::record::{Commit, Display, NonEmpty, Record};

    let (mut app, feed, root) = app();
    let helper = AgentId::new(root.id().get() + 1);
    born(&mut app, helper, "helper", root.id());
    let number = 1;
    app.commit(
        helper,
        &Commit::placeholder(
            number,
            NonEmpty::one(Record::Display(Display::Answer {
                text: "alive".into(),
            })),
        ),
    );
    app.transient(helper, Transient::Died { failures: vec![] }, feed.rx());
    let frozen = text(&mut app, helper);

    let number = 2;
    app.commit(
        helper,
        &Commit::placeholder(
            number,
            NonEmpty::one(Record::Display(Display::Answer {
                text: "straggler".into(),
            })),
        ),
    );

    assert_eq!(
        text(&mut app, helper),
        frozen,
        "a dying tab admits no post-mortem commit"
    );
}

/// A `/clear` starts the mirror over, and the agent's pins and state with it.
#[test]
fn a_clear_wipes_the_pins_and_the_state() {
    use crate::bus::Signal;
    use crate::record::{Emitter as Recorder, Transcript, Voice};

    let dir = ral_core::own::OwnDir::for_test("clear").expect("a test directory");
    let recorder = Recorder::create(&dir).expect("a record log");
    let fleet = Fleet::for_test();
    let root = test_agent(&fleet, TestAgentSpec::new("main")).expect("a fresh root");
    let feed = fleet.take_feed().expect("the fixture's unclaimed feed");
    recorder.attach(fleet.bus.sink(root.id()));
    let rx = feed.rx();
    let born = Born {
        log_dir: ral_core::own::OwnDir::clone(&dir),
        reader: recorder.reader(),
        ..Born::for_test("main", None)
    };
    let mut app = App::new(
        root.id(),
        &born,
        Port::new(fleet.registry.clone(), UsageMeter::default()),
        Err("no project in this fixture".into()),
        prompt(false),
        Card(Vec::new()),
        mpsc::channel().0,
    );
    let hear = |app: &mut App| {
        for signal in rx.drain_pending() {
            if let Signal::Commit(id, commit) = signal {
                app.commit(id, &commit);
            }
        }
    };

    let _recorded = recorder
        .emit(Transcript::UserPrompt {
            turn: 1,
            text: "before".into(),
            voice: Voice::Human,
            preface: None,
        })
        .expect("the log appends");
    hear(&mut app);
    app.transient(root.id(), Transient::State(AgentState::Evaluating), rx);
    app.transient(
        root.id(),
        Transient::Pin {
            key: "tasks".into(),
            card: Card(Vec::new()),
        },
        rx,
    );
    let status = app.tabs.status(root.id()).expect("root has a status");
    assert!(
        matches!(
            status.state,
            StateSpan::Active {
                state: AgentState::Evaluating,
                ..
            }
        ) && !status.pins().is_empty()
    );

    let _recorded = recorder.emit(Transcript::Cleared).expect("the log appends");
    hear(&mut app);

    let status = app.tabs.status(root.id()).expect("root has a status");
    assert!(
        matches!(
            status.state,
            StateSpan::Active {
                state: AgentState::Ready,
                ..
            }
        ) && status.pins().is_empty(),
        "the clear wiped both"
    );
}

/// Enter in `/rewind` rewinds the tab the overlay was opened on, whichever
/// tab has focus by then.
#[test]
fn rewind_acts_on_the_tab_it_was_opened_on() {
    use crate::record::{Commit, NonEmpty, Record, Transcript, Voice};

    let fleet = Fleet::for_test();
    let mut root = test_agent(&fleet, TestAgentSpec::new("main")).expect("a fresh root");
    let mut app = App::new(
        root.id(),
        &Born::for_test("main", None),
        Port::new(fleet.registry.clone(), UsageMeter::default()),
        Err("no project in this fixture".into()),
        prompt(false),
        Card(Vec::new()),
        mpsc::channel().0,
    );
    let child = AgentId::new(root.id().get() + 1);
    born(&mut app, child, "child", root.id());
    app.commit(
        root.id(),
        &Commit::placeholder(
            1,
            NonEmpty::one(Record::Transcript(Transcript::UserPrompt {
                turn: 1,
                text: "hello".into(),
                voice: Voice::Human,
                preface: None,
            })),
        ),
    );

    rewind::rewind(&mut app);
    app.tabs.set_focus(child);
    app.overlay_input(&Input::Key(KeyCode::Enter), &ctx());

    assert!(app.overlay.is_none(), "Enter closes the overlay");
    let Next::Hand(mut hand) = root.mailbox.next(REST) else {
        panic!("the rewind went to the tab it was opened on");
    };
    assert!(matches!(
        hand.take(Then::Nothing, vec![]).unwrap(),
        Some((_, Unit::Command(_, Command::Rewrite(Rewrite::Rewind(1)))))
    ));
}

/// A frame of another tab drops the selection made on the last one.
#[test]
fn a_frame_of_another_tab_clears_the_selection() {
    use crate::tui::gesture::{FrameGeom, GestureState};
    use ratatui::layout::Rect;

    let at = |kind, column| MouseEvent {
        kind,
        column,
        row: 1,
        modifiers: KeyModifiers::NONE,
    };
    let frame = |tab| FrameGeom {
        text: Rect::new(0, 0, 20, 5),
        offset: 0,
        tab,
    };
    let (a, b) = (AgentId::new(1), AgentId::new(2));
    let mut gesture = GestureState::new();
    gesture.record_frame(frame(a));
    gesture.press(at(MouseEventKind::Down(MouseButton::Left), 1));
    let _ = gesture.drag(at(MouseEventKind::Drag(MouseButton::Left), 4), 3);
    assert!(gesture.selection().is_some());

    gesture.record_frame(frame(a));
    assert!(gesture.selection().is_some(), "the same tab keeps it");
    gesture.record_frame(frame(b));
    assert!(gesture.selection().is_none(), "another tab drops it");
    assert!(gesture.drawn_for(b) && !gesture.drawn_for(a));
}

fn mouse_frame(app: &mut App) {
    use ratatui::{Terminal, backend::TestBackend, layout::Rect};

    let mut terminal = Terminal::new(TestBackend::new(40, 20)).expect("test terminal");
    terminal
        .draw(|frame| app.prompt_state.render(frame, Rect::new(2, 10, 30, 4)))
        .expect("prompt frame");
    app.gesture.record_frame(super::super::gesture::FrameGeom {
        text: Rect::new(0, 0, 40, 8),
        offset: 0,
        tab: app.tabs.focused(),
    });
}

fn left_mouse(app: &mut App, kind: MouseEventKind, column: u16, row: u16) {
    app.mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    });
}

#[test]
fn transcript_drag_keeps_release_when_it_enters_the_prompt() {
    let (mut app, _, _root) = app();
    app.prompt_state.set_prompt("untouched draft");
    mouse_frame(&mut app);
    left_mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 2, 1);
    left_mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 8, 10);
    assert_eq!(app.mouse_owner, Some(MouseOwner::Transcript));
    assert!(app.gesture.selection().is_some());
    left_mouse(&mut app, MouseEventKind::Up(MouseButton::Left), 8, 10);
    assert_eq!(app.mouse_owner, None);
    assert!(app.gesture.selection().is_some());
    assert_eq!(app.prompt_state.prompt_text(), "untouched draft");
    assert!(app.prompt_state.selection_text().is_none());
}

#[test]
fn prompt_drag_owns_motion_and_release_outside_the_prompt() {
    let (mut app, _, _root) = app();
    app.prompt_state.set_prompt("select this draft");
    mouse_frame(&mut app);
    left_mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 2, 10);
    left_mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 8, 1);
    assert!(matches!(app.mouse_owner, Some(MouseOwner::Prompt(_))));
    assert!(app.gesture.selection().is_none());
    left_mouse(&mut app, MouseEventKind::Up(MouseButton::Left), 8, 1);
    assert_eq!(app.mouse_owner, None);
    left_mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 9, 10);
    assert!(app.gesture.selection().is_none());
}

#[test]
fn shift_gesture_stays_terminal_owned_when_shift_is_released_first() {
    let (mut app, _, _root) = app();
    app.prompt_state.set_prompt("untouched draft");
    mouse_frame(&mut app);
    app.mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 2,
        row: 10,
        modifiers: KeyModifiers::SHIFT,
    });
    left_mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 8, 1);
    assert_eq!(app.mouse_owner, Some(MouseOwner::Terminal));
    left_mouse(&mut app, MouseEventKind::Up(MouseButton::Left), 8, 1);
    assert_eq!(app.mouse_owner, None);
    assert!(app.gesture.selection().is_none());
    assert!(app.prompt_state.selection_text().is_none());
}

#[test]
fn only_a_shifted_left_press_latches_terminal_ownership() {
    let (mut app, _, _root) = app();
    mouse_frame(&mut app);
    for kind in [
        MouseEventKind::ScrollUp,
        MouseEventKind::Moved,
        MouseEventKind::Down(MouseButton::Right),
    ] {
        app.mouse(MouseEvent {
            kind,
            column: 2,
            row: 1,
            modifiers: KeyModifiers::SHIFT,
        });
        assert_eq!(app.mouse_owner, None, "{kind:?}");
    }
}

#[test]
fn focus_and_modal_changes_cancel_a_prompt_drag_and_prefix() {
    for matrix in [false, true] {
        let (mut app, _, root) = app();
        let child = AgentId::new(root.id().get() + 1);
        born(&mut app, child, "watch", root.id());
        app.prompt_state.set_prompt("draft");
        mouse_frame(&mut app);
        left_mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 2, 10);
        app.prefix = Some(Prefix::CtrlX);
        if matrix {
            app.matrix_nav(Nav::Toggle);
        } else {
            app.tabs.set_focus(child);
            app.reconcile_input_focus();
        }
        assert_eq!(app.mouse_owner, None);
        assert_eq!(app.prefix, None);
        left_mouse(&mut app, MouseEventKind::Up(MouseButton::Left), 8, 1);
        assert!(app.gesture.selection().is_none());
        assert_eq!(app.prompt_state.prompt_text(), "draft");
    }
}

#[test]
fn a_key_ends_a_prompt_drag_whose_anchor_it_may_invalidate() {
    for paste in [false, true] {
        let (mut app, _, _root) = app();
        app.prompt_state.set_prompt("select this draft");
        mouse_frame(&mut app);
        left_mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 20, 10);
        assert!(matches!(app.mouse_owner, Some(MouseOwner::Prompt(_))));
        if paste {
            app.paste("x", &ctx());
        } else {
            app.key(
                KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
                &ctx(),
            );
        }
        assert_eq!(app.mouse_owner, None);
        let draft = app.prompt_state.prompt_text();
        left_mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 4, 10);
        left_mouse(&mut app, MouseEventKind::Up(MouseButton::Left), 4, 10);
        assert!(app.prompt_state.selection_text().is_none());
        assert!(app.gesture.selection().is_none());
        assert_eq!(app.prompt_state.prompt_text(), draft);
    }
}

#[test]
fn editor_search_owns_enter_escape_and_external_editor_shortcuts() {
    for finish in [KeyCode::Enter, KeyCode::Esc] {
        let (mut app, _, mut root) = app();
        let exchange = open_exchange(&mut app, &mut root);
        app.prompt_state = prompt(true);
        app.prompt_state.set_prompt("searchable draft");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        // Set up Normal mode without the application's Escape interrupt.
        app.prompt_state.edit_input(key(KeyCode::Esc));
        assert!(!exchange.is_cancelled());
        app.key(key(KeyCode::Char('/')), &ctx());
        assert!(app.prompt_state.editor_is_searching());
        for ch in "draft".chars() {
            app.key(key(KeyCode::Char(ch)), &ctx());
        }
        assert_eq!(
            app.key(
                KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
                &ctx(),
            ),
            None
        );
        assert!(app.prompt_state.editor_is_searching());
        assert_eq!(app.key(key(finish), &ctx()), None);
        assert!(!app.prompt_state.editor_is_searching());
        assert!(!app.prompt_state.is_searching());
        assert!(!exchange.is_cancelled());
        assert_eq!(app.prompt_state.prompt_text(), "searchable draft");
    }
}

#[test]
fn successful_stop_with_no_recalled_text_consumes_vi_escape() {
    let (mut app, _, mut root) = app();
    app.prompt_state = prompt(true);
    app.prompt_state.set_prompt("abc");
    let exchange = open_exchange(&mut app, &mut root);
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &ctx());
    assert!(exchange.is_cancelled());
    app.key(
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
        &ctx(),
    );
    assert_eq!(app.prompt_state.prompt_text(), "abcx");
}
