use super::*;
use crate::agent::fleet::Fleet;
use crate::agent::testkit::{TestAgent, TestAgentSpec, single_input, take_job, test_agent};
use crate::bus::Extra;
use crate::bus::{FleetBus, Next, Signal, Then, Unit, UsageMeter};
use crate::record::AgentState;
use crate::record::{Control, Record};
use crate::record::{Post, Sender};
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
    let prev = app
        .tabs
        .scrollback(id)
        .expect("the tab is open")
        .last_agent();
    app.commit(&Commit::placeholder(
        id,
        prev,
        number,
        crate::record::NonEmpty::one(Record::Control(fact)),
    ));
}

/// Keep the exchange lease alive while the UI addresses its recorded job.
fn open_exchange(app: &mut App, root: &mut TestAgent) -> crate::bus::Lease {
    root.steer("busy".into(), None).unwrap();
    let (_, exchange) = take_job(&mut root.mailbox, REST).expect("the queued prompt starts a job");
    let job = root
        .inspect(|view| view.mail().job())
        .expect("the run is healthy")
        .expect("taking the prompt records a job");
    job_commit(app, root.id(), job.get(), crate::record::Control::JobOpened);
    exchange
}

pub(in crate::tui) fn apply_signal(app: &mut App, rx: &BusReceiver, signal: Signal) {
    match signal {
        Signal::Born(id, born) => app.born(id, &born),
        Signal::Commit(commits) => {
            for commit in &commits {
                app.commit(commit);
            }
        }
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

pub(in crate::tui) fn text(app: &mut App, id: AgentId) -> String {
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
fn catch_up_does_not_apply_a_future_epoch_ahead_of_the_helpers_close() {
    for clear in [false, true] {
        catch_up_before_epoch(clear);
    }
}

fn catch_up_before_epoch(clear: bool) {
    use crate::agent::testkit::trunk;
    use crate::host::{RebindMode, RebindOutcome};
    use crate::record::{Blocks, Delta, Display, NonEmpty, Presentation};

    let mut root = trunk(false);
    let id = root.id();
    let feed = crate::agent::testkit::observe(&root);
    let rx = feed.rx();
    let born = rx
        .drain_pending()
        .into_iter()
        .find_map(|signal| match signal {
            Signal::Born(agent, born) if agent == id => Some(born),
            _ => None,
        })
        .unwrap();
    let mut app = App::new(
        id,
        &born,
        Port::new(root.fleet.registry.clone(), UsageMeter::default()),
        Err("no project in this fixture".into()),
        prompt(false),
        Card(Vec::new()),
        mpsc::channel().0,
    );
    let helper = root.fresh_child_named("helper").unwrap();
    let child = helper.id();
    let call = helper
        .seam()
        .emit(Display::ToolCall {
            tool: "ral".into(),
            cmd: "echo work".into(),
            summary: Some("unfinished helper call".into()),
        })
        .unwrap();
    for signal in rx.drain_pending() {
        apply_signal(&mut app, rx, signal);
    }
    let mut fold = Blocks::<()>::default();
    let _ = fold.step(&call);
    app.tabs.set_focus(child);
    app.transient(child, Transient::Token("unfinished helper text".into()), rx);
    assert!(text(&mut app, child).contains("unfinished helper text"));

    let say =
        |text: &str| NonEmpty::one(Presentation::Display(Display::Answer { text: text.into() }));
    let omitted = root.seam().commit(say("omitted prose\n")).unwrap();
    let trigger = root.seam().commit(say("trigger prose\n")).unwrap();
    if clear {
        root.clear().unwrap();
    } else {
        assert!(matches!(
            root.rebind(
                ral_core::authority::policy::GrantStack::default(),
                None,
                None,
                RebindMode::SpareBusy
            ),
            RebindOutcome::Rebound
        ));
    }
    assert_eq!(trigger.prev(), omitted.number());
    let decision = rx
        .drain_pending()
        .into_iter()
        .find_map(|signal| match signal {
            Signal::Commit(commits)
                if commits.iter().any(|commit| {
                    commit.records().iter().any(|row| {
                        matches!(
                            row.value(),
                            Record::Control(Control::Cleared | Control::Rebound)
                        )
                    })
                }) =>
            {
                Some(commits)
            }
            _ => None,
        })
        .unwrap();
    let [root_epoch] = decision.rest.as_slice() else {
        panic!("the epoch must publish the helper's close and the root's epoch together");
    };
    let helper_close = &decision.first;
    assert_eq!((helper_close.agent(), root_epoch.agent()), (child, id));
    assert!(root_epoch.number() > trigger.number());

    app.commit(&trigger);
    assert_eq!(
        app.tabs.scrollback(id).unwrap().last_agent(),
        trigger.number()
    );
    let before_epoch = text(&mut app, id);
    assert!(before_epoch.contains("omitted prose") && before_epoch.contains("trigger prose"));
    assert!(!app.tabs.lingering(child));
    assert_eq!(app.tabs.focused(), child);

    let close = helper_close
        .records()
        .iter()
        .find(|row| matches!(row.value(), Record::Control(Control::SessionClosed)))
        .unwrap();
    assert_eq!(fold.step(close).0, Delta::Patched(0));
    app.commit(helper_close);
    assert!(app.tabs.lingering(child));
    assert!(!text(&mut app, child).contains("unfinished helper text"));
    assert!(text(&mut app, id).contains("trigger prose"));
    app.commit(root_epoch);
    assert_eq!(text(&mut app, id).contains("trigger prose"), !clear);
}

#[test]
fn a_writer_failure_cuts_even_independent_roots_and_freezes_the_view() {
    for poison in [false, true] {
        recording_failure_with_independent_root(poison);
    }
}

fn recording_failure_with_independent_root(poison: bool) {
    use crate::agent::testkit::{host, trunk};
    use crate::record::{Display, Memory};
    use std::collections::BTreeSet;

    let root = trunk(false);
    let id = root.id();
    let recorder = root.seam().clone();
    let host = host(root);
    let mut app = app_for_host(&host);
    let rx = host.feed();
    host.port()
        .command(
            id,
            Command::Read(Read::Hatch {
                memory: Memory::Amnemon,
                name: Some("independent".into()),
            }),
        )
        .unwrap();
    let other = loop {
        let signal = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the hatch publishes a birth");
        let newborn = match &signal {
            Signal::Born(id, born) if born.name == "independent" => Some(*id),
            _ => None,
        };
        apply_signal(&mut app, rx, signal);
        if let Some(newborn) = newborn {
            break newborn;
        }
    };
    assert!(host.port().is_live(other));
    if poison {
        recorder.poison_append();
        assert!(recorder.check_available().is_err());
    } else {
        recorder.fail_after(7);
        assert!(
            recorder
                .emit(Display::Answer {
                    text: "failed".into()
                })
                .is_err()
        );
    }
    let cause = recorder.check_available().unwrap_err().to_string();
    let mut faults = BTreeSet::new();
    let mut died = BTreeSet::new();
    while died.len() < 2 {
        let signal = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("both owners end");
        match &signal {
            Signal::Transient(agent, Transient::Fault { text }) => {
                assert_eq!(text, &cause);
                assert!(faults.insert(*agent), "a single fault per owner");
            }
            Signal::Transient(agent, Transient::Died { failures, .. }) => {
                assert!(
                    failures.contains(&cause),
                    "Died carries the recording failure"
                );
                assert!(faults.contains(agent), "the fault precedes Died");
                assert!(died.insert(*agent));
            }
            Signal::Commit(_) | Signal::Born(..) => {
                panic!("the failed writer published another durable event");
            }
            Signal::Transient(..) => {}
        }
        apply_signal(&mut app, rx, signal);
    }
    assert_eq!(died, BTreeSet::from([id, other]));
    assert!(app.tabs.settled());
    for id in [id, other] {
        assert!(matches!(
            app.tabs.status(id).unwrap().state,
            StateSpan::Ended
        ));
        assert!(app.tabs.lingering(id));
        assert!(!host.port().is_live(id));
    }
    let failures = host.end();
    assert!(!failures.is_empty() && failures.iter().all(|failure| failure == &cause));
}

#[test]
fn resting_helper_delivers_late_write_failure_and_poison_before_death() {
    use crate::agent::testkit::{self, ral_call, scripted, set_provider, trunk};
    use crate::provider::scripted::{Reply, Script};
    use crate::record::{Display, Status as ReplyStatus};
    use ral_core::test_helper::eventually;

    for poison in [false, true] {
        let mut parent = trunk(false);
        set_provider(
            &mut parent,
            scripted(
                "test-model",
                Script::new().then(Reply::text("the helper's report is noted")),
            ),
        );
        let parent_id = parent.id();
        let mut child = testkit::marshalled_child(&parent, "failing", "`inherit");
        let id = child.id();
        let recorder = child.seam().clone();
        let handle = child.address().clone();
        let path = child.run_dir().path().join(crate::record::RECORD);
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
        testkit::launch_child(&mut parent, child, None);
        let host = testkit::host(parent);
        let mut app = app_for_host(&host);
        let payment = eventually(Duration::from_secs(5), || {
            handle
                .inspect(|view| {
                    view.status_at().and_then(|(line, status)| {
                        (view.mail().job().is_none() && matches!(status, ReplyStatus::Replied(_)))
                            .then_some(line)
                    })
                })
                .expect("the run is healthy")
        })
        .expect("the helper replies and rests before its writer fails");
        handle.ensure_synced(payment).unwrap();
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
        let rx = host.feed();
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
                assert!(
                    !host.port().is_live(parent_id),
                    "the shared writer fault cuts the run"
                );
            }
            apply_signal(&mut app, rx, signal);
            if died {
                break;
            }
        }
        assert_eq!(faults, 1);
        assert!(app.tabs.lingering(id));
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
        assert!(host.end().iter().any(|failure| failure == &cause));
    }
}

#[test]
fn escape_and_ctrl_c_stop_the_recorded_root_or_helper_job_and_recall_text() {
    use crate::bus::AgentAddress;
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
                hand.take(Then::Nothing, vec![], None).unwrap(),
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
            let prompt = single_input(hand.take(Then::Nothing, vec![], None).unwrap().unwrap().1);
            drop(hand);
            assert!(
                matches!(prompt, (Post { sender: Sender::Human { .. }, text }, _) if text == "next")
            );
            assert!(!next.is_cancelled());
            assert!(child_handle.is_live());
        }
    }
}

#[test]
fn escape_on_a_root_with_a_working_helper_keeps_the_helper_and_its_report_continues_the_job() {
    use crate::record::Status as ReplyStatus;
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
        .expect("the run is healthy")
        .expect("the root's job is open");

    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &ctx());

    assert_eq!(root_exchange.cause(), Some(CancelCause::Interrupted));
    assert!(helper.is_live(), "Stop preserves helpers");
    assert!(!helper.mailbox.home().is_cancelled());
    helper
        .deliver_report(ReplyStatus::Stopped)
        .expect("the helper reports");
    let Some((
        (
            Post {
                sender: Sender::Report { child: id },
                ..
            },
            Some(Extra::Ended { .. }),
        ),
        exchange,
    )) = take_job(&mut root.mailbox, REST)
    else {
        panic!("the helper's report wakes the stopped root");
    };
    assert_eq!(id, helper.id());
    assert!(!exchange.is_cancelled(), "the report runs a live exchange");
    assert_eq!(
        root.inspect(|view| view.mail().job())
            .expect("the run is healthy"),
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
        .expect("the run is healthy")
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
    use crate::record::{Commit, NonEmpty, Record, Transcript, Voice};

    let mut root = crate::agent::Agent::for_test("system").unwrap();
    let born = crate::tui::test_born(root.seam(), "main", None, None);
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

    let prev = app
        .tabs
        .scrollback(root.id())
        .expect("the tab is open")
        .last_agent();
    app.commit(&Commit::placeholder(
        root.id(),
        prev,
        prev + 1,
        NonEmpty::one(Record::Transcript(Transcript::UserPrompt {
            turn: 1,
            text: "hello".into(),
            voice: Voice::Human,
            preface: None,
        })),
    ));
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

/// Put a recorded answer on the focused tab, and collect what gets copied.
fn answered(app: &mut App, root: &TestAgent) -> (u64, Arc<std::sync::Mutex<Vec<String>>>) {
    use crate::record::Display;
    let answer = Display::Answer {
        text: "recorded\n".into(),
    };
    let line = root
        .seam()
        .emit(answer.clone())
        .unwrap()
        .locus()
        .seq()
        .commit();
    app.commit(&Commit::placeholder(
        app.tabs.focused(),
        0,
        line,
        crate::record::NonEmpty::one(Record::Display(answer)),
    ));
    let copied = Arc::new(std::sync::Mutex::new(Vec::new()));
    let output = copied.clone();
    app.copy_sink = Some(Box::new(move |text| {
        output.lock().unwrap().push(text.to_string());
        Ok(clipboard::Copied::Whole)
    }));
    (line, copied)
}

#[test]
fn transcript_clipboard_certifies_records_and_refuses_unrecorded_streams() {
    let (mut app, _, root) = app();
    let (line, copied) = answered(&mut app, &root);
    app.apply(Effect::Copy("recorded".into()));
    assert_eq!(*copied.lock().unwrap(), ["recorded"]);
    root.seam().assert_synced_through(line);
    let id = app.tabs.focused();
    app.with_scrollback(id, |sb| sb.push_token("unrecorded"));
    app.apply(Effect::Copy("unrecorded".into()));
    assert_eq!(*copied.lock().unwrap(), ["recorded"]);
    let refusal = app.copy_ready().expect_err("/copy shares the same gate");
    assert!(refusal.contains("still streaming"), "{refusal}");
}

#[test]
fn transcript_clipboard_refuses_records_that_cannot_be_certified() {
    let (mut app, _, root) = app();
    root.seam()
        .before_sync(|| Err(std::io::Error::other("injected sync failure")));
    let (_, copied) = answered(&mut app, &root);
    app.apply(Effect::Copy("recorded".into()));
    assert!(copied.lock().unwrap().is_empty());
    let refusal = app.copy_ready().expect_err("/copy shares the same gate");
    assert!(refusal.contains("could not be certified"), "{refusal}");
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
    app.commit(&Commit::placeholder(
        helper,
        0,
        number,
        NonEmpty::one(Record::Display(Display::Answer {
            text: "alive".into(),
        })),
    ));
    app.transient(helper, Transient::Token("unfinished".into()), feed.rx());
    app.transient(
        helper,
        Transient::Died {
            reason: crate::record::Cause::Ended,
            failures: vec![],
        },
        feed.rx(),
    );
    let frozen = text(&mut app, helper);

    let number = 2;
    assert!(!frozen.contains("unfinished"));
    app.commit(&Commit::placeholder(
        helper,
        1,
        number,
        NonEmpty::one(Record::Display(Display::Answer {
            text: "straggler".into(),
        })),
    ));

    assert_eq!(
        text(&mut app, helper),
        frozen,
        "a dying tab admits no post-mortem commit"
    );
}

/// A `/clear` starts the mirror over, and the agent's pins and state with it.
#[test]
fn a_clear_wipes_the_pins_and_the_state() {
    use crate::record::{NonEmpty, Transcript};

    let (mut app, feed, root) = app();
    let rx = feed.rx();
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

    app.commit(&Commit::placeholder(
        root.id(),
        0,
        1,
        NonEmpty {
            first: Record::Control(Control::Cleared),
            rest: vec![Transcript::Cleared.into()],
        },
    ));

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
    app.commit(&Commit::placeholder(
        root.id(),
        0,
        1,
        NonEmpty::one(Record::Transcript(Transcript::UserPrompt {
            turn: 1,
            text: "hello".into(),
            voice: Voice::Human,
            preface: None,
        })),
    ));

    rewind::rewind(&mut app);
    app.tabs.set_focus(child);
    app.overlay_input(&Input::Key(KeyCode::Enter), &ctx());

    assert!(app.overlay.is_none(), "Enter closes the overlay");
    let Next::Hand(mut hand) = root.mailbox.next(REST) else {
        panic!("the rewind went to the tab it was opened on");
    };
    assert!(matches!(
        hand.take(Then::Nothing, vec![], None).unwrap(),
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
