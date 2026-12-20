use super::*;
use crate::agent::testkit::{take_input_without_job, take_job};
use crate::bus::{
    Admission, AgentIdentity, AgentMailbox, Command, FleetBus, Input, Next, Read, Rewrite, Signal,
    Then, Unit,
};
use crate::record::{Blocks, ScheduleOrigin, View};
use crate::schedule::{ScheduleRegistry, Trigger};
use genai::chat::Binary;
use ral_core::process::SessionScope;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn cell(log: &AgentLog, control: ControlState) -> AgentMailbox {
    let home = SessionScope::default().child();
    let journal = log.seam().clone();
    journal.bind(home.clone());
    AgentMailbox::new(
        AgentIdentity {
            id: log.id(),
            name: "main".into(),
            log_dir: log.dir().clone(),
            started: Instant::now(),
            parent: None,
            fuel: 0,
            home,
            admission: Admission::Free,
            journal,
            barrier: Arc::default(),
        },
        control,
    )
}

fn live_root(tag: &str, returns: bool, selected: &Selected) -> (TestDir, AgentLog, AgentMailbox) {
    let sessions = sessions_root(tag);
    let (log, control) = AgentLog::create(
        &sessions,
        AgentId::new(0),
        crate::record::Opening {
            parent: None,
            name: "main",
            returns,
            selected,
            system: "sys",
            inherited: None,
            grants: ral_core::protocol::RecordedGrants::default(),
        },
    )
    .unwrap();
    let mailbox = cell(&log, control);
    (sessions, log, mailbox)
}

fn open_job(mailbox: &mut AgentMailbox) {
    mailbox
        .address()
        .post(Input::Wakeup {
            booking: 1,
            text: "start job".into(),
        })
        .unwrap();
    drop(take_job(mailbox, false).expect("the owner opens the job"));
    assert!(!mailbox.address().owes());
}

fn snapshot(mailbox: &AgentMailbox) -> String {
    mailbox
        .address()
        .inspect(|view| {
            format!(
                "{:?}",
                (
                    view.mail(),
                    view.schedules(),
                    view.model(),
                    view.generation()
                )
            )
        })
        .unwrap()
}

#[test]
fn live_folds_match_disk_at_input_steering_and_command_cuts() {
    let (sessions, mut log, mut mailbox) = live_root("hand-cuts", true, &Selected::for_test("m"));
    let address = mailbox.address().clone();
    let emitter = log.seam();
    let reader = emitter.reader();
    // Catch up the opening, then drive the live view only from publications.
    let [opening]: [_; 1] = commits(emitter).try_into().unwrap();
    let mut blocks = Blocks::default();
    for record in opening.records() {
        drop(blocks.step(record));
    }
    let mut cursor = Cursor::start().past(&opening);
    let (publisher, feed) = FleetBus::session();
    emitter.attach(publisher.sink(log.id()));
    let path = record_path(&log);
    let mut advance_and_check = |log: &mut AgentLog, cut: &Commit| {
        log.advance(cut);
        let (_, _, mut disk) = reader.since(Some(cursor)).unwrap();
        for signal in feed.rx().drain_pending() {
            if let Signal::Commit(id, live) = signal {
                assert_eq!(id, log.id());
                let back = disk.next().expect("a published line is on disk").unwrap();
                assert_eq!(live.records().rest.len(), back.records().rest.len());
                for (live, back) in live.records().iter().zip(back.records()) {
                    assert_eq!(live.locus(), back.locus());
                    assert_eq!(live.at_unix_ms(), back.at_unix_ms());
                    drop(blocks.step(live));
                }
                cursor = cursor.past(&live);
            }
        }
        assert!(disk.next().is_none(), "every appended line was published");
        assert_eq!(cursor, Cursor::start().past(cut));

        let (context, control) = crate::record::context::resume(&sessions, log.id()).unwrap();
        address
            .inspect(|view| {
                assert_eq!(view.mail(), control.mail());
                assert_eq!(view.schedules(), control.schedules());
                assert_eq!(view.model(), control.model());
            })
            .unwrap();
        let live = log.context();
        assert_eq!(live.log_len(), context.log_len());
        assert_eq!(live.is_ready(), context.is_ready());
        assert_eq!(live.transcript_index(), context.transcript_index());
        assert_eq!(
            serde_json::to_value(live.rendered()).unwrap(),
            serde_json::to_value(context.rendered()).unwrap()
        );
        let view = crate::record::replay::<View>(
            log.dir().open(RECORD).unwrap(),
            &path,
            Blocks::default(),
        )
        .unwrap();
        assert_eq!(
            format!("{:?}", blocks.blocks()),
            format!("{:?}", view.blocks())
        );
        assert_eq!(blocks.context_window(), view.context_window());
    };

    let mut timers = ScheduleRegistry::new();
    address
        .transact(|txn| {
            timers
                .schedule(
                    txn,
                    Trigger::After(Duration::from_hours(1)),
                    "wake".into(),
                    "later".into(),
                    ScheduleOrigin::Agent,
                    Vec::new(),
                )
                .unwrap();
            assert!(txn.narrow("m", 100_000).unwrap());
        })
        .unwrap();
    address.steer("begin".into(), None).unwrap();
    let input = address.queued_posts()[0];
    let Next::Take { mut hand, exchange } = mailbox.next(false) else {
        panic!("expected the opening input");
    };
    let (cut, _) = hand
        .take(
            Then::Job,
            vec![
                Transcript::UserPrompt {
                    turn: log.context().next_id(),
                    text: "begin".into(),
                    voice: Voice::Human,
                    preface: None,
                }
                .into(),
            ],
        )
        .unwrap()
        .unwrap();
    drop(hand);
    assert!(matches!(cut.values().as_slice(),
        [Record::Control(Control::JobOpened), Record::Control(Control::Taken { posts }), Record::Transcript(Transcript::UserPrompt { .. })]
        if posts == &NonEmpty::one(input)));
    advance_and_check(&mut log, &cut);

    log.append_assistant(assistant_with_tool("call"), None)
        .unwrap();
    complete_tool(&mut log, "call", "result");
    address.steer("adjust".into(), None).unwrap();
    let steering = address.queued_posts()[0];
    let command = address.command(Command::Read(Read::Context)).unwrap();
    let mut hand = mailbox.drain();
    let cut = hand
        .take_steering(|unit| {
            let Unit::Input(NonEmpty {
                first: (_, Input::Human { text, preface }),
                ..
            }) = unit
            else {
                panic!("expected human steering");
            };
            vec![
                Transcript::Steering {
                    text: text.clone(),
                    voice: Voice::Human,
                    preface: preface.clone(),
                }
                .into(),
            ]
        })
        .unwrap()
        .unwrap();
    assert!(matches!(cut.values().as_slice(),
        [Record::Control(Control::Taken { posts }), Record::Transcript(Transcript::Steering { .. })]
        if posts == &NonEmpty::one(steering)));
    advance_and_check(&mut log, &cut);

    let rows = log.context().context_survey().rows;
    let (cut, _) = hand
        .take(Then::Nothing, vec![Display::Context { rows }.into()])
        .unwrap()
        .unwrap();
    assert!(matches!(cut.values().as_slice(),
        [Record::Control(Control::Taken { posts }), Record::Display(Display::Context { .. })]
        if posts == &NonEmpty::one(command)));
    advance_and_check(&mut log, &cut);
    drop((hand, exchange));
}

#[test]
fn a_failed_commit_to_preserves_the_callers_cell_and_queue() {
    for bytes in [0, 17] {
        let (_sessions, log, mut mailbox) =
            live_root("failed-cell-append", false, &Selected::for_test("m"));
        open_job(&mut mailbox);
        mailbox
            .address()
            .steer("retained human".into(), None)
            .unwrap();
        mailbox
            .address()
            .post(Input::Child {
                id: AgentId::new(1),
                name: "helper".into(),
                status: crate::record::ChildStatus::Stopped,
                elapsed: Duration::ZERO,
            })
            .unwrap();
        let mut timers = ScheduleRegistry::new();
        mailbox
            .transact(|txn| {
                timers
                    .schedule(
                        txn,
                        Trigger::After(Duration::from_hours(1)),
                        "wake".into(),
                        "later".into(),
                        ScheduleOrigin::Agent,
                        Vec::new(),
                    )
                    .unwrap();
                assert!(txn.narrow("m", 100_000).unwrap());
            })
            .unwrap();
        let before = snapshot(&mailbox);
        let queued = mailbox.address().queued_posts();
        let prefix = fs::read(record_path(&log)).unwrap();
        log.seam().fail_after(bytes);

        let error = mailbox
            .transact(|txn| {
                let result = txn.clear();
                assert!(!txn.is_live());
                result
            })
            .unwrap()
            .unwrap_err();
        assert!(
            error.to_string().contains("injected record write failure"),
            "{error}"
        );
        assert!(!mailbox.address().is_live());
        assert_eq!(snapshot(&mailbox), before);
        assert_eq!(mailbox.address().queued_posts(), queued);
        assert!(
            mailbox
                .try_transact(|txn| txn.commit(
                    NonEmpty::one(Control::ModelChanged {
                        selected: Selected::for_test("other")
                    }),
                    Vec::new(),
                ))
                .is_err()
        );
        assert_eq!(snapshot(&mailbox), before);
        let failed = fs::read(record_path(&log)).unwrap();
        assert_eq!(&failed[..prefix.len()], prefix);
        assert_eq!(failed.len(), prefix.len() + bytes);
    }
}

#[test]
fn reopen_refuses_foreign_control_before_quarantining_a_torn_tail() {
    let (sessions, mut log, mailbox) =
        live_root("foreign-control-tail", false, &Selected::for_test("m"));
    complete_round(&mut log, "valid transcript", "valid answer");
    let path = record_path(&log);
    drop((mailbox, log));
    let foreign = Record::Control(Control::WindowNarrowed {
        model: "not-in-force".into(),
        context_window: 1,
    });
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(&crate::record::commit_line(&[foreign]))
        .unwrap();
    file.write_all(b"\n{\"commit\":").unwrap();
    file.flush().unwrap();
    drop(file);
    let before = fs::read(&path).unwrap();

    let error = AgentLog::reopen(
        &sessions,
        AgentId::new(0),
        &Selected::for_test("m"),
        false,
        "sys",
        1,
    )
    .err()
    .expect("foreign control is not a recoverable tail");
    let text = error.to_string();
    assert!(
        text.contains("foreign record")
            && text.contains("WindowNarrowed")
            && text.contains("not-in-force"),
        "{text}"
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(!path.with_extension("jsonl.crash").exists());
}

#[test]
fn reopen_reconciles_one_line_and_its_cell_equals_the_reopened_file() {
    let selected = Selected::for_test("m");
    let (sessions, mut log, mut mailbox) = live_root("reconcile-cell", true, &selected);
    complete_round(&mut log, "transcript", "answer");
    open_job(&mut mailbox);
    let job = mailbox
        .address()
        .inspect(|view| view.mail().job())
        .unwrap()
        .expect("the opened job is still active");
    let long = "é".repeat(90);
    mailbox
        .address()
        .steer(format!("{long}\nnot the first line"), None)
        .unwrap();
    mailbox
        .address()
        .command(Command::Rewrite(Rewrite::Clear))
        .unwrap();
    let pending = mailbox.address().queued_posts();
    let mut timers = ScheduleRegistry::new();
    mailbox
        .transact(|txn| {
            for label in ["z", "a"] {
                timers
                    .schedule(
                        txn,
                        Trigger::After(Duration::from_hours(1)),
                        "wake".into(),
                        label.into(),
                        ScheduleOrigin::Agent,
                        Vec::new(),
                    )
                    .unwrap();
            }
            assert!(txn.narrow("m", 100_000).unwrap());
            assert!(txn.mail().owes());
        })
        .unwrap();
    let rows = log.context().transcript_index();
    let before = commits(log.seam()).len();
    drop((timers, mailbox, log));

    let (log, control) =
        AgentLog::reopen(&sessions, AgentId::new(0), &selected, true, "new sys", 42).unwrap();
    let mailbox = cell(&log, control);
    assert_eq!(mailbox.address().queued(), Vec::<String>::new());
    mailbox
        .address()
        .inspect(|view| {
            assert_eq!(view.mail().pending().count(), 0);
            assert_eq!(view.mail().job(), None);
            assert!(!view.mail().owes());
            assert!(view.schedules().is_empty());
            assert_eq!(view.model().window(), Some(100_000));
        })
        .unwrap();
    assert_eq!(log.context().transcript_index(), rows);
    let lines = commits(log.seam());
    assert_eq!(
        lines.len(),
        before + 2,
        "one resume, then the changed system prompt"
    );
    let line = lines[before].values();
    assert!(matches!(line.as_slice(), [
        Record::Control(Control::SessionResumed { selected: choice, returns: true, at_unix_ms: 42 }),
        Record::Control(Control::Withdrawn { posts }),
        Record::Control(Control::JobSettled { job: settled, stopped: false }),
        Record::Control(Control::Unscheduled { label: a }),
        Record::Control(Control::Unscheduled { label: z }),
        Record::Forensic(Forensic::SystemNote { text }),
    ] if choice == &selected && posts.iter().copied().collect::<Vec<_>>() == pending
        && settled == &job && a == "a" && z == "z"
        && text == &format!("the restart withdrew 2 queued input(s) no one had read: human: {}; command: /clear", "é".repeat(80))));
    assert!(matches!(lines[before + 1].records().first.value(),
        Record::Transcript(Transcript::System { text }) if text == "new sys"));

    let (again, control) =
        AgentLog::reopen(&sessions, AgentId::new(0), &selected, true, "new sys", 43).unwrap();
    mailbox
        .address()
        .inspect(|view| {
            assert_eq!(view.mail(), control.mail());
            assert_eq!(view.schedules(), control.schedules());
            assert_eq!(view.model(), control.model());
        })
        .unwrap();
    assert_eq!(
        again.context().transcript_index(),
        log.context().transcript_index()
    );
    assert_eq!(
        serde_json::to_value(again.context().rendered()).unwrap(),
        serde_json::to_value(log.context().rendered()).unwrap()
    );
    assert_eq!(
        commits(again.seam()).len(),
        lines.len() + 1,
        "an already reconciled reopen adds only its resume"
    );
}

#[test]
fn reopen_keeps_taken_debt_but_withdraws_unread_debt() {
    for taken in [false, true] {
        let selected = Selected::for_test("m");
        let (sessions, log, mut mailbox) = live_root("returning-debt", true, &selected);
        mailbox.address().steer("work".into(), None).unwrap();
        if taken {
            assert!(matches!(
                take_input_without_job(&mut mailbox, false),
                Some(Input::Human { text, .. }) if text == "work"
            ));
        }
        assert!(mailbox.address().owes());
        drop((mailbox, log));
        let (log, control) =
            AgentLog::reopen(&sessions, AgentId::new(0), &selected, true, "sys", 1).unwrap();
        let mailbox = cell(&log, control);
        assert_eq!(mailbox.address().owes(), taken);
        assert_eq!(
            mailbox.address().queued_posts(),
            Vec::<crate::record::PostId>::new()
        );
        assert_eq!(
            records(&log)
                .iter()
                .any(|record| matches!(record, Record::Control(Control::Withdrawn { .. }))),
            !taken
        );
    }
}

#[test]
fn reopen_preserves_the_frontends_narrowed_window_until_a_switch() {
    let selected = Selected {
        context_window: Some(200_000),
        ..Selected::for_test("m")
    };
    let (sessions, log, mailbox) = live_root("reopen-window", false, &selected);
    assert!(
        mailbox
            .transact(|txn| txn.narrow("m", 100_000))
            .unwrap()
            .unwrap()
    );
    drop((mailbox, log));
    for (name, listed, expected) in [
        ("m", 300_000, 100_000),
        ("m", 80_000, 80_000),
        ("n", 400_000, 400_000),
    ] {
        let selected = Selected {
            context_window: Some(listed),
            ..Selected::for_test(name)
        };
        let (log, control) =
            AgentLog::reopen(&sessions, AgentId::new(0), &selected, false, "sys", 1).unwrap();
        let mailbox = cell(&log, control);
        mailbox
            .address()
            .inspect(|view| {
                assert_eq!(view.model().selected(), &selected);
                assert_eq!(view.model().window(), Some(expected));
            })
            .unwrap();
        let blocks = crate::record::replay::<crate::record::View>(
            log.dir().open(RECORD).unwrap(),
            &record_path(&log),
            crate::record::Blocks::default(),
        )
        .unwrap();
        assert_eq!(blocks.context_window(), Some(expected));
        if name == "n" {
            assert!(
                mailbox
                    .transact(|txn| txn.narrow("n", 50_000))
                    .unwrap()
                    .unwrap()
            );
            drop(
                mailbox
                    .try_transact(|txn| {
                        txn.commit(
                            NonEmpty::one(Control::ModelChanged {
                                selected: selected.clone(),
                            }),
                            Vec::new(),
                        )
                    })
                    .unwrap(),
            );
            assert_eq!(
                mailbox
                    .address()
                    .inspect(|view| view.model().window())
                    .unwrap(),
                Some(listed)
            );
        }
    }
}

#[test]
fn a_fork_preserves_a_noted_eviction_beside_an_empty_inherited_spawning_turn() {
    let mut parent = fresh_root();
    complete_round(&mut parent, "earlier", "done");
    parent
        .append_user("spawn".into(), None, Voice::Human, None)
        .unwrap();
    parent
        .append_assistant(assistant_with_tool("spawn"), None)
        .unwrap();
    parent
        .evict(
            span(1, 3),
            Some("keep the parent's note".into()),
            EditAuthority::Model,
        )
        .unwrap();
    let original = parent.inherited_context().turns.pop().unwrap().at;
    let mut child = mnemon(&parent, AgentId::new(1));
    let inherited = child.context().context_survey().rows;
    assert_eq!(
        (inherited[1].span, inherited[1].bytes),
        (Span::single(4), 0)
    );
    assert_eq!(
        child.context().rendered().len(),
        1,
        "read_seeds cut the unanswered spawning call to an empty prefix"
    );
    child
        .append_user("launch".repeat(1000), None, Voice::Human, None)
        .unwrap();
    let launch_bytes = child.context().context_survey().rows.last().unwrap().bytes;
    for keep in [0, 1, launch_bytes - 1] {
        assert_eq!(
            child.context().plan_forced_eviction(keep),
            None,
            "keep {keep}"
        );
        assert!(
            head_eviction(&child)
                .unwrap()
                .contains("keep the parent's note")
        );
        let linked = child
            .inherited_context()
            .turns
            .into_iter()
            .find(|turn| turn.row.id == 4)
            .unwrap()
            .at;
        assert_eq!(linked.source, original.source);
        assert_eq!(linked.loci, original.loci);
        let read = child.context().read_transcript(&[4]).unwrap();
        assert!(
            read.iter()
                .flat_map(|turn| &turn.messages)
                .flat_map(|message| &message.parts)
                .any(
                    |part| matches!(part, TranscriptPart::Program { source, .. } if source == "pwd")
                )
        );
    }
}

#[test]
fn forced_eviction_still_plans_ordinary_material_and_two_evictions() {
    let mut ordinary = fresh_root();
    complete_round(&mut ordinary, "ordinary", "answer");
    ordinary
        .append_user("launch".repeat(1000), None, Voice::Human, None)
        .unwrap();
    assert_eq!(ordinary.context().plan_forced_eviction(0), Some(span(1, 2)));

    let mut two = fresh_root();
    for text in ["one", "two", "three"] {
        complete_round(&mut two, text, text);
    }
    two.evict(span(1, 2), Some("first".into()), EditAuthority::Model)
        .unwrap();
    two.evict(span(3, 6), Some("second".into()), EditAuthority::Model)
        .unwrap();
    two.append_user("launch".repeat(1000), None, Voice::Human, None)
        .unwrap();
    assert_eq!(two.context().plan_forced_eviction(0), Some(span(1, 6)));
}

#[test]
fn imported_binary_reads_are_total_metadata_and_grep_never_reads_payloads() {
    let (sessions, mut log, mailbox) =
        live_root("binary-metadata", false, &Selected::for_test("m"));
    let padding = "=".repeat(4096);
    let fixtures = [
        ("", 0),
        ("Zg==", 1),
        ("Zm8=", 2),
        ("Zm9v", 3),
        ("Zm9vYg==", 4),
        ("=", 0),
        ("==", 0),
        ("====", 0),
        (padding.as_str(), 0),
    ];
    let mut parts = vec![ContentPart::Text(
        "needle next to malformed attachment".into(),
    )];
    parts.extend(fixtures.iter().enumerate().map(|(index, (payload, _))| {
        ContentPart::Binary(Binary::from_base64(
            "application/octet-stream",
            *payload,
            Some(format!("part-{index}")),
        ))
    }));
    parts.push(ContentPart::Binary(Binary::from_url(
        "image/png",
        "https://example.invalid/payload",
        Some("remote.png".into()),
    )));
    log.import_note(ChatMessage::user(parts)).unwrap();
    complete_round(&mut log, "next", "done");
    let check = |log: &AgentLog| {
        let read = log.context().read_transcript(&[1]).unwrap();
        let parts = &read[0].messages[0].parts;
        assert_eq!(parts.len(), fixtures.len() + 2);
        for (index, (_, expected)) in fixtures.iter().enumerate() {
            assert!(
                matches!(&parts[index + 1], TranscriptPart::Binary { content_type, name, bytes }
                if content_type == "application/octet-stream" && name == &format!("part-{index}") && bytes == expected)
            );
        }
        assert!(
            matches!(parts.last(), Some(TranscriptPart::Binary { content_type, name, bytes: 0 })
            if content_type == "image/png" && name == "remote.png")
        );
        let answer = log
            .context()
            .grep_transcript(&regex("needle"), Some(&[1]))
            .unwrap();
        assert_eq!(answer.total, 1);
        assert_eq!(answer.hits[0].text, "needle next to malformed attachment");
        assert_eq!(
            log.context()
                .grep_transcript(&regex("=|Zg|Zm|https://|part-"), Some(&[1]))
                .unwrap()
                .total,
            0
        );
    };
    check(&log);
    log.evict(Span::single(1), None, EditAuthority::Harness)
        .unwrap();
    check(&log);
    drop((mailbox, log));
    let (log, ..) = AgentLog::reopen(
        &sessions,
        AgentId::new(0),
        &Selected::for_test("m"),
        false,
        "sys",
        1,
    )
    .unwrap();
    check(&log);
}

#[test]
fn a_recorded_eviction_reopens_rewinds_and_forks_with_the_same_index() {
    let selected = Selected::for_test("m");
    let (sessions, mut log, mailbox) = live_root("eviction-lineage", false, &selected);
    for text in ["one", "two", "three"] {
        complete_round(&mut log, text, text);
    }
    let original = format!(
        "{:?}",
        log.context().read_transcript(&[1, 2, 3, 4, 5, 6]).unwrap()
    );
    log.evict(
        span(1, 2),
        Some("first answer".into()),
        EditAuthority::Model,
    )
    .unwrap();
    assert!(records(&log).iter().any(|record| matches!(record,
        Record::Transcript(Transcript::Evicted(eviction))
            if eviction.span == span(1, 2) && eviction.note.as_deref() == Some("first answer"))));
    let rows = log.context().transcript_index();
    drop((mailbox, log));
    let (mut log, ..) =
        AgentLog::reopen(&sessions, AgentId::new(0), &selected, false, "sys", 1).unwrap();
    assert_eq!(log.context().transcript_index(), rows);
    log.rewind(3).unwrap();
    let rows = log.context().transcript_index();
    assert_eq!(
        rows.iter()
            .map(|row| (row.span, row.location))
            .collect::<Vec<_>>(),
        [
            (span(1, 2), Location::Resident),
            (Span::single(1), under(1, 2)),
            (Span::single(2), under(1, 2)),
            (Span::single(3), Location::Withdrawn),
            (Span::single(4), Location::Withdrawn),
            (Span::single(5), Location::Withdrawn),
            (Span::single(6), Location::Withdrawn),
        ]
    );
    drop(log);
    let (log, ..) =
        AgentLog::reopen(&sessions, AgentId::new(0), &selected, false, "sys", 2).unwrap();
    assert_eq!(log.context().transcript_index(), rows);
    let child = mnemon(&log, AgentId::new(1));
    let inherited: Vec<_> = rows
        .into_iter()
        .map(|mut row| {
            if row.kind != ItemKind::Eviction {
                row.kind = ItemKind::Turn(TurnKind::Inherited);
            }
            row
        })
        .collect();
    assert_eq!(child.context().transcript_index(), inherited);
    assert_eq!(child.context().evictions(), log.context().evictions());
    assert_eq!(
        format!(
            "{:?}",
            child
                .context()
                .read_transcript(&[1, 2, 3, 4, 5, 6])
                .unwrap()
        ),
        original
    );
}
