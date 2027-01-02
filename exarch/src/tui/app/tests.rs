use super::*;
use crate::account_store::AccountStore;
use crate::agent::Agent;
use crate::agent::fleet::Fleet;
use crate::agent::testkit::{
    TestAgent, settle_next, single_input, take_job, take_task, test_agent,
};
use crate::agent_directory::AgentDirectory;
use crate::exarchate::PostDetail;
use crate::exarchate::UserAction;
use crate::exarchate::{FollowUp, Next, OfferedItem};
use crate::host::Host;
use crate::picture::tests::pictured;
use crate::provider::Usage;
use crate::record::{AgentState, Forensic, Transient};
use crate::record::{Post, Sender};
use crate::tui::palette::READ_W;
use crate::tui::row::Row;
use crate::tui::status::rule_line;
use crate::window::Ends;
use crate::window::messages::ExarchateInfo;
use crate::window::serve::Hub;
use ral_core::process::SessionScope;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

pub(in crate::tui) const WAIT: Duration = Duration::from_secs(20);

fn prompt(vi: bool) -> PromptState {
    PromptState::new(vi, crate::tui::prompt::History::default())
}

/// The hub of a test's exarchate, on a thread of its own: it serves while this is
/// held, and its thread ends once this and every window are gone.
pub(in crate::tui) struct Served(pub(in crate::tui) Box<Dial<'static>>);

pub(in crate::tui) fn serve(
    directory: AgentDirectory,
    resumed: BTreeMap<AgentId, Resumed>,
) -> Served {
    let (ask, asked) = mpsc::channel::<mpsc::Sender<io::Result<Ends>>>();
    std::thread::spawn(move || {
        let provider_source = Arc::new(ProviderSource::scripted([]));
        let run_info = ExarchateInfo::for_test(resumed);
        let hub = Hub::new(
            directory,
            provider_source,
            run_info,
            Arc::new(|_| crate::account_store::StoreErrors::new()),
        );
        hub.host(|dial| {
            for answer in asked {
                let _ = answer.send(dial());
            }
        });
    });
    Served(Box::new(move || {
        let (answer, answered) = mpsc::channel();
        ask.send(answer).map_err(io::Error::other)?;
        answered.recv().map_err(io::Error::other)?
    }))
}

/// A window on `served`'s exarchate, on its first tab and caught up.
pub(in crate::tui) fn open(served: &Served) -> App {
    let mut window = Window::open(&*served.0).expect("the hub greets");
    let first = loop {
        match window.within(WAIT).expect("a first agent is born") {
            WindowEvent::Born(id) => break id,
            WindowEvent::Lost(why) => panic!("lost: {why}"),
            _ => {}
        }
    };
    let (notes, _) = mpsc::channel();
    let mut app = App::new(window, first, prompt(false), notes);
    while !app.window.caught_up() {
        let event = app.window.within(WAIT).expect("the log is told");
        let _ = app.hear(event).expect("the exarchate is not lost");
    }
    app.copy_sink = Some(Box::new(|_| Ok(clipboard::CopyExtent::Whole)));
    app
}

/// Hear the window until `done` of the app.
pub(in crate::tui) fn until(app: &mut App, mut done: impl FnMut(&App) -> bool) {
    loop {
        while let Some(event) = app.window.within(Duration::ZERO) {
            let _ = app.hear(event).expect("the exarchate is not lost");
        }
        if done(app) {
            return;
        }
        let event = app.window.within(WAIT).expect("the awaited event");
        let _ = app.hear(event).expect("the exarchate is not lost");
    }
}

/// Wait for a Stop or recall of `agent` to be settled.
fn settle(app: &mut App, agent: AgentId) {
    until(app, |app| !app.window.taking_back(agent));
}

/// The root is returned alongside its `App`: dropping it would settle the agent
/// mid-test.
pub(in crate::tui) fn app() -> (App, Served, TestAgent) {
    let (app, served, root, _fleet) = app_in_fleet();
    (app, served, root)
}

/// [`app`], with the fleet a test adds helpers to.  The fleet's own root has
/// a tab too, so the root is focused.
fn app_in_fleet() -> (App, Served, TestAgent, Arc<Fleet>) {
    let fleet = Fleet::for_test();
    let root = test_agent(&fleet, "main", None).unwrap();
    let served = serve(
        AgentDirectory::new(fleet.exarchate.clone()),
        BTreeMap::new(),
    );
    let mut app = open(&served);
    until(&mut app, |app| app.window.lives(root.id()));
    app.tabs.set_focus(root.id());
    (app, served, root, fleet)
}

#[test]
fn a_dismissed_agent_gives_its_words_back_and_its_tab_is_hidden_but_kept() {
    let (mut app, _served, root, fleet) = app_in_fleet();
    let mut child = test_agent(&fleet, "kid", Some(&root.mailbox)).unwrap();
    let id = child.id();
    until(&mut app, |app| app.window.lives(id));
    app.tabs.set_focus(id);
    let ctx = ctx();
    let _job = take_job(&mut child.mailbox).expect("its task");
    app.push_note(id, "its transcript");
    app.window.post(id, "later");
    until(&mut app, |app| app.window.log().recallable(id) == ["later"]);

    let _ = crate::tui::commands::route_submit("/dismiss".into(), &mut app, &ctx);
    until(&mut app, |app| app.prompt_state.prompt_text() == "later");

    let listed = |app: &App| app.rows().iter().any(|row| row.id == id);
    assert!(listed(&app), "the focused tab stays");
    assert!(matches!(app.state(id), Some(StateSpan::Dismissed)));
    app.tabs.set_focus(root.id());
    assert!(!listed(&app));
    assert!(app.tabs.scrollback(id).unwrap().blocks() > 0);
    let _ = crate::tui::commands::route_submit("/focus kid".into(), &mut app, &ctx);
    assert!(listed(&app));
}

/// The draft goes to whoever has the focus, so what another did not take waits in the history.
#[test]
fn words_that_come_back_are_put_in_no_draft_for_another_agent() {
    let (mut app, _served, root, fleet) = app_in_fleet();
    let mut child = test_agent(&fleet, "kid", Some(&root.mailbox)).unwrap();
    let id = child.id();
    until(&mut app, |app| app.window.lives(id));
    let _job = take_job(&mut child.mailbox).expect("its task");
    app.window.post(id, "later");
    until(&mut app, |app| app.window.log().recallable(id) == ["later"]);
    app.prompt_state.set_prompt("half typed");
    // Nobody ends its shell here, so this waits for none.
    let within = SessionScope::default().child_for(Duration::ZERO);
    let row = |_| {
        Forensic::SystemNote {
            text: "done".into(),
        }
        .into()
    };
    assert!(root.mailbox.dismiss(id, row, &within).unwrap().0);
    comes_back(&mut app, id, "kid was dismissed");
    assert_eq!(app.prompt_state.prompt_text(), "half typed");
    app.prompt_state.set_prompt("");
    press(&mut app, KeyCode::Up);
    assert_eq!(app.prompt_state.prompt_text(), "later");
}

/// Wait for what `id` did not take, and for the note that says `why` and that it is in the history.
fn comes_back(app: &mut App, id: AgentId, why: &str) {
    until(app, |app| {
        app.window.log().recallable(id).is_empty() && app.window.unsettled().is_empty()
    });
    let focused = app.tabs.focused();
    let told = text(app, focused).replace('`', "");
    assert!(
        told.contains(why) && told.contains("in the history"),
        "{told}"
    );
}

#[test]
fn a_window_attached_later_counts_who_had_ended() {
    let (_first, served, root, fleet) = app_in_fleet();
    let child = test_agent(&fleet, "kid", Some(&root.mailbox)).unwrap();
    child.mailbox.close(crate::record::Cause::Ended).unwrap();
    assert_eq!(open(&served).ended(), 1);
}

/// An app on the exarchate of one directly driven `agent`.
pub(in crate::tui) fn app_of(agent: &Agent) -> (App, Served) {
    let served = serve(
        AgentDirectory::new(agent.fleet.exarchate.clone()),
        BTreeMap::new(),
    );
    (open(&served), served)
}

pub(in crate::tui) fn app_for_host(host: &Host) -> (App, Served) {
    let resumed = host.resumed().clone();
    let served = serve(host.directory(), resumed);
    (open(&served), served)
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

/// A tab beneath `root`, of no agent; frozen, it is watch-only.
fn watched(app: &mut App, root: &TestAgent) -> AgentId {
    let child = AgentId::new(root.id().get() + 1);
    app.tabs.born(child, "watch".into(), Some(root.id()), None);
    child
}

fn job_of(agent: &TestAgent) -> Option<crate::record::JobId> {
    agent.inspect(|view| view.mail().job()).unwrap()
}

/// `agent` busy with a recorded job, whose lease the caller keeps alive.
fn open_exchange(app: &mut App, agent: &mut TestAgent) -> crate::exarchate::Lease {
    agent.say("busy").unwrap();
    let (_, exchange) = take_job(&mut agent.mailbox).unwrap();
    let id = agent.id();
    until(app, |app| app.window.log().job(id).is_some());
    exchange
}

/// A scripted provider source and a bare session for command tests.
pub(in crate::tui) fn ctx() -> CommandCtx<'static> {
    static PROVIDER_SOURCE: ProviderSource =
        ProviderSource::Scripted(std::sync::Mutex::new(std::collections::VecDeque::new()));
    static ACCOUNT_STORE: std::sync::LazyLock<AccountStore> =
        std::sync::LazyLock::new(|| AccountStore::of(crate::app::EXARCH, Ok(Vec::new())));
    static CWD: std::sync::LazyLock<ral_core::path::CwdPath> =
        std::sync::LazyLock::new(|| ral_core::host::cwd().expect("test process has a cwd"));
    CommandCtx {
        provider_source: Ok(&PROVIDER_SOURCE),
        account_store: &ACCOUNT_STORE,
        reread: &|| {},
        cwd: &CWD,
        dial: &|| Err(io::Error::other("this fixture dials nothing")),
        launcher: None,
    }
}

pub(in crate::tui) fn text(app: &mut App, id: AgentId) -> String {
    let (w, _) = app
        .view(id, READ_W, 40, None)
        .expect("the tab under test has a scrollback");
    w.lines
        .iter()
        .map(Row::plain)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_writer_failure_cuts_even_independent_roots_and_freezes_the_view() {
    for poison in [false, true] {
        recording_failure_with_independent_root(poison);
    }
}

/// Hear the exarchate out: how often each agent's fault was told, each before its
/// death, and those that died.
fn faults_until(
    app: &mut App,
    cause: &str,
    mut done: impl FnMut(&[AgentId]) -> bool,
) -> (Vec<AgentId>, Vec<AgentId>) {
    let (mut faults, mut died) = (Vec::new(), Vec::new());
    while !done(&died) {
        let event = app.window.within(WAIT).expect("the owners end");
        match &event {
            WindowEvent::Fault(agent, text) => {
                assert!(text.contains(cause), "{text}");
                faults.push(*agent);
            }
            WindowEvent::Gone(agent, _) => {
                assert!(faults.contains(agent), "the fault precedes the death");
                died.push(*agent);
            }
            _ => {}
        }
        let _ = app.hear(event).expect("the exarchate is not lost");
    }
    (faults, died)
}

fn recording_failure_with_independent_root(poison: bool) {
    use crate::agent::testkit::{host, trunk};
    use crate::record::ViewEvent;

    let root = trunk(false);
    let id = root.id();
    let recorder = root.emitter().clone();
    let host = host(root);
    let (mut app, _served) = app_for_host(&host);
    host.fleet()
        .exarchate
        .address(id)
        .unwrap()
        .act(UserAction::Command(AgentCommand::New {
            name: Some("independent".into()),
        }))
        .unwrap();
    until(&mut app, |app| {
        app.tabs
            .by_name("independent", |id| app.window.lives(id))
            .is_some()
    });
    let other = app
        .tabs
        .by_name("independent", |id| app.window.lives(id))
        .unwrap();
    if poison {
        recorder.poison_append();
        assert!(recorder.check_available().is_err());
    } else {
        recorder.fail_after(7);
        assert!(
            recorder
                .emit(ViewEvent::Thinking {
                    text: "failed".into()
                })
                .is_err()
        );
    }
    let cause = recorder.check_available().unwrap_err().to_string();
    let (mut faults, died) = faults_until(&mut app, &cause, |died| died.len() == 2);
    faults.sort_unstable();
    assert_eq!(faults, [id, other], "a single fault per root");
    assert!(died.contains(&id) && died.contains(&other));
    for id in [id, other] {
        assert!(matches!(app.state(id).unwrap(), StateSpan::Ended));
        assert!(app.tabs.lingering(id));
        assert!(!app.window.lives(id));
        assert!(host.directory().selected(id).is_none());
    }
    loop {
        let event = app.window.within(WAIT).expect("the exarchate is over");
        if app.hear(event).unwrap().is_break() {
            break;
        }
    }
    let failures = host.end();
    assert!(!failures.is_empty() && failures.iter().all(|failure| failure == &cause));
}

/// A helper that has replied waits in its mailbox, not at a commit, when the
/// shared writer fails.
#[test]
fn a_quiesced_helper_delivers_a_late_write_failure_before_its_death() {
    for poison in [false, true] {
        quiesced_helper_outlives_its_writer(poison);
    }
}

fn quiesced_helper_outlives_its_writer(poison: bool) {
    use crate::agent::testkit::{self, ral_call, scripted, set_provider, trunk};
    use crate::provider::scripted::{Reply, Script};
    use crate::record::{Status as ReplyStatus, ViewEvent};

    let mut parent = trunk(false);
    let noted = Script::new().then(Reply::text("the report is noted"));
    set_provider(&mut parent, scripted("test-model", noted));
    let mut child = testkit::marshalled_child(&parent, "failing", "`inherit");
    let (id, recorder, handle) = (child.id(), child.emitter().clone(), child.address().clone());
    let reply = ral_call("reply", "exarch-agents `reply ()");
    let reply = Script::new().then(Reply::tool_calls(vec![reply]));
    set_provider(&mut child, scripted("test-model", reply));
    testkit::launch_child(&parent, child, None);
    let host = testkit::host(parent);
    let (mut app, _served) = app_for_host(&host);
    let quiesced = || {
        let inspected = handle.inspect(|view| {
            let (line, status) = view.status_at()?;
            let quiesced = view.mail().job().is_none() && matches!(status, ReplyStatus::Replied(_));
            quiesced.then_some(line)
        });
        inspected.unwrap()
    };
    let payment = ral_core::test_helper::eventually(Duration::from_secs(5), quiesced);
    handle
        .exarchate()
        .certify(payment.expect("the helper replies and quiesces"))
        .unwrap();
    until(&mut app, |app| app.tabs.in_bar(id));
    if poison {
        recorder.poison_append();
    } else {
        recorder.fail_after(11);
        let late = ViewEvent::Thinking {
            text: "late".into(),
        };
        recorder.emit(late).unwrap_err();
    }
    let cause = recorder.check_available().unwrap_err().to_string();

    let (faults, _) = faults_until(&mut app, &cause, |died| died.contains(&id));
    assert_eq!(faults.iter().filter(|&&agent| agent == id).count(), 1);
    assert!(!handle.is_live());
    assert!(app.tabs.lingering(id));
    assert!(host.end().contains(&cause));
}

#[test]
fn escape_and_ctrl_c_stop_the_recorded_root_or_helper_job_and_recall_text() {
    use crate::exarchate::AgentAddress;
    use ral_core::process::CancelCause;

    for helper_focused in [false, true] {
        for key in STOPS {
            let (mut app, _served, mut root, fleet) = app_in_fleet();
            let mut child = test_agent(&fleet, "child", Some(&root.mailbox)).unwrap();
            until(&mut app, |app| app.tabs.in_bar(child.id()));
            // A root settles only once no helper owes it.
            take_task(&mut child.mailbox);
            let paid = crate::record::Status::Replied(ral_core::data::FOValue::Unit);
            child.mailbox.deliver_report(paid).unwrap();
            let _ = root
                .mailbox
                .drain()
                .unwrap()
                .take(FollowUp::Nothing, vec![], None);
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
            let id = focused.id();
            app.tabs.set_focus(id);
            let job = app.window.log().job(id).expect("JobOpened addresses Stop");
            focused.say("one").unwrap();
            focused
                .act(UserAction::Command(AgentCommand::Status { window: None }))
                .unwrap();
            focused.say("two\n界\n").unwrap();
            until(&mut app, |app| app.window.log().recallable(id).len() == 2);
            app.prompt_state.set_prompt("unfinished draft");

            app.key(key, &ctx());
            settle(&mut app, id);

            assert_eq!(exchange.cause(), Some(CancelCause::Interrupted));
            assert!(!untouched.is_cancelled());
            assert!(
                root_handle.is_live() && child_handle.is_live(),
                "Stop ends no lives"
            );
            assert_eq!(focused.queued(), ["/status"]);
            let recalled = app.prompt_state.prompt_text();
            ["one", "two\n界", "unfinished draft"]
                .iter()
                .try_fold(0, |from, part| {
                    recalled[from..].find(part).map(|at| from + at + part.len())
                })
                .unwrap_or_else(|| {
                    panic!("queued prompts and draft are all recalled: {recalled:?}")
                });
            assert_eq!(
                app.window.log().job(id),
                Some(job),
                "Stop is not settlement"
            );
            assert!(settle_next(mailbox));
            let Next::Command { mut offered, .. } = mailbox.next() else {
                panic!("the unrecalled command is offered");
            };
            assert!(matches!(
                offered.take(FollowUp::Nothing, vec![], None).unwrap(),
                Some((_, OfferedItem::Command(_, AgentCommand::Status { .. })))
            ));
            drop(offered);
            until(&mut app, |app| app.window.log().is_quiesced(id));
            app.key(key, &ctx());
            assert!(!app.window.taking_back(id), "no job, so no Stop");
            assert_eq!(app.prompt_state.prompt_text(), recalled);

            focused.say("next").unwrap();
            let Next::Take {
                mut offered,
                exchange: next,
            } = mailbox.next()
            else {
                panic!("a new exchange takes the next prompt");
            };
            let prompt = single_input(
                offered
                    .take(FollowUp::Nothing, vec![], None)
                    .unwrap()
                    .unwrap()
                    .1,
            );
            drop(offered);
            assert!(
                matches!(prompt, (Post { sender: Sender::Human, text, .. }, _) if text == "next")
            );
            assert!(!next.is_cancelled());
            assert!(child_handle.is_live());
        }
    }
}

#[test]
fn escape_on_a_root_with_a_working_helper_settles_its_job_and_the_report_opens_another() {
    use crate::record::Status as ReplyStatus;
    use ral_core::process::CancelCause;

    let (mut app, _served, mut root, fleet) = app_in_fleet();
    let mut helper = test_agent(&fleet, "helper", Some(&root.mailbox)).unwrap();
    crate::agent::testkit::take_task(&mut helper.mailbox);
    until(&mut app, |app| app.tabs.in_bar(helper.id()));
    let root_exchange = open_exchange(&mut app, &mut root);
    let job = job_of(&root).unwrap();

    press(&mut app, KeyCode::Esc);
    settle(&mut app, root.id());

    assert_eq!(root_exchange.cause(), Some(CancelCause::Interrupted));
    assert!(helper.is_live(), "Stop preserves helpers");
    assert!(!helper.mailbox.home().is_cancelled());
    assert!(settle_next(&mut root.mailbox), "at once, though it works");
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
            Some(PostDetail::Ended(_)),
        ),
        exchange,
    )) = take_job(&mut root.mailbox)
    else {
        panic!("the helper's report wakes the root");
    };
    assert_eq!(id, helper.id());
    assert!(!exchange.is_cancelled(), "the report runs a live exchange");
    assert_ne!(
        job_of(&root),
        Some(job),
        "the report opens a job of its own"
    );
    assert!(!settle_next(&mut root.mailbox));
    until(&mut app, |app| app.window.log().job(root.id()).is_none());
}

#[test]
fn escape_waits_for_job_opened_and_does_nothing_after_job_settled() {
    let (mut app, _served, mut root) = app();
    let id = root.id();
    root.say("waiting, quiesced").unwrap();
    until(&mut app, |app| !app.window.log().recallable(id).is_empty());
    app.prompt_state.set_prompt("draft");
    press(&mut app, KeyCode::Esc);
    assert!(
        !app.window.taking_back(id),
        "once quiesced there is no job to stop"
    );
    let (_, exchange) = take_job(&mut root.mailbox).unwrap();
    press(&mut app, KeyCode::Esc);
    assert!(
        !app.window.taking_back(id) && !exchange.is_cancelled(),
        "the window has not seen JobOpened"
    );
    until(&mut app, |app| app.window.log().job(id).is_some());
    press(&mut app, KeyCode::Esc);
    settle(&mut app, id);
    assert!(exchange.is_cancelled());
    assert!(settle_next(&mut root.mailbox));
    until(&mut app, |app| app.window.log().job(id).is_none());
    root.say("future prompt").unwrap();
    until(&mut app, |app| !app.window.log().recallable(id).is_empty());
    press(&mut app, KeyCode::Esc);
    assert!(!app.window.taking_back(id));
    assert_eq!(root.queued(), ["future prompt"]);
    assert_eq!(app.prompt_state.prompt_text(), "draft");
}

#[test]
fn popup_and_overlay_own_escape_before_stop() {
    use crate::record::{Commit, NonEmpty, Record, Transcript, Voice};

    let mut root = Agent::for_test("system").unwrap();
    let (mut app, _served) = app_of(&root);
    let id = root.id();
    root.address().say("busy").unwrap();
    let (_, exchange) = take_job(&mut root.mailbox).unwrap();
    let handle = root.address();
    handle.say("queued").unwrap();
    until(&mut app, |app| {
        app.window.log().recallable(id) == ["queued"]
    });
    app.prompt_state.set_prompt("/th");
    press(&mut app, KeyCode::Esc);
    assert!(app.prompt_state.menu().is_none());
    assert!(!exchange.is_cancelled());
    assert_eq!(handle.queued(), ["queued"]);
    assert_eq!(app.prompt_state.prompt_text(), "/th");

    let prev = app
        .tabs
        .scrollback(id)
        .expect("the tab is open")
        .last_line();
    app.commit(&Commit::placeholder(
        root.id(),
        prev + 1,
        NonEmpty::one(Record::Transcript(Transcript::UserPrompt {
            turn: 1,
            text: "hello".into(),
            voice: Voice::Human,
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

    let (mut app, _served, _root) = app();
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
    let (mut app, _served, root) = app();
    app.prompt_state.set_prompt("/th");
    let child = watched(&mut app, &root);
    app.freeze(child);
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
        let (mut app, _served, _root) = app();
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
    let (mut app, _served, mut root) = app();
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

/// Put a recorded answer on the root's tab, and collect what gets copied.
fn answered(app: &mut App, root: &mut Agent) -> (u64, Arc<std::sync::Mutex<Vec<String>>>) {
    crate::agent::testkit::close_exchange(root, "say it", "recorded\n");
    until(app, |app| app.latest_reply() == "recorded");
    let line = crate::exarchate::commits(root.emitter())
        .last()
        .unwrap()
        .number();
    let copied = Arc::new(std::sync::Mutex::new(Vec::new()));
    let output = copied.clone();
    app.copy_sink = Some(Box::new(move |text| {
        output.lock().unwrap().push(text.to_string());
        Ok(clipboard::CopyExtent::Whole)
    }));
    (line, copied)
}

fn copy(text: &str, finished: bool) -> Effect {
    let text = text.into();
    Effect::Copy { text, finished }
}

fn long_copy() -> std::path::PathBuf {
    let state = crate::app::EXARCH.xdg_dir(ral_core::path::XdgKind::State);
    state.unwrap().join("copy.txt")
}

#[test]
fn a_copy_that_fits_the_terminal_leaves_no_file_and_a_longer_one_is_saved_whole() {
    let test = "tui::app::tests::a_copy_that_fits_the_terminal_leaves_no_file_and_a_longer_one_is_saved_whole";
    crate::tests::with_xdg_home(test, |_| {
        const CARRIES: usize = 4;
        let mut root = Agent::for_test("system").unwrap();
        let (mut app, _served) = app_of(&root);
        answered(&mut app, &mut root);
        app.copy_sink = Some(Box::new(|text| {
            Ok(if text.len() > CARRIES {
                clipboard::CopyExtent::Tail(CARRIES)
            } else {
                clipboard::CopyExtent::Whole
            })
        }));
        let copy_through = |app: &mut App, text| {
            app.apply(copy(text, true));
            until(app, |app| app.pending_copy.is_none());
        };
        let file = long_copy();
        copy_through(&mut app, "tiny");
        assert!(!file.exists());
        assert!(matches!(app.gesture.toast(), Some(Toast::Copied(4))));
        for text in ["first long", "the second\n"] {
            copy_through(&mut app, text);
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "the second\n");
        assert!(matches!(
            app.gesture.toast(),
            Some(Toast::Tail(4, Some(named))) if named.ends_with("copy.txt")
        ));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions();
            assert_eq!(mode(&file).mode() & 0o777, 0o600);
            assert_eq!(mode(file.parent().unwrap()).mode() & 0o777, 0o700);
        }
    });
}

#[test]
fn a_failure_to_save_a_copy_is_told_in_the_tab_it_came_from() {
    let test = "tui::app::tests::a_failure_to_save_a_copy_is_told_in_the_tab_it_came_from";
    crate::tests::with_xdg_home(test, |_| {
        std::fs::create_dir_all(long_copy()).unwrap();
        let mut root = Agent::for_test("system").unwrap();
        let (mut app, _served) = app_of(&root);
        answered(&mut app, &mut root);
        app.copy_sink = Some(Box::new(|_| Ok(clipboard::CopyExtent::Tail(4))));
        let (release, held) = mpsc::channel::<()>();
        root.emitter().before_sync(move || {
            held.recv_timeout(WAIT).map_err(io::Error::other)?;
            Ok(())
        });
        app.apply(copy("too long", true));
        let child = AgentId::new(root.id().get() + 1);
        app.tabs.born(child, "watch".into(), Some(root.id()), None);
        app.tabs.set_focus(child);
        release.send(()).unwrap();
        until(&mut app, |app| app.pending_copy.is_none());
        assert!(matches!(app.gesture.toast(), Some(Toast::Tail(4, None))));
        let told = "could not save the whole copy";
        assert!(text(&mut app, root.id()).contains(told));
        assert!(!text(&mut app, child).contains(told));
    });
}

#[test]
fn a_copy_of_a_line_not_yet_certified_is_done_when_it_is() {
    let mut root = Agent::for_test("system").unwrap();
    let (mut app, _served) = app_of(&root);
    let (line, copied) = answered(&mut app, &mut root);
    let (release, held) = mpsc::channel::<()>();
    root.emitter().before_sync(move || {
        held.recv_timeout(WAIT).map_err(io::Error::other)?;
        Ok(())
    });
    app.prompt_state.set_prompt("/copy");
    press(&mut app, KeyCode::Enter);
    assert!(copied.lock().unwrap().is_empty(), "nothing provisional");
    release.send(()).unwrap();
    until(&mut app, |_| !copied.lock().unwrap().is_empty());
    assert_eq!(*copied.lock().unwrap(), ["recorded"]);
    root.emitter().assert_synced_through(line);

    // A finished selection waits on no answer still streaming; one that reaches into it is refused.
    root.emitter()
        .transient(Transient::Token("unrecorded".into()));
    until(&mut app, |app| app.copy_line().is_err());
    app.apply(copy("selected", true));
    app.apply(copy("unfinished", false));
    assert_eq!(*copied.lock().unwrap(), ["recorded", "selected"]);
    let refusal = app.copy_line().unwrap_err();
    assert!(refusal.contains("still streaming"), "{refusal}");
}

#[test]
fn a_later_copy_of_the_draft_takes_the_place_of_a_held_one() {
    let mut root = Agent::for_test("system").unwrap();
    let (mut app, _served) = app_of(&root);
    let (_, copied) = answered(&mut app, &mut root);
    let (release, held) = mpsc::channel::<()>();
    root.emitter().before_sync(move || {
        held.recv_timeout(WAIT).map_err(io::Error::other)?;
        Ok(())
    });
    app.apply(copy("recorded", true));
    let draft = select_prompt(&mut app);
    assert!(app.copy_prompt_selection());
    release.send(()).unwrap();
    until(&mut app, |app| {
        app.window.certified(app.copy_line().unwrap())
    });
    assert_eq!(*copied.lock().unwrap(), [draft]);
}

#[test]
fn a_held_copy_is_given_up_with_a_word_when_the_agent_faults_or_the_exarchate_ends() {
    for ended in [false, true] {
        let mut root = Agent::for_test("system").unwrap();
        let (mut app, _served) = app_of(&root);
        let (release, held) = mpsc::channel::<()>();
        root.emitter().before_sync(move || {
            held.recv_timeout(WAIT).map_err(io::Error::other)?;
            Ok(())
        });
        let (_, copied) = answered(&mut app, &mut root);
        app.apply(copy("recorded", true));
        let event = if ended {
            WindowEvent::Ended
        } else {
            WindowEvent::Fault(root.id(), "disk full".into())
        };
        let _ = app.hear(event).unwrap();
        assert!(text(&mut app, root.id()).contains("nothing was copied"));
        let said = |why: &String| why.contains("nothing was copied");
        assert!(app.unshown.iter().any(said), "leaving would print it");
        release.send(()).unwrap();
        until(&mut app, |app| {
            app.window.certified(app.copy_line().unwrap())
        });
        assert!(copied.lock().unwrap().is_empty());
    }
}

#[test]
fn a_prompt_not_yet_taken_comes_back_to_the_draft_ahead_of_what_was_typed_since() {
    let (mut app, _served, mut root) = app();
    let id = root.id();
    let exchange = open_exchange(&mut app, &mut root);
    app.prompt_state.set_prompt("queued");
    press(&mut app, KeyCode::Enter);
    until(&mut app, |app| {
        app.window.log().recallable(id) == ["queued"]
    });
    press(&mut app, KeyCode::Esc);
    app.prompt_state.set_prompt("typed since");
    settle(&mut app, id);
    assert!(exchange.is_cancelled());
    assert_eq!(app.prompt_state.prompt_text(), "queued\n\ntyped since");
    assert_eq!(root.queued(), [""; 0]);
}

/// Up right after Enter, with the post still on its way.
#[test]
fn up_takes_back_a_prompt_that_the_window_has_not_yet_seen_queued() {
    let (mut app, _served, mut root) = app();
    let id = root.id();
    let _exchange = open_exchange(&mut app, &mut root);
    app.prompt_state.set_prompt("hasty");
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Up);
    until(&mut app, |app| {
        !app.window.taking_back(id) && app.prompt_state.prompt_text() == "hasty"
    });
    assert_eq!(root.queued(), [""; 0]);
}

/// Input held for a tab still reaches it when the window already knows that its
/// agent has closed.
#[test]
fn a_tab_takes_input_until_it_has_heard_of_its_close() {
    let (mut app, _served, root) = app();
    let id = root.id();
    root.mailbox.close(crate::record::Cause::Ended).unwrap();
    let close = loop {
        let event = app.window.within(WAIT).expect("the close is told");
        if matches!(&event, WindowEvent::Slice(slice) if slice.agent() == id)
            && !app.window.lives(id)
        {
            break event;
        }
        let _ = app.hear(event).unwrap();
    };
    assert!(app.is_steerable());
    let _ = app.hear(close).unwrap();
    assert_ne!(app.tabs.focused(), id);
}

#[test]
fn a_post_whose_session_is_closed_under_it_comes_back_with_a_note() {
    let (mut app, _served, mut root) = app();
    let id = root.id();
    let _exchange = open_exchange(&mut app, &mut root);
    app.prompt_state.set_prompt("too late");
    press(&mut app, KeyCode::Enter);
    until(&mut app, |app| {
        app.window.log().recallable(id) == ["too late"]
    });
    root.mailbox.close(crate::record::Cause::Ended).unwrap();
    comes_back(&mut app, id, "main was closed or cleared");
    press(&mut app, KeyCode::Up);
    assert_eq!(app.prompt_state.prompt_text(), "too late");
}

#[test]
fn a_stop_reason_is_drawn_from_the_log_and_none_for_a_reply() {
    use crate::record::{Commit, NonEmpty, Record, Transcript};
    let (mut app, _served, root) = app();
    let stopped = |app: &mut App, reason: &str| {
        let number = app.tabs.scrollback(root.id()).unwrap().last_line() + 1;
        let row = Record::Transcript(Transcript::AssistantMessage {
            turn: number,
            message: genai::chat::ChatMessage::assistant("text"),
            stop_reason: Some(reason.into()),
            reply_author: None,
        });
        app.commit(&Commit::placeholder(root.id(), number, NonEmpty::one(row)));
        text(app, root.id())
    };
    for routine in ["tool_use", "end_turn"] {
        assert!(!stopped(&mut app, routine).contains(routine));
    }
    assert!(stopped(&mut app, "content_filter").contains("content_filter"));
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

/// The places of a frame showing the first `n` rows of one block.
fn rows(n: usize) -> Vec<crate::tui::scrollback::RowPos> {
    (0..n)
        .map(|row| crate::tui::scrollback::RowPos { block: 0, row })
        .collect()
}

/// Draws a frame with the transcript above row 8 and the prompt from row 10.
fn mouse_frame(app: &mut App) {
    use ratatui::{Terminal, backend::TestBackend, layout::Rect};

    let mut terminal = Terminal::new(TestBackend::new(40, 20)).unwrap();
    terminal
        .draw(|frame| app.prompt_state.render(frame, Rect::new(2, 10, 30, 4)))
        .unwrap();
    app.gesture.record_frame(super::super::gesture::FrameGeom {
        text: Rect::new(0, 0, 40, 8),
        places: rows(8),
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
            Ok(clipboard::CopyExtent::Whole)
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
        let (mut app, _served, mut root) = app();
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
fn a_copy_chord_with_nothing_to_copy_does_nothing() {
    let (mut app, _served, mut root) = app();
    let exchange = open_exchange(&mut app, &mut root);
    app.prompt_state.set_prompt("a draft");
    let copies = [
        (
            KeyCode::Char('C'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ),
        (KeyCode::Char('c'), KeyModifiers::SUPER),
        (KeyCode::Insert, KeyModifiers::CONTROL),
    ];
    let press = |app: &mut App| {
        for (code, modifiers) in copies {
            app.key(KeyEvent::new(code, modifiers), &ctx());
        }
    };
    press(&mut app);
    settle(&mut app, root.id());
    assert!(!exchange.is_cancelled());
    assert_eq!(app.prompt_state.prompt_text(), "a draft");
    super::super::login::login(&mut app);
    press(&mut app);
    settle(&mut app, root.id());
    assert!(app.overlay.is_some() && !exchange.is_cancelled());
    ctrl(&mut app, 'c');
    assert!(app.overlay.is_none());
    ctrl(&mut app, 'c');
    settle(&mut app, root.id());
    assert!(exchange.is_cancelled());
}

#[test]
fn a_copy_needs_the_prompts_focus_and_a_click_on_its_selection() {
    let (mut app, _served, mut root) = app();
    let exchange = open_exchange(&mut app, &mut root);
    let selected = select_prompt(&mut app);
    app.copy_sink = Some(Box::new(|_| panic!("copy is gated")));
    mouse(&mut app, [(RIGHT, 2, 1)]);

    let child = watched(&mut app, &root);
    app.freeze(child);
    app.tabs.set_focus(child);
    ctrl(&mut app, 'c');
    app.tabs.set_focus(root.id());
    assert_eq!(app.prompt_state.selection_text(), Some(selected.clone()));

    assert!(!exchange.is_cancelled());
    app.matrix_nav(Nav::Toggle);
    ctrl(&mut app, 'c');
    assert!(app.matrix_navigating());
    assert_eq!(app.prompt_state.selection_text(), Some(selected));
    settle(&mut app, root.id());
    assert!(exchange.is_cancelled(), "under the matrix it interrupts");
}

#[test]
fn right_click_does_not_steal_an_owned_drag() {
    let (mut app, _served, _root) = app();
    select_prompt(&mut app);
    mouse(&mut app, [(DOWN, 2, 10), (DRAG, 8, 10)]);
    let selected = app.prompt_state.selection_text();
    assert!(selected.is_some());
    app.copy_sink = Some(Box::new(|_| panic!("a left drag owns the gesture")));
    mouse(&mut app, [(RIGHT, 4, 10)]);
    assert!(matches!(app.mouse_owner, Some(PressTarget::Prompt(_))));
    assert_eq!(app.prompt_state.selection_text(), selected);
    mouse(&mut app, [(UP, 8, 10)]);
    assert!(app.mouse_owner.is_none());
}

#[test]
fn history_search_owns_enter_and_the_stop_keys() {
    let enter = (KeyEvent::from(KeyCode::Enter), "historical prompt");
    let stops = STOPS.map(|key| (key, "unfinished draft"));
    for (finish, left) in std::iter::once(enter).chain(stops) {
        let (mut app, _served, mut root) = app();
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
        let (mut app, _served, mut root) = app();
        let exchange = open_exchange(&mut app, &mut root);
        root.say("queued").unwrap();
        app.prompt_state.set_prompt("draft");
        let child = watched(&mut app, &root);

        press(&mut app, KeyCode::Tab);
        assert!(app.matrix_navigating());
        assert_eq!(app.matrix_cursor(&app.rows()), Some(root.id()));
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('x'));
        assert_eq!(app.matrix_cursor(&app.rows()), Some(child));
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
    use crate::record::{Commit, NonEmpty, Record};

    let (mut app, _served, root) = app();
    let helper = watched(&mut app, &root);
    let answer = |number, text: &str| {
        let answer = crate::agent::testkit::answer_row(text);
        let rows = NonEmpty::one(Record::from(answer));
        Commit::placeholder(helper, number, rows)
    };
    app.commit(&answer(1, "alive"));
    let _ = app.hear(WindowEvent::Gone(helper, Vec::new())).unwrap();
    let frozen = text(&mut app, helper);
    app.commit(&answer(2, "straggler"));
    assert_eq!(text(&mut app, helper), frozen);
    let state = app.state(helper).unwrap();
    assert!(matches!(state, StateSpan::Ended));
}

/// A call that waits for a silent shell is timed from the silence, though that began earlier.
#[test]
fn a_silent_shell_is_named_while_a_call_waits_for_it_and_at_rest() {
    let (mut app, _served, root) = app();
    let label = |app: &App| {
        let state = app.state(root.id()).unwrap();
        let line = rule_line(200, state, None, &Usage::default(), 0, None, ("", "m"));
        ["evaluating", "shell silent", "ready"]
            .into_iter()
            .find(|label| line.to_string().contains(label))
    };
    for (transient, shown) in [
        (Transient::ShellSilent(true), "shell silent"),
        (Transient::State(AgentState::Evaluating), "shell silent"),
        (Transient::ShellSilent(false), "evaluating"),
    ] {
        let silent = matches!(transient, Transient::ShellSilent(true));
        let state = match &transient {
            Transient::State(state) => Some(*state),
            _ => None,
        };
        root.emitter().transient(transient);
        let id = root.id();
        until(&mut app, |app| {
            app.window.live_state(id).is_some_and(|now| {
                state.is_none_or(|state| now.vitals.state == state)
                    && now.vitals.silent.is_some() == (silent || state.is_some())
            })
        });
        assert_eq!(label(&app), Some(shown));
    }
}

/// Enter in `/rewind` rewinds the tab the overlay was opened on, whichever
/// tab has focus by then.
#[test]
fn rewind_acts_on_the_tab_it_was_opened_on() {
    use crate::record::{Commit, NonEmpty, Record, Transcript, Voice};

    let (mut app, _served, mut root) = app();
    let child = watched(&mut app, &root);
    let prev = app.tabs.scrollback(root.id()).unwrap().last_line();
    app.commit(&Commit::placeholder(
        root.id(),
        prev + 1,
        NonEmpty::one(Record::Transcript(Transcript::UserPrompt {
            turn: 1,
            text: "hello".into(),
            voice: Voice::Human,
        })),
    ));

    rewind::rewind(&mut app);
    app.tabs.set_focus(child);
    app.overlay_input(&Input::Key(KeyCode::Enter), &ctx());

    assert!(app.overlay.is_none(), "Enter closes the overlay");
    let id = root.id();
    until(&mut app, |app| !app.window.log().queued(id).is_empty());
    let Next::Command { mut offered, .. } = root.mailbox.next() else {
        panic!("the rewind went to the tab it was opened on");
    };
    assert!(matches!(
        offered.take(FollowUp::Nothing, vec![], None).unwrap(),
        Some((_, OfferedItem::Command(_, AgentCommand::Rewind(1))))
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
        places: rows(5),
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

/// The clock alone ends a copy's message; a drag over nothing copies nothing.
#[test]
fn a_copys_message_ends_by_the_clock_and_nothing_is_no_copy() {
    let (mut app, _served, _root) = app();
    mouse_frame(&mut app);
    mouse(&mut app, [(DOWN, 2, 7), (DRAG, 8, 7), (UP, 8, 7)]);
    assert!(app.pending_copy.is_none() && !app.clock().1);
    app.gesture.note(Toast::Copied(1));
    assert!(app.clock().1);
    std::thread::sleep(crate::tui::gesture::COPY_TOAST_TTL);
    assert!(!app.clock().1);
}

/// The screen has no row above its first for a drag to reach.
#[test]
fn a_drag_up_to_the_first_row_scrolls() {
    use crate::tui::gesture::Effect;
    let (mut app, _served, _root) = app();
    mouse_frame(&mut app);
    let mut drag = |from, to| {
        mouse(&mut app, [(DOWN, 2, from)]);
        let me = MouseEvent {
            kind: DRAG,
            column: 8,
            row: to,
            modifiers: KeyModifiers::NONE,
        };
        matches!(app.gesture.drag(me, 3), Some(Effect::Scroll(-3)))
    };
    assert!(drag(3, 0));
    assert!(!drag(3, 1));
    assert!(!drag(0, 0), "a selection within the first row stays there");
}

/// After a rewind other blocks may stand where the selection was made, but not
/// after another tab's, nor after its end.
#[test]
fn a_rewind_drops_the_selection_of_its_own_tab() {
    use crate::record::{Commit, Control, NonEmpty, Record, Transcript};
    let (mut app, _served, root) = app();
    mouse_frame(&mut app);
    mouse(&mut app, [(DOWN, 2, 1), (DRAG, 8, 3)]);
    let rewound = || Record::Transcript(Transcript::Rewound { anchor: 1 });
    let helper = watched(&mut app, &root);
    for record in [rewound(), Record::Control(Control::SessionClosed)] {
        app.commit(&Commit::placeholder(helper, 1, NonEmpty::one(record)));
        assert!(app.gesture.selection().is_some());
    }
    app.commit(&Commit::placeholder(root.id(), 1, NonEmpty::one(rewound())));
    assert!(app.gesture.selection().is_none());
}

#[test]
fn a_drag_belongs_to_the_pane_it_began_in() {
    let (mut app, _served, _root) = app();
    app.prompt_state.set_prompt("untouched draft");
    mouse_frame(&mut app);
    mouse(&mut app, [(DOWN, 2, 1), (DRAG, 8, 10)]);
    assert_eq!(app.mouse_owner, Some(PressTarget::Transcript));
    mouse(&mut app, [(UP, 8, 10)]);
    assert_eq!(app.mouse_owner, None);
    assert!(app.gesture.selection().is_some());
    assert!(app.prompt_state.selection_text().is_none());
    assert_eq!(app.prompt_state.prompt_text(), "untouched draft");

    let (mut app, _served, _root) = crate::tui::app::tests::app();
    app.prompt_state.set_prompt("select this draft");
    mouse_frame(&mut app);
    mouse(&mut app, [(DOWN, 2, 10), (DRAG, 8, 1)]);
    assert!(matches!(app.mouse_owner, Some(PressTarget::Prompt(_))));
    mouse(&mut app, [(UP, 8, 1), (DRAG, 9, 10)]);
    assert_eq!(app.mouse_owner, None);
    assert!(app.gesture.selection().is_none());
}

/// Shift hands the gesture to the terminal until the button is up, even when
/// Shift itself is released first.
#[test]
fn only_a_shifted_left_press_latches_terminal_ownership() {
    let (mut app, _served, _root) = app();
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
    assert_eq!(shifted(DOWN), Some(PressTarget::Terminal));
    mouse(&mut app, [(DRAG, 8, 1)]);
    assert_eq!(app.mouse_owner, Some(PressTarget::Terminal));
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
        let (mut app, _served, root) = app();
        let child = watched(&mut app, &root);
        app.prompt_state.set_prompt("select this draft");
        mouse_frame(&mut app);
        mouse(&mut app, [(DOWN, 20, 10)]);
        assert!(matches!(app.mouse_owner, Some(PressTarget::Prompt(_))));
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
    let finishes = [KeyEvent::from(KeyCode::Enter), STOPS[0], STOPS[1]];
    for (vi, finish) in [true, false]
        .into_iter()
        .flat_map(|vi| finishes.map(|f| (vi, f)))
    {
        let (mut app, _served, mut root) = app();
        let exchange = open_exchange(&mut app, &mut root);
        app.prompt_state = prompt(vi);
        app.prompt_state.set_prompt("searchable Draft");
        if vi {
            // Normal mode, without the application's own Escape.
            app.prompt_state.edit_input(KeyCode::Esc.into());
            press(&mut app, KeyCode::Char('/'));
            assert_eq!(ctrl(&mut app, 'g'), None);
        } else {
            ctrl(&mut app, 's');
        }
        assert!(app.prompt_state.editor_is_searching());
        app.key(
            KeyEvent::new(KeyCode::Char('D'), KeyModifiers::SHIFT),
            &ctx(),
        );
        press(&mut app, KeyCode::Char('r'));
        assert_eq!(
            app.prompt_state.search_status().as_deref(),
            Some("search [Dr]")
        );
        assert_eq!(app.key(finish, &ctx()), None);
        assert!(!app.prompt_state.editor_is_searching());
        assert!(!exchange.is_cancelled());
        assert_eq!(app.prompt_state.prompt_text(), "searchable Draft");
    }
}

#[test]
fn a_stop_that_recalls_nothing_still_consumes_vi_escape() {
    let (mut app, _served, mut root) = app();
    app.prompt_state = prompt(true);
    app.prompt_state.set_prompt("abc");
    let exchange = open_exchange(&mut app, &mut root);
    press(&mut app, KeyCode::Esc);
    settle(&mut app, root.id());
    assert!(exchange.is_cancelled());
    press(&mut app, KeyCode::Char('x'));
    assert_eq!(app.prompt_state.prompt_text(), "abcx");
}

#[test]
fn a_picture_without_words_is_posted_and_comes_back_before_those_in_the_box() {
    let (mut app, _served, mut root) = app();
    let id = root.id();
    let _exchange = open_exchange(&mut app, &mut root);
    let both = pictured("", &[1, 2]).pictures;
    app.prompt_state.set_prompt("  ");
    press(&mut app, KeyCode::Enter);
    app.prompt_state.pictures = both[..1].to_vec();
    for line in ["/help", "/zzz"] {
        app.prompt_state.set_prompt(line);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.prompt_state.pictures, &both[..1]);
    }
    press(&mut app, KeyCode::Enter);
    until(&mut app, |app| {
        app.window.log().recallable(id) == ["[1 picture]"]
    });
    app.prompt_state.pictures = both[1..].to_vec();
    press(&mut app, KeyCode::Esc);
    settle(&mut app, id);
    assert_eq!(app.prompt_state.pictures, both);
}

#[test]
fn the_picture_keys_say_why_a_clipboard_is_out_of_reach() {
    let (mut app, _served, root) = app();
    app.clipboard = Clipboard::new(true);
    for (vi, modifiers) in [(false, KeyModifiers::CONTROL), (true, KeyModifiers::ALT)] {
        app.prompt_state = prompt(vi);
        app.key(KeyEvent::new(KeyCode::Char('v'), modifiers), &ctx());
        assert!(!app.prompt_state.preparing && app.prompt_state.pictures.is_empty());
    }
    assert_eq!(text(&mut app, root.id()).matches("--at PLACE").count(), 2);
}

#[test]
fn a_picture_is_prepared_beside_the_draft_which_waits_for_it() {
    let (mut app, _served, mut root) = app();
    let _exchange = open_exchange(&mut app, &mut root);
    let (jobs, done) = mpsc::channel();
    app.jobs = jobs;
    let (give, given) = mpsc::channel();
    app.attach(move || given.recv().unwrap());
    app.attach(|| panic!("one at a time"));
    assert!(!app.prompt_state.takes_recall());
    app.prompt_state.set_prompt("why?");
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.prompt_state.prompt_text(), "why?");
    let picture = pictured("", &[1]).pictures.remove(0);
    give.send(Ok(picture.clone())).unwrap();
    done.recv_timeout(WAIT).unwrap()(&mut app, &ctx());
    assert_eq!(app.prompt_state.pictures, [picture]);
    app.attach(|| Err("no picture".into()));
    done.recv_timeout(WAIT).unwrap()(&mut app, &ctx());
    assert!(text(&mut app, root.id()).contains("no picture"));
    press(&mut app, KeyCode::Enter);
    until(&mut app, |app| {
        app.window.log().recallable(root.id()) == ["why? [1 picture]"]
    });
}
