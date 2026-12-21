use super::*;
use crate::bus::{Command, Input, Next, Rewrite, Then, Unit};
use crate::record::{
    Commit, Control, Display, NonEmpty, PostId, Sender, Status, Transcript, Voice,
};
use genai::chat::ChatMessage;
use ral_core::builtin::{BuiltinBody, BuiltinEntry};
use ral_core::carrier::Transport as _;
use ral_core::data::FOValue;
use ral_core::test_access::worker_is_cancelled;
use std::borrow::Cow;
use std::time::Instant;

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
    resolve_profile: crate::policy::resolve_profile,
}];

fn identity(agent: &Agent) -> Arc<ral_core::carrier::IdentityTransport> {
    Arc::clone(agent.engine().identity())
}

fn post_clear(agent: &Agent) -> PostId {
    agent
        .address()
        .command(Command::Rewrite(Rewrite::Clear))
        .unwrap()
}

fn drive_clear(
    agent: &mut Agent,
    after_lend: impl FnOnce(&AgentAddress, &Body),
) -> Result<(), String> {
    use crate::agent::command::{Decision, take_command};

    let decision = {
        let Next::Hand(mut hand) = agent
            .mailbox
            .next_with(false, |id| agent.fleet.registry.get(id))
        else {
            panic!("the queued clear command must be lent");
        };
        assert!(matches!(
            hand.front(),
            Some(Unit::Command(_, Command::Rewrite(Rewrite::Clear)))
        ));
        after_lend(hand.address(), &agent.body);
        take_command(&mut hand, &mut agent.body, &agent.state, &agent.fleet)
            .map_err(|why| why.to_string())?
    };
    match decision {
        Some(Decision::Clear { fresh, generation }) => agent.apply_clear(fresh, generation),
        None => Err("the clear command was refused".into()),
        Some(Decision::Close) => unreachable!("only the clear command was lent"),
    }
}

fn single_commit(event: crate::bus::Signal, id: AgentId) -> Commit {
    let crate::bus::Signal::Commit(slices) = event else {
        panic!("expected a single-agent commit");
    };
    assert!(slices.rest.is_empty());
    assert_eq!(slices.first.agent(), id);
    slices.first
}

#[test]
fn clear_closes_and_joins_helpers_drops_reports_and_keeps_human_and_peer_input() {
    let mut parent = Agent::for_test("system").unwrap();
    let peer = human_child(&mut parent, Memory::Amnemon, Some("peer".into())).unwrap();
    let mut child = parent.fresh_child_named("helper").unwrap();
    take_task(&mut child.mailbox);
    child.seam().sync().unwrap();
    let child_engine = identity(&child);
    let helper = launch_child(&mut parent, child, None);
    let helper_seam = parent.fleet.log.emitter(helper.id());
    post_clear(&parent);
    let generation = parent.generation();
    drive_clear(&mut parent, |address, _| {
        address.steer("human before clear".into(), None).unwrap();
        peer.address()
            .message(address, "peer before clear".into(), |posted| {
                assert!(posted);
                NonEmpty::one(
                    Forensic::SystemNote {
                        text: "peer message".into(),
                    }
                    .into(),
                )
            })
            .unwrap();
        helper.deliver_report(Status::Stopped).unwrap();
        address.post_surface(generation, None, Vec::new());
    })
    .unwrap();
    assert!(!helper.is_live());
    assert_eq!(child_engine.session_ended().unwrap(), Some(143));
    assert!(parent.body.nursery.named("helper").is_none());
    assert!(
        parent.fleet.registry.name("helper").is_ok(),
        "the joined helper releases its name"
    );
    let cut = crate::record::commits(parent.seam()).pop().unwrap();
    let closed = crate::record::commits(&helper_seam).pop().unwrap();
    assert_eq!(cut.number(), closed.number());
    assert_eq!(cut.bytes(), closed.bytes());
    assert!(matches!(
        closed.values().last(),
        Some(Record::Control(Control::SessionClosed))
    ));
    assert!(matches!(
        cut.values().last(),
        Some(Record::Transcript(Transcript::Cleared))
    ));
    let tree = super::resume::scan_run(parent.run_dir());
    let mail = tree.agents[&parent.id()].control.mail();
    let pending: Vec<_> = mail.pending().map(|(_, post)| &post.sender).collect();
    assert!(
        matches!(pending.as_slice(), [Sender::Human { .. }, Sender::Agent { from }] if *from == peer.id())
    );
    assert_eq!(
        parent.address().queued_posts(),
        mail.pending().map(|(id, _)| id).collect::<Vec<_>>()
    );
}

#[test]
fn worker_delivery_groups_visible_records_without_syncing() {
    use crate::bus::Signal;
    use crate::card::{Card, Mark, encode_card};
    use ral_core::data::datum::Datum as _;
    use ral_core::fact::Read;
    use ral_core::shell::runtime::{Done, DoneEvent, Observation, Observed, WorkerId};

    let mut agent = Agent::for_test("system").unwrap();
    let recorder = agent.seam();
    let feed = crate::agent::testkit::observe(&agent);
    let rx = feed.rx();
    assert!(
        matches!(rx.try_recv().unwrap(), Signal::Born(id, born) if id == agent.id() && born.through == 1)
    );
    let before = recorder.sync_count();
    let read = Observation::instant(
        ral_core::test_helper::site(),
        None,
        Observed::Read(Read {
            path: "a.rs".into(),
        }),
    );
    let done = DoneEvent {
        id: WorkerId(7),
        title: "build".into(),
        elapsed_ms: 1,
        outcome: Done::Ok(()),
    };
    let card = |bytes: &[u8]| {
        encode_card(&Card(vec![Mark::Raw {
            bytes: bytes.to_vec(),
        }]))
    };
    let sink = crate::agent::engine::deferred_sink(agent.mailbox.address(), 0);
    sink.deliver(vec![
        card(b"before"),
        read.clone().to_surface(),
        done.to_surface(),
        card(b"after"),
    ]);
    let line = single_commit(rx.try_recv().unwrap(), agent.id());
    let records = line.values();
    assert!(matches!(records.as_slice(), [
        Record::Control(Control::Posted(post)),
        Record::Display(Display::Card { card: first }),
        Record::Display(Display::Observation { value, deferred: true }),
        Record::Display(Display::Card { card: last }),
    ] if post.sender == Sender::Surface
        && matches!(first.0.as_slice(), [Mark::Raw { bytes }] if bytes == b"before")
        && Observation::decode(value).is_ok_and(|recorded| recorded == read)
        && matches!(last.0.as_slice(), [Mark::Raw { bytes }] if bytes == b"after")
    ));
    assert!(rx.try_recv().is_err(), "delivery only publishes this line");
    assert_eq!(recorder.sync_count(), before);
    assert!(matches!(
        agent.mailbox.drain().front(),
        Some(Unit::Input(_))
    ));
}

#[test]
fn worker_delivery_is_fenced_by_clear_rebind_and_replacement() {
    use crate::bus::Signal;
    use crate::card::testkit::card_value;
    use ral_core::carrier::Disconnect;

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
        let human = address.steer("keep queued".into(), None).unwrap();
        let queued = address.queued_posts();
        let old = crate::agent::engine::deferred_sink(&address, agent.generation());
        let next = crate::agent::engine::deferred_sink(&address, agent.generation() + 1);
        let feed = observe(&agent);
        let rx = feed.rx();
        drop(rx.drain_pending());
        let recorder = agent.seam();
        let before = recorder.sync_count();

        next.deliver(vec![card_value(vec![])]);
        assert_eq!(
            address.queued_posts(),
            queued,
            "future generation is refused"
        );
        assert!(rx.try_recv().is_err());
        old.deliver(vec![card_value(vec![])]);
        let delivery = single_commit(rx.try_recv().unwrap(), agent.id());
        let line = delivery.values();
        assert!(matches!(
            line.as_slice(),
            [
                Record::Control(Control::Posted(_)),
                Record::Display(Display::Card { .. }),
            ]
        ));
        assert_eq!(recorder.sync_count(), before);
        let posted = PostId::of(&delivery);
        assert_eq!(address.queued_posts(), [queued, vec![posted]].concat());

        let during = address.clone();
        let old_during = old.clone();
        recorder.before_sync(move || {
            old_during.deliver(vec![card_value(vec![])]);
            assert_eq!(
                during.queued_posts(),
                [human],
                "the fence already withdrew the old post"
            );
            next.deliver(vec![card_value(vec![])]);
            Ok(())
        });
        match fence {
            Fence::Clear => drive_clear(&mut agent, |_, _| {}).unwrap(),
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
                let cause = Disconnect::Lost(ral_core::fact::ConnectionFailure::Closed(
                    ral_core::fact::ConnectionClosed::TransportDropped,
                ));
                agent.engine().transport().disconnect(cause.clone());
                agent.replace_engine(cause).unwrap();
            }
        }
        let cut = single_commit(rx.try_recv().unwrap(), agent.id());
        let line = cut.values();
        let ((
            Fence::Clear,
            [
                Record::Control(Control::Taken { .. }),
                Record::Control(Control::Cleared),
                Record::Control(Control::Withdrawn { posts }),
                Record::Transcript(Transcript::Cleared),
            ],
        )
        | (
            Fence::Rebind,
            [
                Record::Control(Control::Rebound),
                Record::Control(Control::Withdrawn { posts }),
                Record::Transcript(Transcript::System { .. }),
            ],
        )
        | (
            Fence::Replace,
            [
                Record::Control(Control::Withdrawn { posts }),
                Record::Forensic(Forensic::EngineReplacing { .. }),
            ],
        )) = (&fence, line.as_slice())
        else {
            panic!("{fence:?} withdraws the surface on its fence line: {line:?}");
        };
        assert!(posts.iter().copied().eq([posted]));
        assert_eq!(cut.number(), delivery.number() + 1);
        let fresh = single_commit(rx.try_recv().unwrap(), agent.id());
        let line = fresh.values();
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
            agent.address().queued_posts(),
            [human, PostId::of(&fresh)],
            "the fresh post survives the swap"
        );
        assert_eq!(agent.seam().sync_count(), before + 1);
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
    helper: AgentAddress,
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
    let result = agent.ral(
        &SessionScope::default().child(),
        r#"let keep = 1
spawn "blocker" { test-clear-block-forever }
exarch-pins `set [key: "goal", body: `text [spans: [[text: "keep this pin"]]]]"#,
        5,
    );
    assert!(!result.failed, "{}", result.text);
    let entries = workers(&agent);
    assert_eq!(entries.len(), 1);
    let mut child = agent.fresh_child_named("helper").unwrap();
    take_task(&mut child.mailbox);
    child.seam().sync().unwrap();
    let helper_engine = identity(&child);
    let helper = launch_child(&mut agent, child, None);
    crate::agent::testkit::schedule(
        &mut agent,
        crate::schedule::Trigger::After(Duration::from_hours(1)),
        "ping".into(),
        "ping".into(),
    );
    assert!(agent.body.gauges.disk(2, 1).is_some());
    let facts = crate::agent::nudge::Facts {
        must_reply: false,
        pinned: Some("keep".into()),
        quiet: true,
    };
    {
        let body = &mut agent.body;
        assert!(
            body.nudges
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
    agent
        .body
        .gauges
        .record_measure(17, agent.body.log.context().log_len());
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
        assert!(!worker_is_cancelled(&self.entries[0].handle));
        assert_eq!(crate::agent::testkit::schedules(agent).len(), 1);
        assert_eq!(agent.body.pins.len(), 1);
        assert_eq!(agent.body.gauges.measured_input(&agent.body.log), Some(17));
        assert!(agent.body.gauges.disk(2, 1).is_none());
        let body = &mut agent.body;
        assert!(
            body.nudges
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

    fn clear(&mut self) -> Result<(), String> {
        post_clear(&self.agent);
        drive_clear(&mut self.agent, |address, _| {
            address.steer("keep queued".into(), None).unwrap();
        })
    }

    fn assert_helper_kept(&self) {
        assert_eq!(self.helper_engine.session_ended().unwrap(), None);
        assert!(self.helper.is_live());
        assert!(self.agent.owing());
        assert_eq!(self.agent.address().queued(), ["keep queued"]);
    }
}

#[test]
fn a_clear_with_an_unanswered_tool_call_changes_nothing() {
    let mut seeded = seeded(true);
    assert!(seeded.clear().is_err());
    assert_eq!(BOOTS.get(), seeded.boots);
    assert_eq!(
        forensics(seeded.agent.seam(), |row| matches!(row,
            Forensic::Error { text } if text.contains("cannot clear") && text.contains("waiting for 1 tool result")
        )),
        1
    );
    seeded.assert_state_kept();
    seeded.assert_helper_kept();
}

#[test]
fn clear_refuses_taken_parent_debt_without_retiring_the_shell() {
    let parent = Agent::for_test("system").unwrap();
    let mut helper = parent.fresh_child().unwrap();
    take_task(&mut helper.mailbox);
    let outgoing = identity(&helper);
    let command = post_clear(&helper);
    assert!(drive_clear(&mut helper, |_, _| {}).is_err());
    let refusal = crate::record::commits(helper.seam()).pop().unwrap();
    assert!(matches!(refusal.values().as_slice(), [
        Record::Control(Control::Taken { posts }),
        Record::Forensic(Forensic::Error { text }),
    ] if posts.iter().copied().eq([command]) && text.contains("answering a parent request")));
    assert!(helper.address().owes());
    assert_eq!(parent.address().queued_posts(), []);
    assert_eq!(helper.generation(), 0);
    assert_eq!(outgoing.session_ended().unwrap(), None);
}

#[test]
fn a_clear_whose_engine_will_not_boot_changes_nothing() {
    let mut seeded = seeded(false);
    REFUSE_BOOT.set(true);
    assert!(seeded.clear().is_err());
    assert_eq!(BOOTS.get() - seeded.boots, 1);
    assert_eq!(
        forensics(seeded.agent.seam(), |row| matches!(row,
            Forensic::Error { text } if text.contains("cannot clear")
        )),
        1
    );
    seeded.assert_state_kept();
    seeded.assert_helper_kept();
}

#[test]
fn a_clear_after_the_record_fails_keeps_state_without_joining_the_helper() {
    let mut seeded = seeded(false);
    let recorder = seeded.agent.seam();
    recorder.fail_after(1);
    assert!(
        recorder
            .emit(Forensic::SystemNote {
                text: "fail".into()
            })
            .is_err()
    );
    assert_ne!(seeded.agent.clear().unwrap_err(), "");
    assert_eq!(BOOTS.get(), seeded.boots, "nothing was prepared");
    seeded.assert_state_kept();
    assert!(!seeded.helper.is_live());
    assert!(seeded.agent.body.nursery.named("helper").is_some());
}

#[test]
fn a_failed_clear_commit_keeps_the_outgoing_engine_and_ends_the_life() {
    let mut seeded = seeded(false);
    post_clear(&seeded.agent);
    let address = seeded.agent.address().clone();
    address.post_surface(seeded.agent.generation(), None, Vec::new());
    let queued = address.queued_posts();
    let seam = seeded.agent.seam().clone();
    assert!(drive_clear(&mut seeded.agent, |_, _| seam.fail_after(1)).is_err());
    assert_eq!(
        BOOTS.get() - seeded.boots,
        1,
        "a prepared engine was booted"
    );
    seeded.assert_state_kept();
    assert_eq!(seeded.agent.generation(), 0);
    assert!(!seeded.agent.address().is_live());
    assert_eq!(seeded.agent.address().queued_posts(), queued);
    let fault = seeded.agent.seam().fault().expect("the writer failed");
    assert_eq!(seeded.agent.teardown().failures, [fault.to_string()]);
    assert_eq!(seeded.outgoing.session_ended().unwrap(), Some(143));
    assert_eq!(seeded.agent.teardown().failures, [] as [String; 0]);
}

#[test]
fn a_failed_clear_sync_advances_the_committed_cut_but_keeps_the_outgoing_engine() {
    let mut seeded = seeded(false);
    post_clear(&seeded.agent);
    let seam = seeded.agent.seam().clone();
    let error = drive_clear(&mut seeded.agent, |_, _| {
        seam.before_sync(|| Err(io::Error::other("injected clear sync failure")));
    })
    .unwrap_err();
    assert!(error.contains("injected clear sync failure"), "{error}");
    assert_eq!(seeded.agent.generation(), 1);
    assert!(seeded.agent.rendered_messages().is_empty());
    assert!(Arc::ptr_eq(&seeded.outgoing, &identity(&seeded.agent)));
    assert_eq!(seeded.outgoing.session_ended().unwrap(), None);
    assert!(seeded.agent.body.nursery.named("helper").is_some());
    assert!(!seeded.agent.address().is_live());
    assert!(!seam.is_synced());
    let tree = super::resume::scan_run(seeded.agent.run_dir());
    assert!(!tree.forest.get(seeded.helper.id()).unwrap().is_open());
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
    post_clear(&agent);
    drive_clear(&mut agent, |address, body| {
        body.schedules.ring("old", address);
    })
    .unwrap();
    let commits = |agent: &Agent| crate::record::commits(agent.body.log.seam()).len();
    let before = commits(&agent);
    agent.fire_schedules().unwrap();
    assert!(agent.mailbox.drain().front().is_none());
    assert_eq!(commits(&agent), before);
}

#[test]
fn clear_appends_to_the_one_record_and_shared_emitters_keep_publishing() {
    let mut agent = Agent::for_test("system").unwrap();
    let record = agent.run_dir().path().join(RECORD);
    let feed = observe(&agent);
    let rx = feed.rx();
    let recorder = agent.seam().clone();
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
    let published = crate::bus::drain_records(rx);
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
        let body = &mut agent.body;
        body.nudges.react(
            Ok(&crate::agent::outcome::Outcome::Complete),
            &facts,
            &body.log,
        )
    };
    assert!(react(&mut agent).is_some());
    assert!(react(&mut agent).is_none());
    let feed = observe(&agent);
    let rx = feed.rx();
    let rewind = |agent: &mut Agent, anchor| {
        let handle = agent.address();
        handle
            .command(Command::Rewrite(Rewrite::Rewind(anchor)))
            .unwrap();
        let Next::Hand(mut hand) = agent
            .mailbox
            .next_with(false, |id| agent.fleet.registry.get(id))
        else {
            panic!("the owner takes the rewind command");
        };
        assert!(
            crate::agent::command::take_command(
                &mut hand,
                &mut agent.body,
                &agent.state,
                &agent.fleet,
            )
            .unwrap()
            .is_none()
        );
    };
    rewind(&mut agent, 9);
    assert!(crate::bus::drain_records(rx).iter().any(|record| matches!(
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
    assert!(crate::bus::drain_records(rx).iter().any(|record| matches!(
        record,
        Record::Transcript(Transcript::Rewound { anchor: 3 })
    )));
}

#[test]
fn clear_cancels_workers_and_ends_the_agent_when_outgoing_retirement_is_uncertified() {
    let held = HeldWorker::new("test-held");
    let builtins = held.builtins();
    let mut agent = dressed_trunk_over(
        move |runtime| runtime.install_captured_builtins(&builtins),
        |shell| shell.set_worker_drain_grace(Duration::from_millis(20)),
    );
    let _release = held.release_on_drop();
    let seam = agent.seam().clone();
    let outgoing = identity(&agent);
    let result = agent.ral(
        &SessionScope::default().child(),
        "let h = spawn \"held\" { test-held }",
        5,
    );
    assert!(!result.failed, "{}", result.text);
    let entries = workers(&agent);
    assert_eq!(entries.len(), 1);
    held.wait_entered();
    let err = agent
        .clear()
        .expect_err("uncertified outgoing retirement refuses /clear");
    assert!(
        err.contains("ended without certified engine teardown"),
        "{err}"
    );
    agent.end_after_work(Cause::Ended);
    assert!(!agent.address().is_live());
    assert_eq!(outgoing.session_ended().unwrap(), Some(143));
    assert!(worker_is_cancelled(&entries[0].handle));
    let failures = agent.teardown().failures;
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains("ended without certified engine teardown"));
    assert!(
        agent.teardown().failures.is_empty(),
        "teardown does not retire an engine twice"
    );
    let commits = crate::record::commits(&seam);
    let recorded = commits
        .iter()
        .flat_map(|commit| commit.records().iter())
        .filter_map(|row| match row.value() {
            Record::Forensic(Forensic::TeardownFailed { failure }) => Some(failure),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        recorded,
        failures.iter().collect::<Vec<_>>(),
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
    let feed = observe(&session);
    let rx = feed.rx();
    let result = session.ral(
        &SessionScope::default().child(),
        "let held = spawn \"held\" { test-held }",
        5,
    );
    assert!(!result.failed, "{}", result.text);
    ready.recv_timeout(Duration::from_secs(10)).unwrap();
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
    let handle = session.address().clone();
    std::thread::scope(|scope| {
        let poster = scope.spawn(move || {
            preparation.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_eq!(outgoing.session_ended().unwrap(), None);
            assert!(handle.steer("during boot".into(), None).is_ok());
            assert!(handle.steer("another fragment".into(), None).is_ok());
            assert_eq!(handle.queued(), ["during boot\nanother fragment"]);
            release_boot.send(()).unwrap();
            teardown.recv_timeout(Duration::from_secs(10)).unwrap();
            assert!(
                handle.is_live(),
                "outgoing teardown must not end the new engine's life"
            );
            handle.post_surface(old_generation, None, Vec::new());
            assert!(handle.steer("during teardown".into(), None).is_ok());
            release_old.send(()).unwrap();
        });
        session.clear().unwrap();
        poster.join().unwrap();
    });
    let prompt = "during boot\nanother fragment\nduring teardown";
    assert_eq!(session.address().queued(), [prompt]);
    assert!(session.rendered_messages().is_empty());
    assert_eq!(
        crate::bus::drain_records(rx)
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
fn clear_resets_pins_schedules_and_gauges_without_resetting_the_address() {
    let mut agent = Agent::for_test("system").unwrap();
    let handle = agent.address().clone();
    let result = agent.ral(
        &SessionScope::default().child(),
        r#"exarch-pins `set [key: "goal", body: `text [spans: [[text: "old goal"]]]]"#,
        5,
    );
    assert!(!result.failed, "{}", result.text);
    crate::agent::testkit::schedule(
        &mut agent,
        crate::schedule::Trigger::After(Duration::from_hours(1)),
        "ping".into(),
        "ping".into(),
    );

    agent
        .body
        .gauges
        .record_measure(17, agent.body.log.context().log_len());
    assert_eq!(agent.body.gauges.measured_input(&agent.body.log), Some(17));
    assert!(agent.body.gauges.disk(2, 1).is_some());
    let facts = crate::agent::nudge::Facts {
        must_reply: false,
        pinned: Some("old goal".into()),
        quiet: true,
    };
    {
        let body = &mut agent.body;
        assert!(
            body.nudges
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

    assert_eq!(agent.body.gauges.measured_input(&agent.body.log), None);
    assert!(agent.body.gauges.disk(2, 1).is_some());
    let body = &mut agent.body;
    assert!(
        body.nudges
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
    let mut branch = human_child(&mut parent, Memory::Mnemon, Some("branch".into())).unwrap();
    let mut helper = parent.fresh_child_named("helper").unwrap();
    take_task(&mut helper.mailbox);
    helper
        .address()
        .deliver_report(Status::Replied(FOValue::Unit))
        .unwrap();
    let payment = crate::record::commits(helper.seam()).pop().unwrap();
    let notice = crate::record::commits(parent.seam()).pop().unwrap();
    assert_eq!(payment.number(), notice.number());
    assert_eq!(payment.bytes(), notice.bytes());
    branch.clear().unwrap();
    assert!(helper.address().is_live());
    assert_eq!(parent.address().queued_posts(), [PostId::of(&notice)]);
    assert!(matches!(drain_one(&mut parent.mailbox),
        Input::Child { id, status: Status::Replied(FOValue::Unit), .. } if id == helper.id()
    ));
}

#[cfg(unix)]
#[test]
fn clear_on_wire_reaps_outgoing_dials_replacement_and_resets_session() {
    let factory = FakeFactory::new(Guest::Spawns);
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = false;
    launch.policy.fuel = 0;
    let (mut agent, _scratch) =
        Agent::wire_for_test(launch, factory.engine().unwrap(), factory.clone());
    close_exchange(&mut agent, "old", "reply");

    agent.clear().unwrap();

    assert_eq!(factory.dialled(), 2);
    assert_eq!(factory.reaped(), 1);
    assert_eq!(agent.generation(), 1);
    assert!(agent.rendered_messages().is_empty());
    let check = agent.ral(&SessionScope::default().child(), "$[1 + 1]", 5);
    assert!(
        !check.failed && check.text.contains("VALUE:\n2"),
        "{}",
        check.text
    );
}
