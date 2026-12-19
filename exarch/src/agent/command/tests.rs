use crate::agent::{Admission, Agent, TestLaunch};
use crate::bus::{Command, Emitter, Next, Read, Rewrite};
use crate::record::{Commit, Control, Cursor, Forensic, PostId, Record, Recorded, Transcript};

use crate::agent::testkit::{self, ral_call, scripted, set_provider};
use crate::host::Host;
use crate::port::{Port, Signal};
use crate::provider::scripted::{Reply, Script};
use crate::provider::{Account, Bureau, Choice, Login, Pick, Tuning, Via};
use crate::record::{AgentId, ChildStatus};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[test]
fn commands_after_a_display_first_failure_do_not_open_or_rewrite_sessions() {
    let session = Agent::for_test("system").unwrap();
    let recorder = session.recorder();
    recorder.fail_after(3);
    recorder
        .emit(crate::record::Display::Answer {
            text: "failed display".into(),
        })
        .unwrap_err();
    let dir = session.log_dir().clone();
    let _fleet = session.fleet.clone();
    let sessions = session.fleet.launch.sessions_root.clone();
    let id = session.id();
    let handle = session.handle();
    let before = dir.read("record.jsonl").unwrap();
    let _posted = handle.command(Command::Read(Read::Hatch {
        memory: crate::record::Memory::Amnemon,
        name: Some("must-not-open".into()),
    }));
    let _posted = handle.command(Command::Rewrite(Rewrite::Clear));
    let (tx, rx) = crate::bus::channel();
    let emit = Emitter::new(tx, id);
    let _teardown = session.run(&emit);
    assert!(!handle.is_live());
    assert_eq!(dir.read("record.jsonl").unwrap(), before);
    assert!(
        !std::iter::from_fn(|| rx.try_recv().ok())
            .any(|signal| matches!(signal, crate::bus::Signal::Born(..)))
    );
    assert_eq!(
        crate::record::AgentLog::session_ids(&sessions).unwrap(),
        vec![id]
    );
}

fn line(commit: &Commit) -> Vec<&Record> {
    commit.records().iter().map(Recorded::value).collect()
}

fn take(session: &mut Agent, command: Command, emit: &Emitter) -> (PostId, u64, Vec<Commit>) {
    let handle = session.handle();
    let post = handle.command(command).unwrap();
    let recorder = session.recorder();
    let reader = recorder.reader();
    let posted = reader.since(None).unwrap().2.last().unwrap().unwrap();
    assert_eq!(PostId::of(&posted), post);
    let before = recorder.sync_count();
    let Next::Hand(mut hand) = session.mailbox.next(session.rest()) else {
        panic!("a queued command lends a hand");
    };
    assert!(
        super::take_command(
            &mut hand,
            &mut session.body,
            &session.state,
            &session.fleet,
            &handle,
            &recorder,
            emit
        )
        .unwrap()
        .is_none()
    );
    let (_, _, tail) = reader.since(Some(Cursor::start().past(&posted))).unwrap();
    (
        post,
        recorder.sync_count() - before,
        tail.collect::<Result<_, _>>().unwrap(),
    )
}

#[test]
fn resources_command_runs_at_gated_rest_once_without_opening_a_job() {
    let session = Agent::for_test_with(TestLaunch {
        admission: Admission::Gated,
        ..TestLaunch::new("system")
    })
    .unwrap();
    let post = session
        .handle()
        .command(Command::Read(Read::Resources))
        .unwrap();
    session
        .handle()
        .command(Command::Rewrite(Rewrite::Close))
        .unwrap();
    let recorder = session.recorder();
    let before = recorder.sync_count();
    let (tx, rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    assert_eq!(session.run(&emit).failures, [] as [String; 0]);
    let signals: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    let (at, taken) = signals
        .iter()
        .enumerate()
        .find_map(|(i, signal)| match signal {
            Signal::Commit(_, commit)
                if matches!(commit.records().first.value(),
            Record::Control(Control::Taken { posts }) if posts.iter().copied().eq([post])) =>
            {
                Some((i, commit))
            }
            _ => None,
        })
        .expect("the read is taken");
    assert!(taken.records().rest.is_empty());
    let cards: Vec<_> = signals
        .iter()
        .enumerate()
        .filter_map(|(i, signal)| match signal {
            Signal::Transient(_, crate::record::Transient::Resources { card }) => Some((i, card)),
            _ => None,
        })
        .collect();
    let [(published, card)] = cards.as_slice() else {
        panic!("one resource transient");
    };
    assert!(at < *published, "the command takes before publishing");
    assert_eq!(recorder.sync_count(), before);
    assert_eq!(card.marks().len(), 2);
    let crate::card::Mark::Fields { rows } = &card.marks()[1] else {
        panic!("the agent's resource matrix")
    };
    assert!(rows.iter().any(|row| row.label == "workers.running"));
    assert!(!signals.iter().any(|signal| matches!(signal, Signal::Commit(_, commit) if
        commit.records().iter().any(|record| matches!(record.value(), Record::Control(Control::JobOpened)
            | Record::Forensic(Forensic::TurnStarted { .. }))))));
}

#[test]
fn a_lost_resources_probe_is_a_note_on_the_take_line() {
    let mut session = Agent::for_test("system").unwrap();
    session
        .engine()
        .transport()
        .disconnect(ral_core::carrier::Disconnect::Closed(
            ral_core::fact::ConnectionClosed::TransportDropped,
        ));
    let (emit, _rx) = crate::bus::dummy_emitter();
    let (post, syncs, commits) = take(&mut session, Command::Read(Read::Resources), &emit);
    assert_eq!(syncs, 0);
    let [commit] = commits.as_slice() else {
        panic!("one take line: {commits:?}");
    };
    assert!(matches!(line(commit).as_slice(), [
        Record::Control(Control::Taken { posts }), Record::Forensic(Forensic::SystemNote { .. }),
    ] if posts.iter().copied().eq([post])));
}

#[test]
fn clear_and_close_take_before_their_separate_effects() {
    let session = Agent::for_test("system").unwrap();
    let _fleet = session.fleet.clone();
    let handle = session.handle();
    let clear = handle.command(Command::Rewrite(Rewrite::Clear)).unwrap();
    let close = handle.command(Command::Rewrite(Rewrite::Close)).unwrap();
    let recorder = session.recorder();
    let before = recorder.sync_count();
    let (tx, rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    assert_eq!(session.run(&emit).failures, [] as [String; 0]);
    assert_eq!(recorder.sync_count() - before, 1, "only clear's S7");
    let commits: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|signal| match signal {
            Signal::Commit(_, commit) => Some(commit),
            _ => None,
        })
        .collect();
    let [take_clear, cleared, take_close, closed, ended] = commits.as_slice() else {
        panic!("one take and one effect per command, then session end: {commits:?}");
    };
    for (take, expected) in [(take_clear, clear), (take_close, close)] {
        assert!(
            matches!(line(take).as_slice(), [Record::Control(Control::Taken { posts })]
            if posts.iter().copied().eq([expected]))
        );
    }
    assert!(matches!(
        line(cleared).as_slice(),
        [Record::Transcript(Transcript::Cleared)]
    ));
    assert!(matches!(
        line(closed).as_slice(),
        [Record::Forensic(Forensic::SessionClosed)]
    ));
    assert!(matches!(
        line(ended).as_slice(),
        [Record::Forensic(Forensic::SessionEnded)]
    ));
    let (_, through, _) = recorder.reader().since(None).unwrap();
    assert_eq!(through, cleared.number());
}

#[test]
fn rewind_past_the_last_turn_reports_the_bad_anchor() {
    let session = Agent::for_test("system").unwrap();
    let _posted = session
        .handle()
        .command(Command::Rewrite(Rewrite::Rewind(7)));
    let _posted = session.handle().command(Command::Rewrite(Rewrite::Close));
    let (tx, rx) = crate::bus::channel();
    let emit = Emitter::new(tx, session.id());
    assert_eq!(session.run(&emit).failures, [] as [String; 0]);
    let records = crate::bus::drain_records(&rx);
    assert!(records.iter().any(|record| matches!(record,
        Record::Forensic(Forensic::Error { text }) if text.contains("turn 7"))));
    assert!(!records.iter().any(|record| matches!(
        record,
        Record::Control(crate::record::Control::JobOpened)
            | Record::Forensic(Forensic::TurnStarted { .. })
    )));
}

mod rewrite;

const WAIT: Duration = Duration::from_secs(10);

fn with_minting(mut session: Agent, scripts: Vec<Script>) -> Agent {
    Arc::get_mut(&mut session.fleet)
        .expect("the unlaunched root alone owns its fleet")
        .launch
        .bureau = Arc::new(Bureau::scripted(scripts));
    session
}

fn routed_pick() -> Pick {
    Pick {
        choice: Choice {
            account: Account::built_in("openrouter"),
            model: "switched-model".into(),
            via: Some(Via::parse("deepinfra/fp8").unwrap()),
        },
        tuning: Tuning {
            temperature: Some(0.7),
            top_p: Some(0.9),
            effort: Some(genai::chat::ReasoningEffort::Medium),
        },
    }
}

fn until_record(host: &Host, id: AgentId, mut done: impl FnMut(&Record) -> bool) -> Vec<Record> {
    let deadline = Instant::now() + WAIT;
    let mut records = Vec::new();
    loop {
        let signal = host
            .feed()
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the agent publishes the expected record");
        if let Signal::Commit(agent, commit) = signal
            && agent == id
        {
            let finished = commit.records().iter().any(|record| done(record.value()));
            records.extend(
                commit
                    .into_records()
                    .into_iter()
                    .map(crate::record::Recorded::into_value),
            );
            if finished {
                return records;
            }
        }
    }
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "the agent did not reach the expected boundary"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn is_pick(selected: &crate::provider::Selected, pick: &Pick) -> bool {
    selected.model == pick.choice.model
        && selected.account == pick.choice.account.id.as_str()
        && selected.via == pick.choice.via
        && selected.tuning == pick.tuning
}
fn wait_for_pick(port: &Port, id: AgentId, pick: &Pick) {
    wait_until(|| port.row(id).is_some_and(|row| is_pick(&row.selected, pick)));
}

fn settled(record: &Record) -> bool {
    matches!(
        record,
        Record::Control(crate::record::Control::JobSettled { .. })
    )
}

#[test]
fn a_model_command_records_its_outcome_on_the_take_line_and_syncs_only_success() {
    for mint in [false, true] {
        let mut session = with_minting(
            testkit::trunk(false),
            mint.then(Script::new).into_iter().collect(),
        );
        let (tx, rx) = crate::bus::channel();
        let emit = Emitter::new(tx, session.id());
        session.couple(&emit);
        assert!(matches!(rx.try_recv().unwrap(), Signal::Synced { .. }));
        let pick = routed_pick();
        let old = session.body.client.selected().clone();
        let (post, syncs, commits) = take(&mut session, Command::Model(pick.clone()), &emit);
        let [commit] = commits.as_slice() else {
            panic!("one take line: {commits:?}");
        };
        let records = line(commit);
        let [Record::Control(Control::Taken { posts }), outcome] = records.as_slice() else {
            panic!("take and outcome: {records:?}");
        };
        assert!(posts.iter().copied().eq([post]));
        let signals: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        if mint {
            assert!(
                matches!(outcome, Record::Control(Control::ModelChanged { selected }) if is_pick(selected, &pick))
            );
            assert!(
                matches!(signals.as_slice(), [Signal::Commit(..), Signal::Synced { .. }, Signal::Commit(..), Signal::Synced { through, .. }]
                if *through == commit.number())
            );
            assert_eq!(syncs, 1, "S4");
            assert!(is_pick(session.body.client.selected(), &pick));
        } else {
            assert!(
                matches!(outcome, Record::Forensic(Forensic::Error { text }) if text.contains("could not switch"))
            );
            assert!(matches!(
                signals.as_slice(),
                [
                    Signal::Commit(..),
                    Signal::Synced { .. },
                    Signal::Commit(..)
                ]
            ));
            assert_eq!(syncs, 0);
            assert_eq!(session.body.client.selected(), &old);
        }
    }
}

#[test]
fn model_at_rest_records_its_built_selection_in_its_own_log_then_runs_on_the_published_pick() {
    let routed = routed_pick();
    let plan = Pick {
        choice: Choice {
            account: Account::login(Login::Chatgpt, "plan", "plan@example.test"),
            model: "plan-model".into(),
            via: None,
        },
        tuning: routed.tuning.clone(),
    };
    let normalized = Tuning {
        effort: plan.tuning.effort.clone(),
        ..Tuning::default()
    };
    let routed_tuning = routed.tuning.clone();
    for (requested, tuning) in [(routed, routed_tuning), (plan, normalized)] {
        let expected = Pick {
            choice: requested.choice.clone(),
            tuning,
        };
        let session = with_minting(
            testkit::trunk(false),
            vec![Script::new().then(Reply::text("minted answer"))],
        );
        let dir = session.log_dir().clone();
        let host = testkit::host(session);
        let id = host.children()[0];
        let port = host.port();
        assert!(!is_pick(&port.row(id).unwrap().selected, &expected));
        port.command(id, Command::Model(requested)).unwrap();
        let records = until_record(&host, id, |record| {
            matches!(
                record,
                Record::Control(crate::record::Control::ModelChanged { .. })
            )
        });
        assert!(records.iter().any(|record| matches!(record,
            Record::Control(crate::record::Control::ModelChanged { selected })
            if is_pick(selected, &expected) && selected.context_window.is_none()
                && selected.label == crate::provider::identity::label(&expected.choice.account, &[])
                && selected.service == expected.choice.account.service.name.as_str()
        )));
        wait_for_pick(&port, id, &expected);
        port.submit(id, "use the new provider".into(), None)
            .unwrap();
        let records = until_record(&host, id, settled);
        assert!(records.iter().any(|record| matches!(record,
            Record::Display(crate::record::Display::Answer { text }) if text == "minted answer"
        )));
        assert!(records.iter().any(|record| matches!(record,
            Record::Forensic(Forensic::TurnStarted { tuning, via, .. }) if tuning == &expected.tuning && via == &expected.choice.via
        )));
        let own_log = crate::record::read_records(&dir.path().join(crate::record::RECORD)).unwrap();
        assert_eq!(own_log.iter().filter(|record| matches!(record, Record::Control(crate::record::Control::ModelChanged { selected }) if is_pick(selected, &expected))).count(), 1);
        let switched = own_log
            .iter()
            .position(|record| {
                matches!(
                    record,
                    Record::Control(crate::record::Control::ModelChanged { .. })
                )
            })
            .unwrap();
        let job = own_log
            .iter()
            .position(|record| matches!(record, Record::Control(crate::record::Control::JobOpened)))
            .unwrap();
        assert!(switched < job, "the rest-time switch opens no exchange");
        assert_eq!(host.end(), [] as [String; 0]);
    }
}

#[test]
fn a_refused_model_build_records_an_error_and_keeps_the_provider_and_published_pick() {
    let mut session = with_minting(testkit::trunk(false), vec![]);
    set_provider(
        &mut session,
        scripted(
            "old-model",
            Script::new().then(Reply::text("old provider still runs")),
        ),
    );
    let before = session.body.client.selected().clone();
    let dir = session.log_dir().clone();
    let setup_switches = crate::record::read_records(&dir.path().join(crate::record::RECORD))
        .unwrap()
        .into_iter()
        .filter(|record| {
            matches!(
                record,
                Record::Control(crate::record::Control::ModelChanged { .. })
            )
        })
        .count();
    let host = testkit::host(session);
    let id = host.children()[0];
    let port = host.port();
    port.command(id, Command::Model(routed_pick())).unwrap();
    let records = until_record(&host, id, |record| {
        matches!(record, Record::Forensic(Forensic::Error { .. }))
    });
    assert!(records.iter().any(|record| matches!(record,
        Record::Forensic(Forensic::Error { text }) if text == "could not switch to switched-model: this scripted session has no script left to mint switched-model"
    )));
    assert_eq!(port.row(id).unwrap().selected, before);
    port.submit(id, "continue".into(), None).unwrap();
    let records = until_record(&host, id, settled);
    assert!(records.iter().any(|record| matches!(record,
        Record::Display(crate::record::Display::Answer { text }) if text == "old provider still runs"
    )));
    assert_eq!(port.row(id).unwrap().selected, before);
    let own_log = crate::record::read_records(&dir.path().join(crate::record::RECORD)).unwrap();
    assert_eq!(
        own_log
            .iter()
            .filter(|record| matches!(
                record,
                Record::Control(crate::record::Control::ModelChanged { .. })
            ))
            .count(),
        setup_switches,
        "the refused build records no additional switch"
    );
    assert_eq!(host.end(), [] as [String; 0]);
}

static MODEL_TOOL_ENTERED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static MODEL_TOOL_RELEASE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

struct ReleaseModelTool;
impl Drop for ReleaseModelTool {
    fn drop(&mut self) {
        MODEL_TOOL_RELEASE.store(true, std::sync::atomic::Ordering::Release);
    }
}

fn hold_model_tool(
    _args: &[ral_core::Value],
    _mooring: &ral_core::shell::runtime::Mooring,
    shell: &mut ral_core::Shell,
) -> ral_core::shell::runtime::Settled<ral_core::Value> {
    MODEL_TOOL_ENTERED.store(true, std::sync::atomic::Ordering::Release);
    while !MODEL_TOOL_RELEASE.load(std::sync::atomic::Ordering::Acquire) {
        shell.poll()?;
        std::thread::sleep(Duration::from_millis(2));
    }
    shell.poll()?;
    Ok(ral_core::Value::UNIT)
}

static MODEL_TOOL_BUILTINS: [ral_core::builtin::BuiltinEntry; 1] =
    [ral_core::builtin::BuiltinEntry::new(
        std::borrow::Cow::Borrowed("test-model-boundary"),
        testkit::scheme_test_clear_block_forever,
        "test-only: hold the tool boundary until released.",
        ral_core::builtin::BuiltinBody::Static(hold_model_tool),
    )];

#[test]
fn model_posted_during_a_tool_applies_to_the_next_request() {
    MODEL_TOOL_ENTERED.store(false, std::sync::atomic::Ordering::Release);
    MODEL_TOOL_RELEASE.store(false, std::sync::atomic::Ordering::Release);
    let mut session = with_minting(
        testkit::dressed_trunk(|runtime| runtime.install_builtins(&MODEL_TOOL_BUILTINS)),
        vec![Script::new().then(Reply::tool_calls(vec![ral_call(
            "new-reply",
            "exarch-agents `reply 'new attempt'",
        )]))],
    );
    let old = scripted(
        "old-model",
        Script::new()
            .then(Reply::tool_calls(vec![ral_call(
                "held",
                "test-model-boundary",
            )]))
            .then(Reply::empty()),
    );
    let old_pick = old.selected().clone();
    set_provider(&mut session, old);
    let host = testkit::host(session);
    let release = ReleaseModelTool;
    let id = host.children()[0];
    let port = host.port();
    port.submit(id, "begin on the old provider".into(), None)
        .unwrap();
    wait_until(|| MODEL_TOOL_ENTERED.load(std::sync::atomic::Ordering::Acquire));
    let new_pick = routed_pick();
    port.command(id, Command::Model(new_pick.clone())).unwrap();
    assert_eq!(port.queued(id).unwrap(), ["/model switched-model"]);
    assert_eq!(port.row(id).unwrap().selected, old_pick);
    drop(release);
    let records = until_record(&host, id, settled);
    wait_for_pick(&port, id, &new_pick);
    let turns: Vec<_> = records
        .iter()
        .filter_map(|record| match record {
            Record::Forensic(Forensic::TurnStarted { tuning, via, .. }) => Some((tuning, via)),
            _ => None,
        })
        .collect();
    assert_eq!(
        turns,
        [
            (&old_pick.tuning, &old_pick.via),
            (&new_pick.tuning, &new_pick.choice.via)
        ]
    );
    let switched = records
        .iter()
        .position(|record| {
            matches!(
                record,
                Record::Control(crate::record::Control::ModelChanged { .. })
            )
        })
        .unwrap();
    let turn_positions: Vec<_> = records
        .iter()
        .enumerate()
        .filter_map(|(i, record)| {
            matches!(record, Record::Forensic(Forensic::TurnStarted { .. })).then_some(i)
        })
        .collect();
    assert!(turn_positions[0] < switched && switched < turn_positions[1]);
    assert!(records.iter().any(|record| matches!(record,
        Record::Control(crate::record::Control::Status { status: ChildStatus::Replied(value) }) if value.as_str() == Some("new attempt")
    )));
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn switching_from_a_shared_plan_records_the_launch_cap_not_the_old_clients_cap() {
    let mut session = with_minting(
        testkit::trunk(false),
        vec![Script::new().then(Reply::text("metered answer"))],
    );
    Arc::get_mut(&mut session.fleet).unwrap().launch.max_tokens = Some(731);
    let old = Bureau::scripted([Script::new()])
        .build(
            Choice {
                account: Account::login(Login::Chatgpt, "plan", "plan@example.test"),
                model: "shared-plan".into(),
                via: None,
            },
            &Tuning::default(),
            Some(731),
        )
        .unwrap();
    assert_eq!(old.selected().max_tokens, None);
    set_provider(&mut session, old);
    let host = testkit::host(session);
    let id = host.children()[0];
    let port = host.port();
    let pick = routed_pick();
    port.command(id, Command::Model(pick.clone())).unwrap();
    let records = until_record(&host, id, |record| {
        matches!(
            record,
            Record::Control(crate::record::Control::ModelChanged { .. })
        )
    });
    wait_for_pick(&port, id, &pick);
    let selected = port.row(id).unwrap().selected;
    assert_eq!(selected.max_tokens, Some(731));
    assert!(records.iter().any(|record| matches!(record, Record::Control(crate::record::Control::ModelChanged { selected: recorded }) if recorded == &selected)));
    port.submit(id, "use the metered client".into(), None)
        .unwrap();
    assert!(until_record(&host, id, settled).iter().any(|record| matches!(record, Record::Display(crate::record::Display::Answer { text }) if text == "metered answer")));
    assert_eq!(host.end(), [] as [String; 0]);
}
