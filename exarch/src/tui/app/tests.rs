use super::*;
use crate::agent::fleet::Fleet;
use crate::agent::testkit::{TestAgent, single_input, take_job, take_task, test_agent};
use crate::bus::Extra;
use crate::bus::{FleetBus, Next, Signal, Then, Unit};
use crate::provider::Usage;
use crate::record::AgentState;
use crate::record::{Control, Record};
use crate::record::{Post, Sender};
use crate::tui::palette::READ_W;
use crate::tui::row::Row;
use crate::tui::status::{StateSpan, rule_line};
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
    let feed = fleet.take_feed().unwrap();
    let root = test_agent(&fleet, "main", None).unwrap();
    let port = Port::new(fleet.log.clone());
    let mut app = app_on(root.id(), born, port);
    app.copy_sink = Some(Box::new(|_| Ok(clipboard::Copied::Whole)));
    (app, feed, root, fleet)
}

fn app_on(id: AgentId, born: &Born, port: Port) -> App {
    let project = Err("no project in this fixture".into());
    let (notes, _) = mpsc::channel();
    App::new(
        id,
        born,
        port,
        project,
        prompt(false),
        Card(Vec::new()),
        notes,
    )
}

pub(in crate::tui) fn app_for_host(host: &crate::host::Host) -> App {
    let first = host.feed().recv_timeout(Duration::from_secs(5)).unwrap();
    let Signal::Born(id, born) = first else {
        panic!("the first signal is the root's birth")
    };
    app_on(id, &born, host.port())
}

fn press(app: &mut App, code: KeyCode) -> Option<Handoff> {
    app.key(KeyEvent::new(code, KeyModifiers::NONE), &ctx())
}

fn ctrl(app: &mut App, c: char) -> Option<Handoff> {
    let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
    app.key(key, &ctx())
}

/// The keys that stop a job or leave a surface: Escape and Ctrl-C.
const STOPS: [KeyEvent; 2] = [
    KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
    KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
];

/// A watch-only tab beneath `root`.
fn watched(app: &mut App, root: &TestAgent) -> AgentId {
    let child = AgentId::new(root.id().get() + 1);
    born(app, child, "watch", root.id());
    child
}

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

fn job_of(agent: &TestAgent) -> Option<crate::record::JobId> {
    agent.inspect(|view| view.mail().job()).unwrap()
}

/// `agent` busy with a recorded job, whose lease the caller keeps alive.
fn open_exchange(app: &mut App, agent: &mut TestAgent) -> crate::bus::Lease {
    agent.steer("busy".into(), None).unwrap();
    let (_, exchange) = take_job(&mut agent.mailbox).unwrap();
    let job = job_of(agent).unwrap();
    job_commit(app, agent.id(), job.get(), Control::JobOpened);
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
            at: None,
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
    let port = Port::new(root.fleet.log.clone());
    let mut app = app_on(id, &born, port);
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
        assert!(matches!(app.tabs.state(id).unwrap(), StateSpan::Ended));
        assert!(app.tabs.lingering(id));
        assert!(!host.port().is_live(id));
    }
    let failures = host.end();
    assert!(!failures.is_empty() && failures.iter().all(|failure| failure == &cause));
}

/// A helper that has replied waits in its mailbox, not at a commit, when the
/// shared writer fails.
#[test]
fn a_resting_helper_delivers_a_late_write_failure_before_its_death() {
    for poison in [false, true] {
        resting_helper_outlives_its_writer(poison);
    }
}

fn resting_helper_outlives_its_writer(poison: bool) {
    use crate::agent::testkit::{self, ral_call, scripted, set_provider, trunk};
    use crate::provider::scripted::{Reply, Script};
    use crate::record::{Display, Status as ReplyStatus};

    let mut parent = trunk(false);
    let noted = Script::new().then(Reply::text("the report is noted"));
    set_provider(&mut parent, scripted("test-model", noted));
    let mut child = testkit::marshalled_child(&parent, "failing", "`inherit");
    let (id, recorder, handle) = (child.id(), child.seam().clone(), child.address().clone());
    let reply = ral_call("reply", "exarch-agents `reply ()");
    let reply = Script::new().then(Reply::tool_calls(vec![reply]));
    set_provider(&mut child, scripted("test-model", reply));
    testkit::launch_child(&mut parent, child, None);
    let host = testkit::host(parent);
    let mut app = app_for_host(&host);
    let rested = || {
        let inspected = handle.inspect(|view| {
            let (line, status) = view.status_at()?;
            let rests = view.mail().job().is_none() && matches!(status, ReplyStatus::Replied(_));
            rests.then_some(line)
        });
        inspected.unwrap()
    };
    let payment = ral_core::test_helper::eventually(Duration::from_secs(5), rested);
    handle
        .run()
        .certify(payment.expect("the helper replies and rests"))
        .unwrap();
    if poison {
        recorder.poison_append();
    } else {
        recorder.fail_after(11);
        let late = Display::Answer {
            text: "late".into(),
        };
        recorder.emit(late).unwrap_err();
    }
    let cause = recorder.check_available().unwrap_err().to_string();

    let rx = host.feed();
    let mut faults = 0;
    loop {
        let signal = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the helper ends");
        let died =
            matches!(&signal, Signal::Transient(agent, Transient::Died { .. }) if *agent == id);
        if let Signal::Transient(agent, Transient::Fault { text }) = &signal
            && *agent == id
        {
            faults += 1;
            assert!(text.contains(&cause), "{text}");
        }
        let newborn = match &signal {
            Signal::Born(agent, _) => Some(*agent),
            _ => None,
        };
        apply_signal(&mut app, rx, signal);
        if let Some(newborn) = newborn {
            app.tabs.set_focus(newborn);
        }
        if died {
            break;
        }
    }
    assert_eq!(faults, 1);
    assert!(!handle.is_live());
    assert!(app.tabs.lingering(id));
    assert!(host.end().contains(&cause));
}

#[test]
fn escape_and_ctrl_c_stop_the_recorded_root_or_helper_job_and_recall_text() {
    use crate::bus::AgentAddress;
    use ral_core::process::CancelCause;

    for helper_focused in [false, true] {
        for key in STOPS {
            let (mut app, _feed, mut root, fleet) = app_in_fleet(&Born::for_test("main", None));
            let mut child = test_agent(&fleet, "child", Some(&root.mailbox)).unwrap();
            born(&mut app, child.id(), "child", root.id());
            // A root settles only once no helper owes it.
            take_task(&mut child.mailbox);
            let paid = crate::record::Status::Replied(ral_core::data::FOValue::Unit);
            child.mailbox.deliver_report(paid).unwrap();
            let _ = root.mailbox.drain().take(Then::Nothing, vec![], None);
            let root_exchange = open_exchange(&mut app, &mut root);
            let child_exchange = open_exchange(&mut app, &mut child);
            let root_handle = AgentAddress::clone(&root);
            let child_handle = AgentAddress::clone(&child);
            let mut sides = [
                (&root_handle, &mut root.mailbox, &root_exchange),
                (&child_handle, &mut child.mailbox, &child_exchange),
            ];
            sides.rotate_left(usize::from(helper_focused));
            let [(focused, mailbox, exchange), (_, _, untouched)] = sides;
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
            let Next::Hand(mut hand) = mailbox.next() else {
                panic!("the unrecalled command is lent");
            };
            assert!(matches!(
                hand.take(Then::Nothing, vec![], None).unwrap(),
                Some((_, Unit::Command(_, Command::Read(Read::Resources))))
            ));
            drop(hand);
            assert!(matches!(
                mailbox.next(),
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
            } = mailbox.next()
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
    let mut helper = test_agent(&fleet, "helper", Some(&root.mailbox)).unwrap();
    crate::agent::testkit::take_task(&mut helper.mailbox);
    born(&mut app, helper.id(), "helper", root.id());
    let root_exchange = open_exchange(&mut app, &mut root);
    let job = job_of(&root).unwrap();

    press(&mut app, KeyCode::Esc);

    assert_eq!(root_exchange.cause(), Some(CancelCause::Interrupted));
    assert!(helper.is_live(), "Stop preserves helpers");
    assert!(!helper.mailbox.home().is_cancelled());
    helper
        .mailbox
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
    )) = take_job(&mut root.mailbox)
    else {
        panic!("the helper's report wakes the stopped root");
    };
    assert_eq!(id, helper.id());
    assert!(!exchange.is_cancelled(), "the report runs a live exchange");
    assert_eq!(job_of(&root), Some(job), "the same job continues");
    assert!(matches!(
        root.mailbox.next(),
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
    root.steer("waiting at rest".into(), None).unwrap();
    app.prompt_state.set_prompt("draft");
    press(&mut app, KeyCode::Esc);
    assert_eq!(root.queued(), ["waiting at rest"]);
    let (_, exchange) = take_job(&mut root.mailbox).unwrap();
    let job = job_of(&root).unwrap();
    press(&mut app, KeyCode::Esc);
    assert!(
        !exchange.is_cancelled(),
        "the UI has not observed JobOpened"
    );
    job_commit(&mut app, root.id(), job.get(), Control::JobOpened);
    press(&mut app, KeyCode::Esc);
    assert!(exchange.is_cancelled());
    assert!(matches!(
        root.mailbox.next(),
        Next::Settled { stopped: true, .. }
    ));
    job_commit(
        &mut app,
        root.id(),
        job.get() + 1,
        Control::JobSettled { job, stopped: true },
    );
    root.steer("future prompt".into(), None).unwrap();
    press(&mut app, KeyCode::Esc);
    assert_eq!(root.queued(), ["future prompt"]);
    assert_eq!(app.prompt_state.prompt_text(), "draft");
}

#[test]
fn popup_and_overlay_own_escape_before_stop() {
    use crate::record::{Commit, NonEmpty, Record, Transcript, Voice};

    let mut root = crate::agent::Agent::for_test("system").unwrap();
    let born = crate::tui::test_born(root.seam(), "main", None, None);
    let port = Port::new(root.fleet.log.clone());
    let mut app = app_on(root.id(), &born, port);
    let feed = crate::agent::testkit::observe(&root);
    let rx = feed.rx();
    root.address().steer("busy".into(), None).unwrap();
    let (_, exchange) = take_job(&mut root.mailbox).unwrap();
    let handle = root.address();
    handle.steer("queued".into(), None).unwrap();
    for signal in rx.drain_pending() {
        apply_signal(&mut app, rx, signal);
    }
    app.prompt_state.set_prompt("/th");
    press(&mut app, KeyCode::Esc);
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
    for cancel in STOPS {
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
    let child = watched(&mut app, &root);
    app.tabs.set_focus(child);
    assert!(!app.is_steerable());
    app.paste("must not enter the draft", &ctx());
    press(&mut app, KeyCode::Enter);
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
        let enter = KeyEvent::new(KeyCode::Enter, modifiers);
        app.key(enter, &ctx());
        let draft = app.prompt_state.prompt_text();
        assert!(!["", "/thinking"].contains(&&*draft), "{draft:?}");
        assert_eq!(key_action(&enter, true), KeyAction::Edit);
    }
}

#[test]
fn only_the_whole_chord_reaches_the_external_editor() {
    let (mut app, _, mut root) = app();
    let exchange = open_exchange(&mut app, &mut root);
    app.prompt_state.set_prompt("draft");
    assert_eq!(ctrl(&mut app, 'g'), Some(Handoff::Compose));
    assert_eq!(ctrl(&mut app, 'x'), None);
    assert_eq!(ctrl(&mut app, 'e'), Some(Handoff::Compose));
    assert_eq!(app.prefix, None);
    assert!(!exchange.is_cancelled());
    assert_eq!(app.prompt_state.prompt_text(), "draft");

    watched(&mut app, &root);
    let keys = [KeyCode::Enter, KeyCode::Tab].map(KeyEvent::from);
    for key in keys.into_iter().chain(STOPS) {
        app.prefix = Some(Prefix::CtrlX);
        assert_eq!(app.key(key, &ctx()), None);
        assert_eq!(app.prefix, None, "{key:?} disarms C-x");
    }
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
fn the_clipboard_takes_only_what_the_record_certifies() {
    let (mut app, _, root) = app();
    let (line, copied) = answered(&mut app, &root);
    app.apply(Effect::Copy("recorded".into()));
    root.seam().assert_synced_through(line);
    let id = app.tabs.focused();
    app.with_scrollback(id, |sb| sb.push_token("unrecorded"));
    app.apply(Effect::Copy("unrecorded".into()));
    assert_eq!(*copied.lock().unwrap(), ["recorded"]);
    let refusal = app.copy_ready().unwrap_err();
    assert!(refusal.contains("still streaming"), "{refusal}");

    let (mut app, _, root) = crate::tui::app::tests::app();
    root.seam()
        .before_sync(|| Err(std::io::Error::other("injected sync failure")));
    let (_, copied) = answered(&mut app, &root);
    app.apply(Effect::Copy("recorded".into()));
    assert!(copied.lock().unwrap().is_empty());
    let refusal = app.copy_ready().unwrap_err();
    assert!(refusal.contains("could not be certified"), "{refusal}");
}

/// Drives the mouse through `(kind, column, row)`.
fn mouse<const N: usize>(app: &mut App, moves: [(MouseEventKind, u16, u16); N]) {
    for (kind, column, row) in moves {
        app.mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        });
    }
}

const DOWN: MouseEventKind = MouseEventKind::Down(MouseButton::Left);
const DRAG: MouseEventKind = MouseEventKind::Drag(MouseButton::Left);
const UP: MouseEventKind = MouseEventKind::Up(MouseButton::Left);
const RIGHT: MouseEventKind = MouseEventKind::Down(MouseButton::Right);

/// Draws a frame with the transcript above row 8 and the prompt from row 10.
fn mouse_frame(app: &mut App) {
    use ratatui::{Terminal, backend::TestBackend, layout::Rect};

    let mut terminal = Terminal::new(TestBackend::new(40, 20)).unwrap();
    terminal
        .draw(|frame| app.prompt_state.render(frame, Rect::new(2, 10, 30, 4)))
        .unwrap();
    app.gesture.record_frame(super::super::gesture::FrameGeom {
        text: Rect::new(0, 0, 40, 8),
        offset: 0,
        tab: app.tabs.focused(),
    });
}

fn select_prompt(app: &mut App) -> String {
    app.prompt_state.set_prompt("select this draft");
    mouse_frame(app);
    mouse(app, [(DOWN, 2, 10), (DRAG, 8, 10), (UP, 8, 10)]);
    app.prompt_state.selection_text().unwrap()
}

/// A copy that fails, then one that takes `expected`.
fn failing_once(app: &mut App, expected: String) {
    let mut failed = false;
    app.copy_sink = Some(Box::new(move |text| {
        assert_eq!(text, expected);
        if std::mem::replace(&mut failed, true) {
            Ok(clipboard::Copied::Whole)
        } else {
            Err(std::io::Error::other("scripted clipboard failure"))
        }
    }));
}

#[test]
fn every_copy_alias_keeps_a_failed_selection_and_never_interrupts() {
    let chord = |code, modifiers| Some(KeyEvent::new(code, modifiers));
    for chord in [
        chord(KeyCode::Char('c'), KeyModifiers::CONTROL),
        chord(
            KeyCode::Char('C'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ),
        chord(KeyCode::Char('c'), KeyModifiers::SUPER),
        chord(KeyCode::Insert, KeyModifiers::CONTROL),
        None,
    ] {
        let (mut app, _, mut root) = app();
        let exchange = open_exchange(&mut app, &mut root);
        let selected = select_prompt(&mut app);
        failing_once(&mut app, selected.clone());
        for left in [Some(selected), None] {
            match chord {
                Some(chord) => {
                    app.key(chord, &ctx());
                }
                None => mouse(&mut app, [(RIGHT, 4, 10)]),
            }
            assert_eq!(app.prompt_state.selection_text(), left, "{chord:?}");
            assert!(!exchange.is_cancelled(), "{chord:?}");
        }
        assert_eq!(app.prompt_state.prompt_text(), "select this draft");
    }
}

#[test]
fn a_copy_needs_the_prompts_focus_and_a_click_on_its_selection() {
    let (mut app, _, mut root) = app();
    let exchange = open_exchange(&mut app, &mut root);
    let selected = select_prompt(&mut app);
    app.copy_sink = Some(Box::new(|_| panic!("copy is gated")));
    mouse(&mut app, [(RIGHT, 2, 1)]);

    let child = watched(&mut app, &root);
    app.tabs.set_focus(child);
    ctrl(&mut app, 'c');
    app.tabs.set_focus(root.id());
    assert_eq!(app.prompt_state.selection_text(), Some(selected.clone()));

    assert!(!exchange.is_cancelled());
    app.matrix_nav(Nav::Toggle);
    ctrl(&mut app, 'c');
    assert!(app.matrix_navigating());
    assert_eq!(app.prompt_state.selection_text(), Some(selected));
    assert!(exchange.is_cancelled(), "under the matrix it interrupts");
}

#[test]
fn right_click_does_not_steal_an_owned_drag() {
    let (mut app, _, _root) = app();
    select_prompt(&mut app);
    mouse(&mut app, [(DOWN, 2, 10), (DRAG, 8, 10)]);
    let selected = app.prompt_state.selection_text();
    assert!(selected.is_some());
    app.copy_sink = Some(Box::new(|_| panic!("a left drag owns the gesture")));
    mouse(&mut app, [(RIGHT, 4, 10)]);
    assert!(matches!(app.mouse_owner, Some(MouseOwner::Prompt(_))));
    assert_eq!(app.prompt_state.selection_text(), selected);
    mouse(&mut app, [(UP, 8, 10)]);
    assert!(app.mouse_owner.is_none());
}

#[test]
fn history_search_owns_enter_and_the_stop_keys() {
    let enter = (KeyEvent::from(KeyCode::Enter), "historical prompt");
    let stops = STOPS.map(|key| (key, "unfinished draft"));
    for (finish, left) in std::iter::once(enter).chain(stops) {
        let (mut app, _, mut root) = app();
        let exchange = open_exchange(&mut app, &mut root);
        app.prompt_state.set_prompt("historical prompt");
        assert!(app.prompt_state.submit().is_some());
        app.prompt_state.set_prompt("unfinished draft");
        ctrl(&mut app, 'r');
        assert!(app.prompt_state.is_searching());
        assert_eq!(app.key(finish, &ctx()), None);
        assert!(!app.prompt_state.is_searching());
        assert_eq!(app.prompt_state.prompt_text(), left);
        assert!(!exchange.is_cancelled());
        assert_eq!(root.queued(), [""; 0]);
    }
}

#[test]
fn the_matrix_moves_its_cursor_and_attaches_only_on_enter() {
    for finish in [KeyCode::Enter, KeyCode::Esc] {
        let (mut app, _, mut root) = app();
        let exchange = open_exchange(&mut app, &mut root);
        root.steer("queued".into(), None).unwrap();
        app.prompt_state.set_prompt("draft");
        let child = watched(&mut app, &root);

        press(&mut app, KeyCode::Tab);
        assert!(app.matrix_navigating());
        assert_eq!(app.matrix_cursor(&app.tabs.rows()), Some(root.id()));
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('x'));
        assert_eq!(app.matrix_cursor(&app.tabs.rows()), Some(child));
        assert_eq!(app.tabs.focused(), root.id());

        press(&mut app, finish);
        assert!(!app.matrix_navigating());
        let attached = if finish == KeyCode::Enter {
            child
        } else {
            root.id()
        };
        assert_eq!(app.tabs.focused(), attached);
        assert!(!exchange.is_cancelled());
        assert_eq!(root.queued(), ["queued"]);
        assert_eq!(app.prompt_state.prompt_text(), "draft");
    }
}

/// A tab in the linger window has rendered its final frame: a straggler from a
/// worker its cancel outran paints nothing.
#[test]
fn a_dying_tab_admits_no_straggler() {
    use crate::record::{Cause, Commit, Display, NonEmpty};

    let (mut app, feed, root) = app();
    let rx = feed.rx();
    let helper = watched(&mut app, &root);
    let answer = |prev, text: &str| {
        let answer = Display::Answer { text: text.into() };
        let rows = NonEmpty::one(Record::Display(answer));
        Commit::placeholder(helper, prev, prev + 1, rows)
    };
    app.commit(&answer(0, "alive"));
    app.transient(helper, Transient::Token("unfinished".into()), rx);
    let died = Transient::Died {
        reason: Cause::Ended,
        failures: vec![],
    };
    app.transient(helper, died, rx);
    let frozen = text(&mut app, helper);
    assert!(!frozen.contains("unfinished"));
    app.commit(&answer(1, "straggler"));
    app.transient(helper, Transient::State(AgentState::Ready), rx);
    app.transient(helper, Transient::Token("revived".into()), rx);
    assert_eq!(text(&mut app, helper), frozen);
    let state = app.tabs.state(helper).unwrap();
    assert!(matches!(state, StateSpan::Ended));
}

/// A call that waits for a silent shell is timed from the silence, though that began earlier.
#[test]
fn a_silent_shell_is_named_while_a_call_waits_for_it() {
    let (mut app, feed, root) = app();
    let label = |app: &App| {
        let state = app.tabs.state(root.id()).unwrap();
        let line = rule_line(200, state, None, &Usage::default(), 0, None, "m");
        ["evaluating", "shell silent", "ready"]
            .into_iter()
            .find(|label| line.to_string().contains(label))
    };
    for (transient, shown) in [
        (Transient::ShellSilent(true), "ready"),
        (Transient::State(AgentState::Evaluating), "shell silent"),
        (Transient::ShellSilent(false), "evaluating"),
    ] {
        app.transient(root.id(), transient, feed.rx());
        assert_eq!(label(&app), Some(shown));
    }
}

/// A `/clear` starts the mirror over, and the agent's state with it.
#[test]
fn a_clear_wipes_the_state() {
    use crate::record::{NonEmpty, Transcript};

    let (mut app, feed, root) = app();
    let rx = feed.rx();
    let standing = |app: &App| {
        let StateSpan::Active { state, .. } = app.tabs.state(root.id()).unwrap() else {
            panic!("the root is live")
        };
        state
    };
    app.transient(root.id(), Transient::State(AgentState::Evaluating), rx);
    assert_eq!(standing(&app), AgentState::Evaluating);
    let rows = NonEmpty {
        first: Record::Control(Control::Cleared),
        rest: vec![Transcript::Cleared.into()],
    };
    app.commit(&Commit::placeholder(root.id(), 0, 1, rows));
    assert_eq!(standing(&app), AgentState::Ready);
}

/// Enter in `/rewind` rewinds the tab the overlay was opened on, whichever
/// tab has focus by then.
#[test]
fn rewind_acts_on_the_tab_it_was_opened_on() {
    use crate::record::{Commit, NonEmpty, Record, Transcript, Voice};

    let (mut app, _, mut root) = app();
    let child = watched(&mut app, &root);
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
    let Next::Hand(mut hand) = root.mailbox.next() else {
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

#[test]
fn a_drag_belongs_to_the_pane_it_began_in() {
    let (mut app, _, _root) = app();
    app.prompt_state.set_prompt("untouched draft");
    mouse_frame(&mut app);
    mouse(&mut app, [(DOWN, 2, 1), (DRAG, 8, 10)]);
    assert_eq!(app.mouse_owner, Some(MouseOwner::Transcript));
    mouse(&mut app, [(UP, 8, 10)]);
    assert_eq!(app.mouse_owner, None);
    assert!(app.gesture.selection().is_some());
    assert!(app.prompt_state.selection_text().is_none());
    assert_eq!(app.prompt_state.prompt_text(), "untouched draft");

    let (mut app, _, _root) = crate::tui::app::tests::app();
    app.prompt_state.set_prompt("select this draft");
    mouse_frame(&mut app);
    mouse(&mut app, [(DOWN, 2, 10), (DRAG, 8, 1)]);
    assert!(matches!(app.mouse_owner, Some(MouseOwner::Prompt(_))));
    mouse(&mut app, [(UP, 8, 1), (DRAG, 9, 10)]);
    assert_eq!(app.mouse_owner, None);
    assert!(app.gesture.selection().is_none());
}

/// Shift hands the gesture to the terminal until the button is up, even when
/// Shift itself is released first.
#[test]
fn only_a_shifted_left_press_latches_terminal_ownership() {
    let (mut app, _, _root) = app();
    app.prompt_state.set_prompt("untouched draft");
    mouse_frame(&mut app);
    let mut shifted = |kind| {
        app.mouse(MouseEvent {
            kind,
            column: 2,
            row: 10,
            modifiers: KeyModifiers::SHIFT,
        });
        app.mouse_owner
    };
    for kind in [MouseEventKind::ScrollUp, MouseEventKind::Moved, RIGHT] {
        assert_eq!(shifted(kind), None, "{kind:?}");
    }
    assert_eq!(shifted(DOWN), Some(MouseOwner::Terminal));
    mouse(&mut app, [(DRAG, 8, 1)]);
    assert_eq!(app.mouse_owner, Some(MouseOwner::Terminal));
    mouse(&mut app, [(UP, 8, 1)]);
    assert_eq!(app.mouse_owner, None);
    assert!(app.gesture.selection().is_none());
    assert!(app.prompt_state.selection_text().is_none());
}

/// A key or a paste may move the text under the drag's anchor.
#[test]
fn a_change_of_focus_or_draft_ends_a_prompt_drag() {
    type Change = fn(&mut App, AgentId);
    let changes: [Change; 4] = [
        |app, _| app.matrix_nav(Nav::Toggle),
        |app, child| {
            app.tabs.set_focus(child);
            app.reconcile_input_focus();
        },
        |app, _| app.paste("x", &ctx()),
        |app, _| {
            press(app, KeyCode::Backspace);
        },
    ];
    for change in changes {
        let (mut app, _, root) = app();
        let child = watched(&mut app, &root);
        app.prompt_state.set_prompt("select this draft");
        mouse_frame(&mut app);
        mouse(&mut app, [(DOWN, 20, 10)]);
        assert!(matches!(app.mouse_owner, Some(MouseOwner::Prompt(_))));
        app.prefix = Some(Prefix::CtrlX);
        change(&mut app, child);
        assert_eq!((&app.mouse_owner, &app.prefix), (&None, &None));
        let draft = app.prompt_state.prompt_text();
        mouse(&mut app, [(DRAG, 4, 10), (UP, 4, 10)]);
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
        // Normal mode, without the application's own Escape.
        app.prompt_state.edit_input(KeyCode::Esc.into());
        for ch in "/draft".chars() {
            press(&mut app, KeyCode::Char(ch));
        }
        assert_eq!(ctrl(&mut app, 'g'), None);
        assert!(app.prompt_state.editor_is_searching());
        assert_eq!(press(&mut app, finish), None);
        assert!(!app.prompt_state.editor_is_searching());
        assert!(!exchange.is_cancelled());
        assert_eq!(app.prompt_state.prompt_text(), "searchable draft");
    }
}

#[test]
fn a_stop_that_recalls_nothing_still_consumes_vi_escape() {
    let (mut app, _, mut root) = app();
    app.prompt_state = prompt(true);
    app.prompt_state.set_prompt("abc");
    let exchange = open_exchange(&mut app, &mut root);
    press(&mut app, KeyCode::Esc);
    assert!(exchange.is_cancelled());
    press(&mut app, KeyCode::Char('x'));
    assert_eq!(app.prompt_state.prompt_text(), "abcx");
}
