use super::*;
use crate::bus::{Command, Input, Next, Rest, Rewrite, Then, Unit};
use crate::record::{ChildStatus, Forensic, Record, Transcript};
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::carrier::Transport as _;
use ral_core::data::FOValue;
use std::borrow::Cow;
use std::time::Instant;

thread_local! {
    static REFUSE_BOOT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static BOOTS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static BOOT_ROOTS: std::cell::RefCell<Vec<SessionScope>> = const { std::cell::RefCell::new(Vec::new()) };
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
        let ceiling = crate::boot::boot_engine(session, shell)?;
        BOOT_ROOTS.with_borrow_mut(|roots| roots.push(shell.cancel_handle()));
        Ok(ceiling)
    },
    resolve_profile: crate::policy::resolve_profile,
}];

fn identity(agent: &Agent) -> Arc<ral_core::carrier::IdentityTransport> {
    Arc::clone(agent.engine().identity())
}

#[test]
fn clear_dismisses_and_joins_helpers_drops_reports_and_keeps_human_and_peer_input() {
    let mut parent = Agent::for_test("system").unwrap();
    let child = parent.fresh_child_named("helper").unwrap();
    let child_engine = identity(&child);
    let (emit, _rx) = crate::bus::dummy_emitter();
    let helper = launch_child(&mut parent, child, None, &emit);
    let peer = test_agent(&parent.fleet, TestAgentSpec::new("peer")).unwrap();
    parent
        .handle()
        .steer("human before clear".into(), None)
        .unwrap();
    parent
        .handle()
        .message(&peer, "peer before clear".into())
        .unwrap();
    parent
        .mailbox
        .address()
        .post(Input::Child {
            id: helper.id(),
            name: "helper".into(),
            status: ChildStatus::Stopped,
            elapsed: Duration::ZERO,
        })
        .unwrap();
    parent
        .mailbox
        .address()
        .post_surface(parent.generation(), None, Vec::new());
    parent.clear().unwrap();
    assert!(!helper.is_live());
    assert_eq!(child_engine.session_ended().unwrap(), Some(143));
    assert!(
        parent.fleet.registry.resolve("helper").is_none(),
        "clear joined the helper and released its name"
    );
    assert!(!parent.rest().pending);
    assert!(parent.body.nursery.named("helper").is_none());
    assert!(parent.fleet.registry.name("helper").is_ok());
    let mut hand = parent.mailbox.drain();
    assert!(matches!(
        hand.front(),
        Some(Unit::Input(posts)) if matches!(&posts.first.1, Input::Human { text, .. }
            if text == "human before clear")
    ));
    drop(hand.take(Then::Nothing, Vec::new()).unwrap().unwrap());
    assert!(matches!(
        hand.front(),
        Some(Unit::Input(posts)) if matches!(&posts.first.1, Input::Message(message)
            if message.text == "peer before clear")
    ));
    drop(hand.take(Then::Nothing, Vec::new()).unwrap().unwrap());
    assert!(hand.front().is_none());
}

#[test]
fn worker_delivery_is_fenced_by_clear_rebind_and_replacement() {
    use crate::bus::Signal;
    use crate::card::testkit::card_value;
    use crate::record::{Control, Display, PostId, Recorded};
    use ral_core::carrier::Disconnect;

    #[derive(Debug)]
    enum Fence {
        Clear,
        Rebind,
        Replace,
    }

    for fence in [Fence::Clear, Fence::Rebind, Fence::Replace] {
        let mut agent = Agent::for_test("system").unwrap();
        let address = agent.mailbox.address();
        agent.seed("keep queued".into());
        let human = address.queued_posts();
        let old = crate::shell_eval::deferred_sink(&address, agent.generation());
        let next = crate::shell_eval::deferred_sink(&address, agent.generation() + 1);
        let (tx, rx) = crate::bus::channel();
        agent.couple(&Emitter::new(tx, agent.id()));
        assert!(matches!(rx.try_recv().unwrap(), Signal::Synced { .. }));
        let recorder = agent.recorder();
        let before = recorder.sync_count();

        next.deliver(vec![card_value(vec![])]);
        assert_eq!(
            address.queued_posts(),
            human,
            "future generation is refused"
        );
        assert!(rx.try_recv().is_err());
        old.deliver(vec![card_value(vec![])]);
        let Signal::Commit(_, delivery) = rx.try_recv().unwrap() else {
            panic!("a current worker delivers one line");
        };
        let line: Vec<_> = delivery.records().iter().map(Recorded::value).collect();
        assert!(matches!(
            line.as_slice(),
            [
                Record::Control(Control::Posted(_)),
                Record::Display(Display::Card { .. }),
            ]
        ));
        assert_eq!(recorder.sync_count(), before);
        let posted = PostId::of(&delivery);
        assert_eq!(address.queued_posts(), [human[0], posted]);

        let during = address.clone();
        let old_during = old.clone();
        let human_during = human.clone();
        recorder.before_sync(move || {
            old_during.deliver(vec![card_value(vec![])]);
            assert_eq!(
                during.queued_posts(),
                human_during,
                "the fence already withdrew the old post"
            );
            next.deliver(vec![card_value(vec![])]);
            Ok(())
        });
        match fence {
            Fence::Clear => agent.clear().unwrap(),
            Fence::Rebind => assert_eq!(
                agent.rebind(
                    GrantStack::default(),
                    None,
                    Some("rebound".into()),
                    crate::host::RebindMode::DismissAll
                ),
                crate::host::RebindOutcome::Rebound
            ),
            Fence::Replace => {
                let cause = Disconnect::Closed(ral_core::fact::ConnectionClosed::TransportDropped);
                agent.engine().transport().disconnect(cause.clone());
                agent.replace_engine(cause).unwrap();
            }
        }
        let Signal::Commit(_, cut) = rx.try_recv().unwrap() else {
            panic!("{fence:?} commits its fence before syncing");
        };
        let line: Vec<_> = cut.records().iter().map(Recorded::value).collect();
        let [Record::Control(Control::Withdrawn { posts }), transition] = line.as_slice() else {
            panic!("{fence:?} withdraws the surface on its fence line: {line:?}");
        };
        assert!(posts.iter().copied().eq([posted]));
        assert!(matches!(
            (&fence, transition),
            (Fence::Clear, Record::Transcript(Transcript::Cleared))
                | (Fence::Rebind, Record::Transcript(Transcript::System { .. }))
                | (
                    Fence::Replace,
                    Record::Forensic(Forensic::EngineReplacing { .. })
                )
        ));
        assert_eq!(cut.number(), delivery.number() + 1);
        let Signal::Commit(_, fresh) = rx.try_recv().unwrap() else {
            panic!("the next generation can deliver as soon as the fence commits");
        };
        let line: Vec<_> = fresh.records().iter().map(Recorded::value).collect();
        assert!(matches!(
            line.as_slice(),
            [
                Record::Control(Control::Posted(_)),
                Record::Display(Display::Card { .. }),
            ]
        ));
        assert_eq!(fresh.number(), cut.number() + 1);
        assert!(
            matches!(rx.try_recv().unwrap(), Signal::Synced { through, .. } if through == cut.number())
        );
        assert_eq!(agent.generation(), 1);
        old.deliver(vec![card_value(vec![])]);
        assert_eq!(
            address.queued_posts(),
            [human[0], PostId::of(&fresh)],
            "the fresh post survives the swap"
        );
        assert_eq!(recorder.sync_count(), before + 1);
        assert!(
            rx.try_recv().is_err(),
            "a stale delivery appends and syncs nothing"
        );
    }
}

/// An agent holding everything a failed `/clear` must leave alone.
struct Seeded {
    agent: Agent,
    outgoing: Arc<ral_core::carrier::IdentityTransport>,
    helper: AgentHandle,
    helper_engine: Arc<ral_core::carrier::IdentityTransport>,
    entries: Vec<ral_core::shell::runtime::WorkerEntry>,
    facts: crate::agent::nudge::Facts,
    before: Vec<u8>,
    boots: u32,
}

fn seeded(pending_call: bool) -> Seeded {
    use genai::chat::{ContentPart, ToolCall};
    let mut agent = Agent::for_test_with(TestLaunch {
        definitions: &ENGINE_DEFINITIONS,
        ..TestLaunch::new("system")
    })
    .unwrap();
    let (emit, _rx) = crate::bus::dummy_emitter();
    let result = agent.ral(
        &SessionScope::default().child(),
        r#"let keep = 1
spawn "blocker" { test-clear-block-forever }
exarch-pins `set [key: "goal", body: `text [spans: [[text: "keep this pin"]]]]"#,
        5,
        &emit,
    );
    assert!(!result.failed, "{}", result.text);
    let entries = workers(&agent);
    assert_eq!(entries.len(), 1);
    let mut child = agent.fresh_child_named("helper").unwrap();
    take_task(&child.handle(), &mut child.mailbox);
    let helper_engine = identity(&child);
    let helper = launch_child(&mut agent, child, None, &emit);
    crate::agent::testkit::schedule(
        &mut agent,
        crate::schedule::Trigger::After(Duration::from_hours(1)),
        "ping".into(),
        "ping".into(),
    );
    agent.seed("keep queued".into());
    agent.body.readings.measure = Some(crate::agent::gauge::Measure { tokens: 17, at: 2 });
    assert!(agent.body.readings.gauges.disk(2, 1).is_some());
    let facts = crate::agent::nudge::Facts {
        must_reply: false,
        pinned: Some("keep".into()),
        quiet: true,
    };
    {
        let body = &mut *agent.body;
        assert!(
            body.readings
                .nudges
                .react(
                    Ok(&crate::agent::outcome::Outcome::Complete),
                    &facts,
                    &body.log
                )
                .is_some()
        );
        body.log
            .append_user("keep history".into(), None, Voice::Human, None)
            .unwrap();
        if pending_call {
            body.log
                .append_assistant(
                    ChatMessage::assistant(vec![ContentPart::ToolCall(ToolCall {
                        call_id: "pending".into(),
                        fn_name: "ral".into(),
                        fn_arguments: serde_json::json!({"command": "pwd"}),
                        thought_signatures: None,
                    })]),
                    None,
                )
                .unwrap();
        }
    }
    let before = serde_json::to_vec(&agent.rendered_messages()).unwrap();
    let outgoing = identity(&agent);
    let boots = BOOTS.get();
    Seeded {
        agent,
        outgoing,
        helper,
        helper_engine,
        entries,
        facts,
        before,
        boots,
    }
}

impl Seeded {
    /// The failed clear left the engine, its registers and the history as seeded.
    fn assert_state_kept(&mut self) {
        let agent = &mut self.agent;
        assert!(Arc::ptr_eq(&self.outgoing, &identity(agent)));
        assert_eq!(agent.generation(), 0);
        assert_eq!(self.outgoing.session_ended().unwrap(), None);
        assert!(
            agent
                .engine()
                .read(|transport| transport.completion_names())
                .unwrap()
                .bindings
                .iter()
                .any(|name| name == "keep")
        );
        assert!(!self.entries[0].handle.home.is_cancelled());
        assert_eq!(crate::agent::testkit::schedules(agent).len(), 1);
        assert_eq!(agent.body.pins.len(), 1);
        assert_eq!(
            agent.body.readings.measure.map(|m| (m.tokens, m.at)),
            Some((17, 2))
        );
        assert!(agent.body.readings.gauges.disk(2, 1).is_none());
        let body = &mut *agent.body;
        assert!(
            body.readings
                .nudges
                .react(
                    Ok(&crate::agent::outcome::Outcome::Complete),
                    &self.facts,
                    &body.log
                )
                .is_none()
        );
        assert_eq!(
            serde_json::to_vec(&agent.rendered_messages()).unwrap(),
            self.before
        );
    }

    /// The helper and the human's queued input survive.
    fn assert_helper_kept(&self) {
        assert_eq!(self.helper_engine.session_ended().unwrap(), None);
        assert!(self.helper.is_live());
        assert!(self.agent.rest().pending);
        assert_eq!(self.agent.handle().queued(), ["keep queued"]);
    }
}

#[test]
fn a_clear_with_an_unanswered_tool_call_changes_nothing() {
    let mut seeded = seeded(true);
    assert_ne!(seeded.agent.clear().unwrap_err(), "");
    assert_eq!(BOOTS.get(), seeded.boots);
    seeded.assert_state_kept();
    seeded.assert_helper_kept();
}

#[test]
fn a_clear_whose_engine_will_not_boot_changes_nothing() {
    let mut seeded = seeded(false);
    REFUSE_BOOT.set(true);
    assert_ne!(seeded.agent.clear().unwrap_err(), "");
    assert_eq!(BOOTS.get() - seeded.boots, 1);
    seeded.assert_state_kept();
    seeded.assert_helper_kept();
}

#[test]
fn a_clear_after_the_record_fails_keeps_state_without_joining_the_helper() {
    let mut seeded = seeded(false);
    let recorder = seeded.agent.recorder();
    recorder.fail_after(1);
    assert!(
        recorder
            .emit(Forensic::SystemNote {
                text: "fail".into()
            })
            .is_err()
    );
    assert_ne!(seeded.agent.clear().unwrap_err(), "");
    assert_eq!(BOOTS.get(), seeded.boots);
    seeded.assert_state_kept();
    assert!(!seeded.helper.is_live());
    assert!(seeded.agent.body.nursery.named("helper").is_some());
}

#[test]
fn failed_clear_commit_keeps_the_outgoing_engine_and_ends_the_life() {
    let mut agent = Agent::for_test_with(TestLaunch {
        definitions: &ENGINE_DEFINITIONS,
        ..TestLaunch::new("system")
    })
    .unwrap();
    let outgoing = identity(&agent);
    let boots = BOOTS.get();
    let address = agent.mailbox.address();
    address.post_surface(agent.generation(), None, Vec::new());
    let queued = address.queued_posts();
    assert_eq!(queued.len(), 1);
    agent.recorder().fail_after(1);
    assert!(agent.clear().is_err());
    assert_eq!(BOOTS.get(), boots + 1, "a prepared engine was booted");
    BOOT_ROOTS.with_borrow(|roots| {
        assert!(
            !roots[roots.len() - 2].is_cancelled(),
            "the outgoing engine is still owned"
        );
    });
    assert!(!agent.handle().is_live());
    assert!(Arc::ptr_eq(&outgoing, &identity(&agent)));
    assert_eq!(agent.generation(), 0);
    assert_eq!(address.queued_posts(), queued);
    assert_eq!(outgoing.session_ended().unwrap(), None);
    assert_eq!(agent.teardown().failures, [] as [String; 0]);
    assert_eq!(outgoing.session_ended().unwrap(), Some(143));
    assert_eq!(agent.teardown().failures, [] as [String; 0]);
}

#[test]
fn a_failed_clear_sync_advances_the_committed_cut_but_keeps_the_outgoing_engine() {
    let mut seeded = seeded(false);
    seeded
        .agent
        .recorder()
        .before_sync(|| Err(io::Error::other("injected clear sync failure")));
    let error = seeded.agent.clear().unwrap_err();
    assert!(error.contains("injected clear sync failure"), "{error}");
    assert_eq!(seeded.agent.generation(), 1);
    assert!(seeded.agent.rendered_messages().is_empty());
    assert!(Arc::ptr_eq(&seeded.outgoing, &identity(&seeded.agent)));
    assert_eq!(seeded.outgoing.session_ended().unwrap(), None);
    assert!(seeded.agent.body.nursery.named("helper").is_some());
    assert!(!seeded.agent.handle().is_live());
}

#[test]
fn a_ring_answered_after_clear_posts_no_wakeup() {
    let mut agent = Agent::for_test("system").unwrap();
    crate::agent::testkit::schedule(
        &mut agent,
        crate::schedule::Trigger::After(Duration::from_hours(1)),
        "old".into(),
        "old".into(),
    );
    agent.body.schedules.ring("old", &agent.mailbox.address());
    agent.clear().unwrap();
    let commits = |agent: &Agent| {
        let (_, _, commits) = agent
            .body
            .log
            .record_emitter()
            .reader()
            .since(None)
            .unwrap();
        commits.map(Result::unwrap).count()
    };
    let before = commits(&agent);
    agent.fire_schedules().unwrap();
    assert!(agent.mailbox.drain().front().is_none());
    assert_eq!(commits(&agent), before);
}

#[test]
fn clear_appends_to_the_one_record_and_shared_emitters_keep_publishing() {
    let mut agent = Agent::for_test("system").unwrap();
    let record = agent.log_dir().path().join(RECORD);
    let (tx, rx) = crate::bus::channel();
    agent.couple(&Emitter::new(tx, agent.id()));
    let recorder = agent.recorder();
    agent.clear().unwrap();
    assert!(!record.with_file_name("record.jsonl.0").exists());
    drop(
        recorder
            .emit(Forensic::SystemNote {
                text: "after the clear".into(),
            })
            .unwrap(),
    );
    let after = |record: &Record| matches!(record, Record::Forensic(Forensic::SystemNote { text }) if text == "after the clear");
    let records = crate::record::read_records(&record).unwrap();
    assert!(
        records
            .iter()
            .any(|record| matches!(record, Record::Transcript(Transcript::Cleared)))
    );
    assert!(records.iter().any(after));
    let published = crate::bus::drain_records(&rx);
    assert!(
        published
            .iter()
            .any(|record| matches!(record, Record::Transcript(Transcript::Cleared)))
    );
    assert!(published.iter().any(after));
}

#[test]
fn rewind_validates_the_anchor_and_rearms_nudge_edges() {
    let mut agent = Agent::for_test("system").unwrap();
    for (prompt, answer) in [
        ("one", "answer one"),
        ("two", "answer two"),
        ("three", "answer three"),
    ] {
        close_exchange(&mut agent, prompt, answer);
    }
    let facts = crate::agent::nudge::Facts {
        must_reply: false,
        pinned: Some("pin".into()),
        quiet: true,
    };
    let react = |agent: &mut Agent| {
        let body = &mut *agent.body;
        body.readings.nudges.react(
            Ok(&crate::agent::outcome::Outcome::Complete),
            &facts,
            &body.log,
        )
    };
    assert!(react(&mut agent).is_some());
    assert!(react(&mut agent).is_none());
    let (emit, rx) = crate::bus::dummy_emitter();
    agent.couple(&emit);
    let rewind = |agent: &mut Agent, anchor| {
        let handle = agent.handle();
        handle
            .command(Command::Rewrite(Rewrite::Rewind(anchor)))
            .unwrap();
        let recorder = agent.recorder();
        let Next::Hand(mut hand) = agent.mailbox.next(Rest { pending: false }) else {
            panic!("the owner takes the rewind command");
        };
        assert!(
            crate::agent::command::take_command(
                &mut hand,
                &mut agent.body,
                &agent.state,
                &agent.fleet,
                &handle,
                &recorder,
                &emit,
            )
            .unwrap()
            .is_none()
        );
    };
    rewind(&mut agent, 9);
    assert!(crate::bus::drain_records(&rx).iter().any(|record| matches!(
        record,
        Record::Forensic(Forensic::Error { text }) if text.contains("turn 9 is not recorded: the latest is 6")
    )));
    assert!(react(&mut agent).is_none());
    rewind(&mut agent, 3);
    assert_eq!(
        agent
            .body
            .log
            .context()
            .context_survey()
            .rows
            .iter()
            .map(|row| row.span.from())
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert!(react(&mut agent).is_some());
    assert!(crate::bus::drain_records(&rx).iter().any(|record| matches!(
        record,
        Record::Transcript(Transcript::Rewound { anchor: 3 })
    )));
}

#[test]
fn clear_cancels_workers_and_ends_the_agent_when_outgoing_retirement_is_uncertified() {
    let held = HeldWorker::new("test-held");
    let _release = held.release_on_drop();
    let builtins = held.builtins();
    let mut agent = dressed_trunk_over(
        move |runtime| runtime.install_captured_builtins(&builtins),
        |shell| shell.set_worker_drain_grace(Duration::from_millis(20)),
    );
    let record = agent.log_dir().path().join(RECORD);
    let _fleet = agent.fleet.clone();
    let outgoing = identity(&agent);
    let (emit, _rx) = crate::bus::dummy_emitter();
    let result = agent.ral(
        &SessionScope::default().child(),
        "let h = spawn \"held\" { test-held }",
        5,
        &emit,
    );
    assert!(!result.failed, "{}", result.text);
    let entries = workers(&agent);
    assert_eq!(entries.len(), 1);
    let err = agent
        .clear()
        .expect_err("uncertified outgoing retirement refuses /clear");
    assert!(
        err.contains("ended without certified engine teardown"),
        "{err}"
    );
    assert!(!agent.handle().is_live());
    assert_eq!(outgoing.session_ended().unwrap(), Some(143));
    assert!(entries[0].handle.home.is_cancelled());
    let failures = agent.teardown().failures;
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains("ended without certified engine teardown"));
    assert!(
        agent.teardown().failures.is_empty(),
        "teardown does not retire an engine twice"
    );
    drop(agent);
    let recorded = crate::record::read_records(&record)
        .unwrap()
        .into_iter()
        .filter_map(|record| match record {
            Record::Forensic(Forensic::TeardownFailed { failure }) => Some(failure),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        recorded, failures,
        "uncertified outgoing retirement is recorded once"
    );
    held.release();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !entries[0].handle.sample().has_ended() {
        assert!(Instant::now() < deadline, "released worker did not settle");
        std::thread::sleep(Duration::from_millis(2));
    }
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
                    finish_old
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(10))
                        .expect("release outgoing teardown");
                    return Err(stopped);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        })),
    )]);
    let mut session = dressed_trunk_over(
        move |runtime| runtime.install_captured_builtins(&held),
        |shell| shell.set_worker_drain_grace(Duration::from_secs(15)),
    );
    close_exchange(&mut session, "old context", "old answer");
    let (emit, rx) = crate::bus::dummy_emitter();
    let result = session.ral(
        &SessionScope::default().child(),
        "let held = spawn \"held\" { test-held }",
        5,
        &emit,
    );
    assert!(!result.failed, "{}", result.text);
    ready.recv_timeout(Duration::from_secs(10)).unwrap();
    session.seed("discard this old tail".into());
    let outgoing = identity(&session);
    let old_generation = session.generation();
    let (preparing, preparation) = mpsc::channel();
    let (release_boot, finish_boot) = mpsc::channel();
    let _ = dressed_over(
        |_| {},
        move |_| {
            preparing.send(()).unwrap();
            finish_boot
                .recv_timeout(Duration::from_secs(10))
                .expect("release prepared boot");
        },
    );
    let handle = session.handle();
    std::thread::scope(|scope| {
        let poster = scope.spawn(move || {
            preparation.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_eq!(outgoing.session_ended().unwrap(), None);
            assert!(handle.steer("during boot".into(), None).is_ok());
            assert!(handle.steer("another fragment".into(), None).is_ok());
            assert_eq!(
                handle.queued(),
                ["discard this old tail\nduring boot\nanother fragment"]
            );
            release_boot.send(()).unwrap();
            teardown.recv_timeout(Duration::from_secs(10)).unwrap();
            assert!(
                handle.is_live(),
                "outgoing teardown must not end the new engine's life"
            );
            handle
                .0
                .address
                .post_surface(old_generation, None, Vec::new());
            assert!(handle.steer("during teardown".into(), None).is_ok());
            release_old.send(()).unwrap();
        });
        session.clear().unwrap();
        poster.join().unwrap();
    });
    let prompt = "discard this old tail\nduring boot\nanother fragment\nduring teardown";
    assert_eq!(session.handle().queued(), [prompt]);
    assert!(session.rendered_messages().is_empty());
    assert_eq!(
        crate::bus::drain_records(&rx)
            .iter()
            .filter(|r| matches!(
                r,
                crate::record::Record::Transcript(crate::record::Transcript::Cleared)
            ))
            .count(),
        1
    );
    let mut hand = session.mailbox.drain();
    assert!(matches!(
        hand.front(),
        Some(Unit::Input(posts)) if posts.iter().all(|(_, input)| matches!(input, Input::Human { .. }))
    ));
    drop(hand.take(Then::Nothing, Vec::new()).unwrap().unwrap());
    assert!(hand.front().is_none());
}

#[test]
fn clear_resets_pins_schedules_and_readings_without_resetting_the_address() {
    let mut agent = Agent::for_test("system").unwrap();
    let handle = agent.handle();
    let (emit, _rx) = crate::bus::dummy_emitter();
    let result = agent.ral(
        &SessionScope::default().child(),
        r#"exarch-pins `set [key: "goal", body: `text [spans: [[text: "old goal"]]]]"#,
        5,
        &emit,
    );
    assert!(!result.failed, "{}", result.text);
    crate::agent::testkit::schedule(
        &mut agent,
        crate::schedule::Trigger::After(Duration::from_hours(1)),
        "ping".into(),
        "ping".into(),
    );

    agent.body.readings.measure = Some(crate::agent::gauge::Measure { tokens: 17, at: 2 });
    assert!(agent.body.readings.gauges.disk(2, 1).is_some());
    let facts = crate::agent::nudge::Facts {
        must_reply: false,
        pinned: Some("old goal".into()),
        quiet: true,
    };
    {
        let body = &mut *agent.body;
        assert!(
            body.readings
                .nudges
                .react(
                    Ok(&crate::agent::outcome::Outcome::Complete),
                    &facts,
                    &body.log
                )
                .is_some()
        );
    }
    agent.clear().unwrap();
    assert!(handle.is_live());
    assert_eq!(agent.id(), handle.id());
    assert!(agent.body.pins.is_empty());
    assert!(crate::agent::testkit::schedules(&agent).is_empty());

    assert!(agent.body.readings.measure.is_none());
    assert!(agent.body.readings.gauges.disk(2, 1).is_some());
    let body = &mut *agent.body;
    assert!(
        body.readings
            .nudges
            .react(
                Ok(&crate::agent::outcome::Outcome::Complete),
                &facts,
                &body.log
            )
            .is_some()
    );
}

#[test]
fn clear_in_one_root_leaves_another_roots_queued_report_alone() {
    let mut parent = Agent::for_test("system").unwrap();
    let mut helper = test_agent(
        &parent.fleet,
        TestAgentSpec::child("helper", &parent.handle(), parent.mailbox.home().child()),
    )
    .unwrap();
    let helper_handle = (*helper).clone();
    take_task(&helper_handle, &mut helper.mailbox);
    let mut branch =
        crate::agent::testkit::human_child(&parent, Memory::Amnemon, Some("branch".into()))
            .unwrap();
    branch.clear().unwrap();
    assert!(helper.is_live());
    helper.report(ChildStatus::Replied(FOValue::Unit)).unwrap();
    let mut hand = parent.mailbox.drain();
    assert!(matches!(
        hand.front(),
        Some(Unit::Input(posts)) if matches!(&posts.first.1,
            Input::Child { id, status: ChildStatus::Replied(FOValue::Unit), .. } if *id == helper.id())
    ));
    drop(hand.take(Then::Nothing, Vec::new()).unwrap().unwrap());
    assert!(hand.front().is_none());
}

#[cfg(unix)]
#[test]
fn clear_on_wire_reaps_outgoing_dials_replacement_and_resets_session() {
    let factory = FakeFactory::new(Guest::Spawns);
    let (mut agent, _scratch) = Agent::wire_for_test(
        TestLaunch {
            returns: false,
            fuel: 0,
            ..TestLaunch::new("system")
        },
        factory.engine().unwrap(),
        factory.clone(),
    );
    close_exchange(&mut agent, "old", "reply");

    agent.clear().unwrap();

    assert_eq!(factory.dialled(), 2);
    assert_eq!(factory.reaped(), 1);
    assert_eq!(agent.generation(), 1);
    assert!(agent.rendered_messages().is_empty());
    let (emit, _rx) = crate::bus::dummy_emitter();
    let check = agent.ral(&SessionScope::default().child(), "$[1 + 1]", 5, &emit);
    assert!(
        !check.failed && check.text.contains("VALUE:\n2"),
        "{}",
        check.text
    );
}
