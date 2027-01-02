use super::*;
use crate::agent::nudge::Facts;
use crate::card::testkit::card_value;
use crate::exarchate::UserAction;
use crate::exarchate::{AgentAddress, FollowUp, Next, OfferedItem, all_commits};
use crate::record::{
    AgentCommand, Commit, Control, PostId, Sender, Status, Transcript, ViewEvent, Voice,
};
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::carrier::{IdentityTransport, Transport as _};
use ral_core::shell::runtime::{SessionHost, Surfaced};
use ral_core::test_helper::eventually;
use std::borrow::Cow;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};

const WAIT: Duration = Duration::from_secs(10);

thread_local! {
    static REFUSE_BOOT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static BOOTS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}
static ENGINE_DEFINITIONS: [EngineDefinition; 1] = [EngineDefinition {
    tag: crate::shell_eval::builtins::ENGINE_TAG,
    runtime: |spec| {
        let mut runtime = crate::boot::engine_runtime(spec)?;
        runtime.install_builtins(WORKER_REGISTRY_TEST_BUILTINS);
        Ok(runtime)
    },
    boot: |session, shell| {
        BOOTS.set(BOOTS.get() + 1);
        if REFUSE_BOOT.replace(false) {
            return Err(ral_core::error::Error::new(ral_core::fact::Reason::State(
                Box::new(ral_core::fact::StateFailure::MissingAmbient(
                    ral_core::fact::AmbientSetting::Home,
                )),
            )));
        }
        crate::boot::boot_engine(session, shell)
    },
    named_profile: crate::policy::named_profile,
}];

/// Nothing is left but when the agent began, said once.
fn assert_cleared(agent: &Agent) {
    let left = agent.rendered_messages();
    assert!(
        matches!(left.as_slice(), [only] if is_began(only)),
        "{left:?}"
    );
}

fn identity(agent: &Agent) -> Arc<IdentityTransport> {
    Arc::clone(agent.engine().identity())
}

/// Whether a quiet finish is told of its pin, which it is once.
fn nudged(agent: &mut Agent) -> bool {
    let facts = Facts {
        must_reply: false,
        pinned: Some("keep".into()),
        quiet: true,
    };
    let body = &mut agent.body;
    let finished = Ok(&crate::agent::outcome::Outcome::Complete);
    body.nudges.react(finished, &facts, &body.log).is_some()
}

fn hourly_ping(agent: &Agent) {
    let hourly = crate::schedule::Trigger::After(Duration::from_hours(1));
    schedule(agent, &hourly, "ping".into(), "ping");
}

fn helper_task_taken(agent: &Agent) -> Agent {
    let mut child = agent.fresh_child_named("helper").unwrap();
    take_task(&mut child.mailbox);
    child.emitter().certify().unwrap();
    child
}

fn post_clear(agent: &Agent) -> PostId {
    agent
        .address()
        .act(UserAction::Command(AgentCommand::Clear))
        .unwrap()
}

fn drive_clear(
    agent: &mut Agent,
    after_lend: impl FnOnce(&AgentAddress, &Body),
) -> Result<(), String> {
    use crate::agent::command::{Decision, take_front};

    let (decision, within) = {
        let Next::Command {
            mut offered,
            within,
        } = agent.mailbox.next()
        else {
            panic!("the queued clear command must be offered");
        };
        assert!(matches!(
            offered.front(),
            Some(OfferedItem::Command(_, AgentCommand::Clear))
        ));
        after_lend(offered.address(), &agent.body);
        let decision = take_front(
            &mut offered,
            &mut agent.body,
            &agent.state,
            &agent.fleet,
            &within,
        )
        .map_err(|why| why.to_string())?;
        (decision, within)
    };
    match decision {
        Some(Decision::Clear { fresh, generation }) => {
            agent.apply_clear(fresh, generation, &within)
        }
        None => Err("the clear command was refused".into()),
        Some(Decision::Close | Decision::Folder(..)) => {
            unreachable!("only the clear command was offered")
        }
    }
}

#[test]
fn clear_closes_and_joins_helpers_drops_reports_and_keeps_human_and_peer_input() {
    let mut parent = Agent::for_test("system").unwrap();
    let peer = human_child(&mut parent, Memory::Amnemon, Some("peer".into())).unwrap();
    let theirs = peer.address().say("theirs").unwrap();
    let child = helper_task_taken(&parent);
    let child_engine = identity(&child);
    for agent in [&parent, &child] {
        pin(agent, "goal");
    }
    let helper = launch_child(&parent, child, None);
    post_clear(&parent);
    let begun = std::time::Instant::now();
    drive_clear(&mut parent, |address, _| {
        address.say("human before clear").unwrap();
        post(&peer.mailbox, address, "peer before clear");
        helper.as_owner().deliver_report(Status::Stopped).unwrap();
        address.post_note();
    })
    .unwrap();
    let anew = (parent.address()).inspect(|view| view.quiesced_since() >= Some(begun));
    assert!(anew.unwrap(), "its quiescence counts from the clear");
    assert!(!helper.is_live());
    assert_eq!(child_engine.session_ended().unwrap(), Some(143));
    assert_eq!(parent.mailbox.helper("helper").unwrap(), None);
    assert!(
        parent.fleet.exarchate.name("helper").is_ok(),
        "the joined helper releases its name"
    );
    assert_eq!(peer.address().queued_posts(), [theirs]);
    let helper = parent.fleet.exarchate.emitter(helper.id());
    let closed = crate::exarchate::commits(&helper).pop().unwrap();
    let cut = crate::exarchate::commits(parent.emitter()).pop().unwrap();
    assert_eq!(
        (cut.number(), cut.bytes()),
        (closed.number(), closed.bytes())
    );
    assert!(matches!(
        closed.values().last(),
        Some(Record::Control(Control::SessionClosed))
    ));
    assert!(matches!(
        cut.values().last(),
        Some(Record::Transcript(Transcript::Cleared))
    ));
    let tree = super::resume::scan_exarchate(parent.dir());
    for emptied in [parent.id(), helper.id()] {
        assert!(tree.replay.control(emptied).pins().is_empty());
    }
    let mail = tree.replay.control(parent.id()).mail();
    let (ids, senders): (Vec<_>, Vec<_>) =
        mail.pending().map(|(id, post)| (id, &post.sender)).unzip();
    assert!(
        matches!(senders.as_slice(), [Sender::Human, Sender::Agent { from, .. }] if *from == peer.id())
    );
    assert_eq!(parent.address().queued_posts(), ids);
}

/// A worker's effects are rows at once; each ending is a post, told when it is taken up.
#[test]
fn worker_delivery_writes_effects_and_posts_endings_without_syncing() {
    use crate::card::{Card, Mark, RawBytes};
    use crate::exarchate::PostDetail;
    use ral_core::data::datum::Datum as _;
    use ral_core::fact::Read;
    use ral_core::shell::runtime::{Done, DoneEvent, Observation, Observed, WorkerId};

    let mut agent = Agent::for_test("system").unwrap();
    let since = here(&agent.fleet.exarchate);
    let before = agent.emitter().sync_count();
    let read = Observed::Read(Read {
        path: "a.rs".into(),
    });
    let read = Observation::instant(ral_core::test_helper::site(), "/work".into(), None, read);
    let done = |id| DoneEvent {
        id: WorkerId(id),
        title: "build".into(),
        elapsed_ms: 1,
        outcome: Done::Ok(()),
    };
    let card = |bytes: &[u8]| {
        let bytes = bytes.to_vec();
        Card(vec![Mark::Raw {
            bytes: RawBytes(bytes),
        }])
    };
    let bytes = |card: &Card| match card.marks() {
        [Mark::Raw { bytes }] => bytes.0.clone(),
        other => panic!("one raw mark: {other:?}"),
    };
    let host = crate::agent::engine::session_host(agent.address(), 0, &agent.fleet);
    for value in [
        Surfaced::Script(card(b"before").encode()),
        Surfaced::Done(done(1)),
        Surfaced::Observed(Box::new(read.clone())),
        Surfaced::Done(done(2)),
        Surfaced::Script(card(b"after").encode()),
    ] {
        host.deliver(&SessionScope::default(), value).unwrap();
    }
    let commits = all_commits(&agent.fleet.exarchate, Some(since));
    let rows: Vec<_> = commits.iter().flat_map(Commit::values).collect();
    assert!(
        matches!(rows.as_slice(), [
        Record::Display(ViewEvent::Card { card: first }),
        Record::Control(Control::Posted(one)),
        Record::Display(ViewEvent::Observation { value, deferred: true }),
        Record::Control(Control::Posted(two)),
        Record::Display(ViewEvent::Card { card: last }),
    ] if one.sender == Sender::Surface && two.sender == Sender::Surface
        && bytes(first) == b"before" && bytes(last) == b"after"
        && Observation::decode(value).is_ok_and(|recorded| recorded == read)),
        "{rows:?}"
    );
    assert_eq!(agent.emitter().sync_count(), before);
    assert!(
        matches!(agent.mailbox.drain().unwrap().front(), Some(OfferedItem::Input { extra: Some(PostDetail::Done(event)), .. })
        if *event == done(1))
    );
}

/// One line of a worker's, delivered to `sink`.
fn say_a_card(sink: &Arc<dyn SessionHost>) {
    let card = Surfaced::Script(card_value(vec![]));
    sink.deliver(&SessionScope::default(), card).unwrap();
}

#[test]
fn worker_delivery_is_fenced_by_clear_rebind_and_replacement() {
    #[derive(Debug)]
    enum Fence {
        Clear,
        Rebind,
        Replace,
    }

    for fence in [Fence::Clear, Fence::Rebind, Fence::Replace] {
        let mut agent = Agent::for_test("system").unwrap();
        let address = agent.address().clone();
        if matches!(fence, Fence::Clear) {
            post_clear(&agent);
        }
        let human = address.say("keep queued").unwrap();
        let queued = address.queued_posts();
        let old = crate::agent::engine::session_host(&address, agent.generation(), &agent.fleet);
        let next =
            crate::agent::engine::session_host(&address, agent.generation() + 1, &agent.fleet);
        let exarchate = agent.fleet.exarchate.clone();
        let since = here(&exarchate);
        let recorder = agent.emitter();
        let before = recorder.sync_count();

        say_a_card(&next);
        assert_eq!(
            address.queued_posts(),
            queued,
            "future generation is refused"
        );
        assert_eq!(here(&exarchate), since);
        say_a_card(&old);
        let delivery = only_commit(&exarchate, since);
        assert_eq!(delivery.agent(), agent.id());
        let line = delivery.values();
        assert!(matches!(
            line.as_slice(),
            [Record::Display(ViewEvent::Card { .. })]
        ));
        assert_eq!(recorder.sync_count(), before);
        assert_eq!(address.queued_posts(), queued, "an effect posts nothing");
        let ending = Surfaced::Done(ral_core::shell::runtime::DoneEvent {
            id: ral_core::shell::runtime::WorkerId(1),
            title: "build".into(),
            elapsed_ms: 1,
            outcome: ral_core::shell::runtime::Done::Ok(()),
        });
        old.deliver(&SessionScope::default(), ending).unwrap();
        let posted = *address.queued_posts().last().unwrap();
        assert_eq!(address.queued_posts(), [queued, vec![posted]].concat());
        // What ended in the old shell is still to be told while the conversation goes on.
        let left = match fence {
            Fence::Clear => vec![human],
            Fence::Rebind | Fence::Replace => vec![human, posted],
        };
        let stays = left.clone();
        let delivered = here(&exarchate);

        let during = address.clone();
        let old_during = old.clone();
        recorder.before_sync(move || {
            say_a_card(&old_during);
            assert_eq!(during.queued_posts(), stays, "the fence is written");
            say_a_card(&next);
            Ok(())
        });
        match fence {
            Fence::Clear => drive_clear(&mut agent, |_, _| {}).unwrap(),
            Fence::Rebind => assert_eq!(
                agent.rebind(
                    GrantStack::default(),
                    ral_core::host::cwd().unwrap(),
                    "rebound".into(),
                    crate::record::Survivors::Stop,
                    &SessionScope::default(),
                ),
                crate::host::RebindOutcome::Rebound
            ),
            Fence::Replace => {
                agent.engine().transport().disconnect(dropped());
                let within = ral_core::process::SessionScope::default();
                let successor = agent.replace_engine(&dropped(), &within);
                assert_eq!(successor, crate::agent::Successor::Here);
            }
        }
        let commits = all_commits(&exarchate, Some(delivered));
        let [cut, fresh] = commits.as_slice() else {
            panic!("{fence:?} writes its fence line, then the fresh delivery: {commits:?}");
        };
        assert_eq!([cut.agent(), fresh.agent()], [agent.id(); 2]);
        let line = cut.values();
        match (&fence, line.as_slice()) {
            (
                Fence::Clear,
                [
                    Record::Control(Control::Taken { .. }),
                    Record::Control(Control::Cleared),
                    Record::Control(Control::Withdrawn { posts }),
                    Record::Transcript(Transcript::Cleared),
                ],
            ) => assert!(posts.iter().copied().eq([posted])),
            (
                Fence::Rebind,
                [
                    Record::Control(Control::Rebound),
                    Record::Transcript(Transcript::System { .. }),
                    Record::Transcript(Transcript::Folded { from: 0 }),
                ],
            )
            | (Fence::Replace, [Record::Forensic(Forensic::EngineReplacing { .. })]) => {}
            _ => panic!("{fence:?} writes its own fence line: {line:?}"),
        }
        assert_eq!(cut.number(), delivery.number() + 2);
        let written = here(&exarchate);
        let line = fresh.values();
        assert!(matches!(
            line.as_slice(),
            [Record::Display(ViewEvent::Card { .. })]
        ));
        assert_eq!(fresh.number(), cut.number() + 1);
        assert_eq!(agent.emitter().sync_targets().last(), Some(&cut.number()));
        assert_eq!(agent.generation(), 1);
        say_a_card(&old);
        assert_eq!(agent.address().queued_posts(), left);
        assert_eq!(agent.emitter().sync_count(), before + 1);
        assert_eq!(
            here(&exarchate),
            written,
            "a stale delivery appends and syncs nothing"
        );
    }
}

/// An agent holding everything a failed `/clear` must leave alone.
struct Seeded {
    agent: Agent,
    outgoing: Arc<IdentityTransport>,
    helper: AgentAddress,
    helper_engine: Arc<IdentityTransport>,
    entries: Vec<ral_core::shell::runtime::WorkerEntry>,
    before: Vec<u8>,
    boots: u32,
}

fn seeded() -> Seeded {
    let mut agent = Agent::for_test_with(TestLaunch {
        definition: &ENGINE_DEFINITIONS[0],
        ..TestLaunch::new("system")
    })
    .unwrap();
    let result = agent.ral(
        &SessionScope::default().child(),
        r#"let keep = 1
spawn "blocker" { test-clear-block-forever }
exarch-pins `set [key: "goal", body: `text [spans: [[role: `plain, text: "keep this pin"]]]]"#,
        5,
    );
    assert!(!result.failed, "{}", result.text);
    let entries = workers(&agent);
    assert_eq!(entries.len(), 1);
    let child = helper_task_taken(&agent);
    let helper_engine = identity(&child);
    let helper = launch_child(&agent, child, None);
    hourly_ping(&agent);
    assert!(agent.body.gauges.disk(2, 1).is_some());
    assert!(nudged(&mut agent));
    let prompt = "keep history".into();
    let recorded = agent.body.log.append_user(prompt, Voice::Human);
    recorded.unwrap();
    let mut seeded = Seeded {
        outgoing: identity(&agent),
        agent,
        helper,
        helper_engine,
        entries,
        before: Vec::new(),
        boots: BOOTS.get(),
    };
    seeded.snapshot();
    seeded
}

impl Seeded {
    fn snapshot(&mut self) {
        let agent = &mut self.agent;
        agent.body.gauges.record_measure(17, 34);
        self.before = serde_json::to_vec(&agent.rendered_messages()).unwrap();
    }

    /// The failed clear left the engine, its registers and the history as seeded.
    fn assert_state_kept(&mut self) {
        let agent = &mut self.agent;
        assert!(Arc::ptr_eq(&self.outgoing, &identity(agent)));
        assert_eq!(agent.generation(), 0);
        assert_eq!(self.outgoing.session_ended().unwrap(), None);
        assert!(
            agent
                .engine()
                .read(&SessionScope::default(), |transport| transport
                    .completion_names())
                .unwrap()
                .bindings
                .iter()
                .any(|name| name == "keep")
        );
        assert!(!worker_is_cancelled(&self.entries[0].handle));
        assert_eq!(schedules(agent).len(), 1);
        assert_eq!(pins(agent), ["goal"]);
        assert_eq!(agent.body.gauges.rate().tokens(34), 17);
        assert!(agent.body.gauges.disk(2, 1).is_none());
        assert!(!nudged(agent));
        assert_eq!(
            serde_json::to_vec(&agent.rendered_messages()).unwrap(),
            self.before
        );
    }

    /// A clear refused before it commits says why once and keeps the helper too.
    fn assert_refuses_clear(&mut self, says: &str) {
        post_clear(&self.agent);
        let clear = drive_clear(&mut self.agent, |address, _| {
            address.say("keep queued").unwrap();
        });
        assert!(clear.is_err());
        let told = |row: &Forensic| {
            matches!(row, Forensic::Error { text }
                if text.contains("cannot clear") && text.contains(says))
        };
        assert_eq!(forensics(self.agent.emitter(), told), 1);
        self.assert_state_kept();
        assert_eq!(self.helper_engine.session_ended().unwrap(), None);
        assert!(self.helper.is_live() && waits(self.agent.address()));
        assert_eq!(self.agent.address().queued(), ["keep queued"]);
    }
}

#[test]
fn a_clear_with_an_unanswered_tool_call_changes_nothing() {
    let mut seeded = seeded();
    let call = genai::chat::ChatMessage::assistant(vec![ral_call("pending", "pwd")]);
    let log = &mut seeded.agent.body.log;
    log.append_assistant(call, None, None).unwrap();
    seeded.snapshot();
    seeded.assert_refuses_clear("waiting for 1 tool result");
    assert_eq!(BOOTS.get(), seeded.boots);
}

#[test]
fn clear_refuses_taken_parent_debt_without_retiring_the_shell() {
    let parent = Agent::for_test("system").unwrap();
    let mut helper = parent.fresh_child().unwrap();
    take_task(&mut helper.mailbox);
    let outgoing = identity(&helper);
    let command = post_clear(&helper);
    assert!(drive_clear(&mut helper, |_, _| {}).is_err());
    let refusal = crate::exarchate::commits(helper.emitter()).pop().unwrap();
    assert!(matches!(refusal.values().as_slice(), [
        Record::Control(Control::Taken { posts }),
        Record::Forensic(Forensic::Error { text }),
    ] if posts.iter().copied().eq([command]) && text.contains("answering a parent request")));
    assert!(owes(helper.address()));
    assert_eq!(parent.address().queued_posts(), []);
    assert_eq!(helper.generation(), 0);
    assert_eq!(outgoing.session_ended().unwrap(), None);
}

#[test]
fn a_clear_stopped_while_its_engine_boots_changes_nothing() {
    let mut agent = Agent::for_test("system").unwrap();
    let outgoing = identity(&agent);
    post_clear(&agent);
    let stopped = drive_clear(&mut agent, |address, _| {
        address.act(UserAction::Stop(None)).unwrap();
    });
    assert!(stopped.is_err());
    assert_eq!(
        agent.address().queued_posts(),
        [],
        "it is not offered again"
    );
    assert_eq!(agent.generation(), 0);
    assert_eq!(outgoing.session_ended().unwrap(), None);
}

#[cfg(unix)]
#[test]
fn a_stop_ends_a_clear_that_waits_for_the_old_engine() {
    let frozen = Arc::new(AtomicBool::new(false));
    let factory = FakeFactory::new([Guest::Freezes(Arc::clone(&frozen)), Guest::Spawns]);
    let (mut agent, _scratch) = Agent::socket_for_test(TestLaunch::new("system"), factory.clone());
    let address = agent.address().clone();
    let before = agent.generation();
    let written = || {
        let cleared = address.inspect(|view| view.generation() > before);
        cleared.unwrap().then_some(())
    };
    post_clear(&agent);
    frozen.store(true, Ordering::SeqCst);
    let stopped = std::thread::scope(|scope| {
        scope.spawn(|| {
            eventually(WAIT, written).expect("the clear is written");
            address.act(UserAction::Stop(None)).unwrap();
        });
        drive_clear(&mut agent, |_, _| {})
    });
    let why = stopped.unwrap_err();
    assert!(why.contains("before the old shell had ended"), "{why}");
    frozen.store(false, Ordering::SeqCst);
    let lost = agent.disconnect_cause().expect("the old engine is cut off");
    let successor = agent.replace_engine(&lost, &SessionScope::default());
    assert_eq!(successor, crate::agent::Successor::Here);
    assert_eq!((factory.dialled(), factory.reaped()), (3, 2));
    assert_eq!(agent.disconnect_cause(), None);
}

#[test]
fn a_clear_whose_engine_will_not_boot_changes_nothing() {
    let mut seeded = seeded();
    REFUSE_BOOT.set(true);
    seeded.assert_refuses_clear("");
    assert_eq!(BOOTS.get() - seeded.boots, 1);
}

#[test]
fn a_failed_clear_commit_keeps_the_outgoing_engine_and_ends_the_life() {
    let mut seeded = seeded();
    post_clear(&seeded.agent);
    let address = seeded.agent.address().clone();
    address.post_note();
    let queued = address.queued_posts();
    let emitter = seeded.agent.emitter().clone();
    assert!(drive_clear(&mut seeded.agent, |_, _| emitter.fail_after(1)).is_err());
    assert_eq!(
        BOOTS.get() - seeded.boots,
        1,
        "a prepared engine was booted"
    );
    seeded.assert_state_kept();
    assert!(!address.is_live());
    assert_eq!(address.queued_posts(), queued);
    let fault = seeded.agent.emitter().fault().expect("the writer failed");
    assert_eq!(seeded.agent.end(Cause::Ended), [fault.to_string()]);
    assert_eq!(seeded.outgoing.session_ended().unwrap(), Some(143));
    assert_eq!(seeded.agent.end(Cause::Ended), [] as [String; 0]);
}

#[test]
fn a_failed_clear_sync_advances_the_committed_cut_but_keeps_the_outgoing_engine() {
    let mut seeded = seeded();
    post_clear(&seeded.agent);
    let emitter = seeded.agent.emitter().clone();
    let error = drive_clear(&mut seeded.agent, |_, _| {
        emitter.before_sync(|| Err(io::Error::other("injected clear sync failure")));
    })
    .unwrap_err();
    assert!(error.contains("injected clear sync failure"), "{error}");
    assert_eq!(seeded.agent.generation(), 1);
    assert_cleared(&seeded.agent);
    assert!(Arc::ptr_eq(&seeded.outgoing, &identity(&seeded.agent)));
    assert_eq!(seeded.outgoing.session_ended().unwrap(), None);
    let agent = &seeded.agent;
    assert_eq!(agent.fleet.unjoined(Some(agent.id())).len(), 1);
    assert!(!seeded.agent.address().is_live());
    assert!(!emitter.is_synced());
    let tree = super::resume::scan_exarchate(seeded.agent.dir());
    assert!(
        !tree
            .replay
            .forest()
            .get(seeded.helper.id())
            .unwrap()
            .is_open()
    );
}

#[test]
fn clear_cancels_workers_and_ends_the_agent_when_outgoing_retirement_is_uncertified() {
    const UNCERTIFIED: &str = "ended without certified engine teardown";
    let held = HeldWorker::new("test-held");
    let builtins = held.builtins();
    let mut agent = dressed_trunk_over(
        move |runtime| runtime.install_captured_builtins(&builtins),
        |shell| shell.set_worker_drain_grace(Duration::from_millis(20)),
    );
    let _release = held.release_on_drop();
    let emitter = agent.emitter().clone();
    let outgoing = identity(&agent);
    let source = "let h = spawn \"held\" { test-held }";
    let result = agent.ral(&SessionScope::default().child(), source, 5);
    assert!(!result.failed, "{}", result.text);
    held.wait_entered();
    let [worker] = workers(&agent).try_into().expect("one worker");
    let refused = agent.clear().unwrap_err();
    assert!(refused.contains(UNCERTIFIED), "{refused}");
    agent.end_after_work(Cause::Ended);
    assert!(!agent.address().is_live());
    assert_eq!(outgoing.session_ended().unwrap(), Some(143));
    assert!(worker_is_cancelled(&worker.handle));
    let failures = agent.end(Cause::Ended);
    assert!(
        matches!(failures.as_slice(), [failure] if failure.contains(UNCERTIFIED)),
        "{failures:?}"
    );
    assert!(
        agent.end(Cause::Ended).is_empty(),
        "teardown does not retire an engine twice"
    );
    let told = |row: &Forensic| matches!(row, Forensic::TeardownFailed { failure } if *failure == failures[0]);
    assert_eq!(forensics(&emitter, told), 1);
    held.release();
    let settled = || worker.handle.sample().has_ended().then_some(());
    eventually(WAIT, settled).expect("the released worker settles");
}

#[test]
fn clear_preserves_human_input_during_preparation_and_outgoing_teardown() {
    use std::sync::{Mutex, mpsc};
    let (started, ready) = mpsc::channel();
    let (stopping, teardown) = mpsc::channel();
    let (release_old, finish_old) = mpsc::channel();
    let finish_old = Mutex::new(finish_old);
    let held: Arc<[BuiltinEntry]> = Arc::new([BuiltinEntry::new(
        Cow::Borrowed("test-held"),
        scheme_test_clear_block_forever,
        "test-only: pause during outgoing teardown.",
        BuiltinBody::Captured(Arc::new(move |_, _, shell| {
            started.send(()).unwrap();
            loop {
                if let Err(stopped) = shell.poll() {
                    stopping.send(()).unwrap();
                    let finish = finish_old.lock().unwrap().recv_timeout(WAIT);
                    finish.expect("release outgoing teardown");
                    return Err(stopped);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        })),
    )]);
    let mut session = dressed_trunk_over(
        move |runtime| runtime.install_captured_builtins(&held),
        |shell| shell.set_worker_drain_grace(WAIT + Duration::from_secs(5)),
    );
    close_exchange(&mut session, "old context", "old answer");
    let source = "let held = spawn \"held\" { test-held }";
    let result = session.ral(&SessionScope::default().child(), source, 5);
    assert!(!result.failed, "{}", result.text);
    ready.recv_timeout(WAIT).unwrap();
    let outgoing = identity(&session);
    let old_generation = session.generation();
    let (preparing, preparation) = mpsc::channel();
    let (release_boot, finish_boot) = mpsc::channel();
    dress_next_shell(move |_| {
        preparing.send(()).unwrap();
        let finish = finish_boot.recv_timeout(WAIT);
        finish.expect("release prepared boot");
    });
    let handle = session.address().clone();
    std::thread::scope(|scope| {
        let poster = scope.spawn(move || {
            preparation.recv_timeout(WAIT).unwrap();
            assert_eq!(outgoing.session_ended().unwrap(), None);
            handle.say("during boot").unwrap();
            release_boot.send(()).unwrap();
            teardown.recv_timeout(WAIT).unwrap();
            assert!(
                handle.is_live(),
                "outgoing teardown must not end the new engine's life"
            );
            let done = ral_core::shell::runtime::DoneEvent {
                id: ral_core::shell::runtime::WorkerId(1),
                title: "stale".into(),
                elapsed_ms: 1,
                outcome: ral_core::shell::runtime::Done::Ok(()),
            };
            handle.worker(old_generation).post_ending(done);
            handle.say("during teardown").unwrap();
            release_old.send(()).unwrap();
        });
        session.clear().unwrap();
        poster.join().unwrap();
    });
    assert_eq!(session.address().queued(), ["during boot\nduring teardown"]);
    assert_cleared(&session);
    let cleared = crate::exarchate::commits(session.emitter())
        .iter()
        .flat_map(Commit::values)
        .filter(|r| matches!(r, Record::Transcript(Transcript::Cleared)))
        .count();
    assert_eq!(cleared, 1);
    let mut offered = session.mailbox.drain().unwrap();
    drop(
        offered
            .take(FollowUp::Nothing, Vec::new(), None)
            .unwrap()
            .unwrap(),
    );
    assert!(offered.front().is_none(), "the old engine's post is fenced");
}

/// `/clear` reboots through the same location and recipe, so the fresh engine
/// has the runtime its predecessor had and none of what the session made.
#[test]
fn clear_resets_what_the_session_made_without_resetting_the_address() {
    let mut agent = Agent::for_test("system").unwrap();
    let handle = agent.address().clone();
    let result = agent.ral(
        &SessionScope::default().child(),
        r#"let made = 1
exarch-pins `set [key: "goal", body: `text [spans: [[role: `plain, text: "old goal"]]]]"#,
        5,
    );
    assert!(!result.failed, "{}", result.text);
    hourly_ping(&agent);
    assert!(agent.body.gauges.disk(2, 1).is_some());
    assert!(nudged(&mut agent));
    let builtins = |agent: &Agent| {
        agent
            .engine()
            .read(&SessionScope::default(), |t| t.builtin_names())
            .unwrap()
    };
    let before = builtins(&agent);

    agent.clear().unwrap();
    assert!(handle.is_live());
    assert_eq!(agent.id(), handle.id());
    assert_eq!(pins(&agent), [""; 0]);
    assert_eq!(schedules(&agent), [] as [String; 0]);
    assert!(agent.body.gauges.disk(2, 1).is_some());
    assert!(nudged(&mut agent));
    assert_eq!(builtins(&agent), before);
    #[cfg(unix)]
    assert!(before.iter().any(|name| name == "detach"));
    assert!(!scope_has(&mut agent, "made"));
}

#[cfg(unix)]
#[test]
fn clear_on_socket_reaps_outgoing_dials_replacement_and_resets_session() {
    let factory = FakeFactory::new([Guest::Spawns]);
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = false;
    launch.policy.fuel = 0;
    let (mut agent, _scratch) = Agent::socket_for_test(launch, factory.clone());
    close_exchange(&mut agent, "old", "reply");

    agent.clear().unwrap();

    assert_eq!(factory.dialled(), 2);
    assert_eq!(factory.reaped(), 1);
    assert_eq!(agent.generation(), 1);
    assert_cleared(&agent);
    let check = agent.ral(&SessionScope::default().child(), "$[1 + 1]", 5);
    assert!(
        !check.failed && check.text.contains("VALUE:\n2"),
        "{}",
        check.text
    );
}
