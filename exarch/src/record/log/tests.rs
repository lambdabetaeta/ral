use super::*;
use crate::record::recover::{Outcome, Recovery, ResumeOptions, Unwritten, admit, plan, scan};
use crate::record::{
    Birth, BirthKind, Control, Decision, Display, End, Forensic, Lineage, LocalControl, LocalPost,
    LocalRow, LocalSender, LocalTranscript, Presentation, Schedule, ScheduleOrigin, SeedKind,
    Selected, SpanRow, Started, Status, Verb,
};
use genai::chat::ChatMessage;
use ral_core::protocol::RecordedGrants;
use ral_core::test_helper::deep::{DEPTH, deep_list, on_a_small_stack};

fn local(agent: AgentId, row: LocalRow) -> Line {
    Line::Local {
        agent,
        rows: NonEmpty::one(row),
    }
}

fn row(text: &str) -> Line {
    local(
        AgentId::new(0),
        LocalRow::Authored(LocalTranscript::System { text: text.into() }.into()),
    )
}

fn encoded(at: u64, line: &Line) -> Vec<u8> {
    let (_, mut bytes) = seal(at, line).unwrap();
    bytes.push(b'\n');
    bytes
}

fn only(line: &PhysicalLine) -> Recorded<Record> {
    let mut records = line.records();
    assert_eq!(records.len(), 1);
    records.remove(0)
}

#[test]
fn projection_keeps_first_appearance_global_loci_and_the_previous_touch() {
    let root = AgentId::new(0);
    let child = AgentId::new(4);
    let one = encoded(29, &row("root"));
    let two = encoded(
        11,
        &Line::Decision(Decision::Message {
            actor: child,
            target: root,
            text: "second".into(),
            rows: vec![
                Presentation::Forensic(Forensic::SystemNote {
                    text: "first".into(),
                }),
                Presentation::Forensic(Forensic::SystemNote {
                    text: "third".into(),
                }),
            ],
        }),
    );
    let bytes = [one.clone(), two].concat();
    let mut lines = read_lines(
        io::Cursor::new(&bytes),
        Path::new(RECORD),
        Cursor::start(),
        bytes.len() as u64,
    )
    .unwrap();
    let first = lines.next().unwrap().unwrap();
    assert_eq!(
        first.cursor(),
        Cursor {
            commit: 1,
            end: one.len() as u64
        }
    );
    let mut forest = Forest::default();
    forest.install(BTreeMap::from([(
        root,
        super::super::forest::Node {
            lineage: Lineage::Found { resumable: true },
            root,
            birth: 1,
            last: 1,
            last_slice: 1,
            epoch: 1,
            end: End::Open,
        },
    )]));
    let second = lines.next().unwrap().unwrap();
    let end = second.cursor().end;
    let mut records = second.records();
    records.swap(1, 2);
    let slices = slices(records, &mut forest);
    assert_eq!((slices[0].agent(), slices[0].prev()), (child, 0));
    assert_eq!((slices[1].agent(), slices[1].prev()), (root, 1));
    assert_eq!(slices[0].records().rest[0].locus().seq(), Seq::new(2, 1));
    assert_eq!(slices[1].records().first.locus().seq(), Seq::new(2, 2));
    assert_eq!(slices[0].bytes(), one.len() as u64..end);
    assert_eq!(slices[0].at_unix_ms(), 11);
    assert!(lines.next().is_none());
}

#[test]
fn a_deep_reply_round_trips_through_a_physical_line() {
    on_a_small_stack(|| {
        let reply = deep_list(DEPTH);
        let bytes = encoded(
            10,
            &Line::Decision(Decision::Pay {
                agent: AgentId::new(2),
                status: Status::Replied(reply.clone()),
                report: None,
            }),
        );
        let line =
            PhysicalLine::parse(5, 0..bytes.len() as u64, bytes.strip_suffix(b"\n").unwrap())
                .unwrap();
        let record = only(&line);
        assert!(
            matches!(record.value(), Record::Control(Control::Status { status: Status::Replied(back) }) if back == &reply)
        );
        assert_eq!(record.agent(), AgentId::new(2));
    });
}

#[test]
fn a_large_observation_round_trips_in_compact_wire_form() {
    use ral_core::data::datum::Datum as _;
    use ral_core::fact::{AuditIo, Command, CommandOrigin, Observation, Observed};

    let bytes: Vec<u8> = (0..=255).cycle().take(1024 * 1024).collect();
    let observation = Observation::instant(
        ral_core::test_helper::site(),
        None,
        Observed::Command(Command::new(
            "producer",
            [],
            0,
            CommandOrigin::External,
            AuditIo {
                stdout: ral_core::Retained {
                    total: 2 * bytes.len() as u64,
                    bytes,
                },
                ..AuditIo::default()
            },
            None,
        )),
    );
    let bytes = encoded(
        0,
        &local(
            AgentId::new(0),
            LocalRow::Authored(
                Presentation::Display(Display::Observation {
                    value: observation.clone().encode(),
                    deferred: false,
                })
                .into(),
            ),
        ),
    );
    assert!(bytes.len() < 1_400_000);
    let line =
        PhysicalLine::parse(1, 0..bytes.len() as u64, bytes.strip_suffix(b"\n").unwrap()).unwrap();
    let record = only(&line);
    let Record::Display(Display::Observation {
        value,
        deferred: false,
    }) = record.value()
    else {
        panic!("expected the recorded observation");
    };
    assert_eq!(Observation::decode(value).unwrap(), observation);
}

#[test]
fn the_seal_covers_original_body_bytes_not_a_reencoding() {
    let body = br#"{ "line" : {"kind":"local","agent":0,"rows":[{"forensic":{"error":{"text":"\u0062ravo"}}}]} , "at_unix_ms" : 18446744073709551615 }"#;
    let bytes = raw::sealed_fixture(body);
    let sealed = unseal(&bytes).unwrap();
    assert_eq!(sealed.body().source(), body);
    assert_eq!(sealed.sum, Sum::of(body));
    let line = PhysicalLine::decode(&sealed, 1, 0..bytes.len() as u64).unwrap();
    let key = only(&line);
    let (normalized, _) = seal(line.at_unix_ms(), line.line()).unwrap();
    assert_ne!(key.locus().sum(), normalized);
    assert!(matches!(key.value(), Record::Forensic(Forensic::Error { text }) if text == "bravo"));
}

#[test]
fn syntax_envelope_sum_and_records_refuse_in_that_order() {
    let fault = |bytes: &[u8]| PhysicalLine::parse(1, 0..0, bytes).unwrap_err();
    assert!(matches!(
        fault(br#"{"sum":false,"commit":[}"#),
        Unsealed::Syntax(_)
    ));
    assert!(matches!(
        fault(br#"{"sum":"wrong","commit":false,"extra":0}"#),
        Unsealed::Shape(_)
    ));
    assert!(matches!(
        fault(br#"{"sum":false,"commit":false}"#),
        Unsealed::Shape(_)
    ));
    assert!(matches!(
        fault(br#"{"sum":"wrong","commit":false}"#),
        Unsealed::Sum { .. }
    ));
    assert!(matches!(
        fault(&raw::sealed_fixture(b"false")),
        Unsealed::Records(_)
    ));
    assert!(matches!(
        fault(&raw::sealed_fixture(
            br#"{"at_unix_ms":0,"line":{"kind":"local","agent":0,"rows":[]}}"#
        )),
        Unsealed::Records(_)
    ));
    assert!(matches!(
        fault(&raw::sealed_fixture(
            br#"{"at_unix_ms":0,"line":{"kind":"local","agent":0,"rows":["job_opened"]}}"#
        )),
        Unsealed::Records(_)
    ));
}

#[test]
fn only_a_fragment_at_the_measured_end_can_be_a_short_read_tear() {
    let one = encoded(0, &row("root"));
    let mut bytes = one.clone();
    bytes.extend_from_slice(br#"{"sum":"partial"#);
    for (extra, tear) in [(0, true), (1, false)] {
        let mut scan = read_lines(
            io::Cursor::new(&bytes),
            Path::new(RECORD),
            Cursor::start(),
            bytes.len() as u64 + extra,
        )
        .unwrap();
        assert!(scan.next().unwrap().is_ok());
        let refusal = scan.next().unwrap().unwrap_err();
        assert_eq!(refusal.is_tear(), tear);
        assert_eq!(refusal.bytes, one.len() as u64..bytes.len() as u64);
        assert!(scan.next().is_none());
    }
}

#[test]
fn locus_reading_checks_the_global_slot_agent_kind_and_both_seals() {
    let dir = OwnDir::for_test("locus-agents").unwrap();
    let path = dir.path().join(RECORD);
    let root = AgentId::new(0);
    let helper = AgentId::new(1);
    let bytes = encoded(
        0,
        &Line::Decision(Decision::Birth(Birth {
            child: helper,
            actor: root,
            started: Started {
                name: "helper".into(),
                selected: Selected::for_test("model"),
                grants: RecordedGrants::default(),
            },
            kind: BirthKind::Helper {
                task: "task".into(),
                inherited: None,
            },
            system: "helper".into(),
            rows: vec![Presentation::Forensic(Forensic::Cancelled)],
        })),
    );
    let line =
        PhysicalLine::parse(1, 0..bytes.len() as u64, bytes.strip_suffix(b"\n").unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    let mut reader = LocusReader::new(File::open(&path).unwrap());
    let records = line.records();
    let [forensic, _, _, child] = records.as_slice() else {
        panic!("line fixture");
    };
    assert_eq!(
        reader.record(helper, child.locus()).unwrap().locus(),
        child.locus()
    );
    assert!(matches!(
        reader.record(root, child.locus()),
        Err(RecordReadFailure::LocusAgentMismatch { .. })
    ));
    assert!(matches!(
        reader.record(root, forensic.locus()),
        Err(RecordReadFailure::NonTranscriptRecord)
    ));
    let bad_index = Locus {
        seq: Seq::new(1, 9),
        ..child.locus().clone()
    };
    assert!(matches!(
        reader.record(helper, &bad_index),
        Err(RecordReadFailure::MissingLocusRecord { .. })
    ));
    let stale = Locus {
        sum: Sum::of(b"different"),
        ..child.locus().clone()
    };
    assert!(matches!(
        reader.record(helper, &stale),
        Err(RecordReadFailure::LocusSealMismatch(_))
    ));
}

#[test]
fn a_locus_cannot_report_a_body_refusal_for_another_seal() {
    let dir = OwnDir::for_test("locus-foreign").unwrap();
    let path = dir.path().join(RECORD);
    let mut bytes =
        raw::sealed_fixture(br#"{"at_unix_ms":0,"line":{"kind":"local","agent":0,"rows":[]}}"#);
    let sum = unseal(&bytes).unwrap().sum;
    bytes.push(b'\n');
    let locus = Locus {
        seq: Seq::new(1, 0),
        bytes: 0..bytes.len() as u64,
        sum,
    };
    std::fs::write(&path, bytes).unwrap();
    let mut reader = LocusReader::new(File::open(&path).unwrap());
    let root = AgentId::new(0);
    assert!(matches!(
        reader.record(root, &locus),
        Err(RecordReadFailure::Line {
            cause: RecordLineFailure::InvalidRecords(_),
            ..
        })
    ));
    let stale = Locus {
        sum: Sum::of(b"different"),
        ..locus
    };
    assert!(matches!(
        reader.record(root, &stale),
        Err(RecordReadFailure::LocusSealMismatch(_))
    ));
}

fn found_in(dir: &OwnDir) {
    let mut draft = Draft::founding(dir, 1);
    let _ = draft
        .push(Line::Decision(Decision::Found {
            started: Started {
                name: "main".into(),
                selected: Selected::for_test("model"),
                grants: RecordedGrants::default(),
            },
            system: String::new(),
            resumable: true,
        }))
        .unwrap();
    drop(draft.publish(dir).unwrap());
}

/// A resume of [`found_in`]'s run with a prompt, planned and not committed.
fn planned(dir: &OwnDir) -> Recovery {
    let mut tree = scan(dir.open_update(RECORD).unwrap(), dir).unwrap();
    let options = ResumeOptions {
        now: 2,
        headless: false,
        seed: Some((SeedKind::Prompt, "go on".into())),
        resume_on_reset: true,
    };
    let admitted = admit(&mut tree, &options, |_, _| Ok(())).unwrap();
    let ready = Outcome::Ready {
        selected: Box::new(Selected::for_test("model")),
        system: String::new(),
        due: Vec::new(),
    };
    plan(
        tree,
        admitted,
        &options,
        &BTreeMap::from([(AgentId::new(0), ready)]),
    )
    .unwrap()
}

#[test]
fn a_short_write_is_uncertain_and_an_unopened_batch_is_not_staged() {
    let dir = OwnDir::for_test("short-batch").unwrap();
    found_in(&dir);
    let founded = dir.read(RECORD).unwrap();
    let mut short = planned(&dir);
    short.fail_after(5);
    assert!(matches!(short.commit(&dir), Err(Unwritten::Uncertain(_))));
    let torn = dir.read(RECORD).unwrap();
    assert_eq!(torn.len(), founded.len() + 5);
    assert_eq!(&torn[..founded.len()], founded);
    drop(planned(&dir).commit(&dir).unwrap());

    for (tag, resize) in [
        (
            "grown-batch",
            (|dir: &OwnDir| dir.append(RECORD).unwrap().write_all(b"{").unwrap()) as fn(&OwnDir),
        ),
        ("shrunk-batch", |dir| {
            let file = dir.open_update(RECORD).unwrap();
            let len = file.metadata().unwrap().len();
            file.set_len(len - 1).unwrap();
        }),
    ] {
        let dir = OwnDir::for_test(tag).unwrap();
        found_in(&dir);
        let refused = planned(&dir);
        resize(&dir);
        let image = dir.read(RECORD).unwrap();
        assert!(
            matches!(refused.commit(&dir), Err(Unwritten::Untouched(_))),
            "{tag}"
        );
        assert_eq!(dir.read(RECORD).unwrap(), image, "{tag}");
    }
}

const AT: u64 = 100;
const ROOT: AgentId = AgentId::new(0);
const CHILD: AgentId = AgentId::new(1);
const GRAND: AgentId = AgentId::new(2);

fn born() -> Started {
    Started {
        name: "agent".into(),
        selected: Selected::for_test("model"),
        grants: RecordedGrants::default(),
    }
}

/// The file, the ledger of the three agents, and the root's context.
type Facts = (
    Vec<u8>,
    Cursor,
    [(Option<Node>, Option<ControlState>); 3],
    Vec<SpanRow>,
    String,
);

/// A run on disk with something for every decision to restate.
struct Seeded {
    dir: ral_core::own::TestDir,
    log: Log,
    /// The root's transcript.
    context: Context,
    close: PostId,
    surface: PostId,
    human: PostId,
    clear: PostId,
    seed: PostId,
}

impl Seeded {
    /// The root over a helper and its helper, both owing their tasks; the
    /// helper has a pending `/close`, the root a `/clear`, a seed and a cron.
    fn new() -> Self {
        let dir = OwnDir::for_test("seeded").unwrap();
        let mut draft = Draft::founding(&dir, AT);
        let mut push = |line| draft.push(line).unwrap();
        let _ = push(Line::Decision(Decision::Found {
            started: born(),
            resumable: true,
            system: "system".into(),
        }));
        for (child, parent) in [(CHILD, ROOT), (GRAND, CHILD)] {
            let _ = push(Line::Decision(Decision::Birth(Birth {
                child,
                actor: parent,
                started: born(),
                kind: BirthKind::Helper {
                    task: "task".into(),
                    inherited: None,
                },
                system: "system".into(),
                rows: Vec::new(),
            })));
        }
        let mut post = |agent, sender| {
            let row = LocalControl::Posted(LocalPost {
                sender,
                text: "input".into(),
            });
            PostId::of(&push(local(agent, LocalRow::Control(row)))[0])
        };
        let close = post(CHILD, LocalSender::Command(Verb::Close));
        let _ = post(CHILD, LocalSender::Surface);
        let surface = post(ROOT, LocalSender::Surface);
        let human = post(ROOT, LocalSender::Human { preface: None });
        let clear = post(ROOT, LocalSender::Command(Verb::Clear));
        let _ = push(local(
            ROOT,
            LocalRow::Control(LocalControl::Scheduled {
                label: "cron".into(),
                schedule: Schedule {
                    prompt: "check".into(),
                    trigger: "often".into(),
                    cron: Some("* * * * *".into()),
                    next_unix_ms: 1,
                    fires: 0,
                    origin: ScheduleOrigin::Agent,
                },
            }),
        ));
        let seed = PostId::of(
            &push(Line::Decision(Decision::Stage(NonEmpty::one((
                ROOT,
                SeedKind::Prompt,
                "go".into(),
            )))))[0],
        );
        let mut recovered = draft
            .publish(&dir)
            .unwrap_or_else(|_| panic!("the founding publishes"));
        let context = recovered.contexts.remove(&ROOT).unwrap();
        Self {
            dir,
            log: recovered.log,
            context,
            close,
            surface,
            human,
            clear,
            seed,
        }
    }

    /// Everything an accepted line could have moved.
    fn facts(&self) -> Facts {
        (
            self.dir.read(RECORD).unwrap(),
            self.log.written(),
            [ROOT, CHILD, GRAND]
                .map(|id| (self.log.node(id).copied(), self.log.control(id).cloned())),
            self.context.transcript_index(),
            format!("{:?}", self.context.rendered()),
        )
    }

    fn assert_refused(&mut self, line: Line, reason: &str) {
        let shown = format!("{line:?}");
        let Err(AppendError::Refused(refusal)) = self.log.append(line, Some(&mut self.context), AT)
        else {
            panic!("not refused: {shown}");
        };
        assert!(refusal.reason.contains(reason), "{shown}: {refusal}");
    }
}

/// `$base` with one of its fields rewritten, beside that field's name.
macro_rules! forged {
    ($base:expr, $variant:ident.$field:ident => |$value:ident| $edit:expr) => {{
        let mut decision = $base.clone();
        let Decision::$variant { $field: $value, .. } = &mut decision else {
            unreachable!("the base is that variant")
        };
        $edit;
        (stringify!($field), decision)
    }};
}

#[test]
fn every_field_that_restates_the_pre_state_is_checked_and_nothing_is_written() {
    let mut run = Seeded::new();
    let (close_command, surface, human) = (run.close, run.surface, run.human);
    let pre = run.log.pre(AT, Some(&run.context));
    let pay = pre
        .pay(CHILD, Status::Stopped, Some("done".into()))
        .unwrap();
    let close = pre
        .close(
            CHILD,
            Some(close_command),
            Cause::Ended,
            Some("closed".into()),
        )
        .unwrap();
    let dismiss = pre.dismiss(ROOT, CHILD, Vec::new()).unwrap();
    let clear = pre.clear(ROOT, run.clear).unwrap();
    let rebind = pre.rebind(ROOT, "rebound".into()).unwrap();
    let fire = pre.fire(ROOT, "cron", Some(AT + 1), "wake".into()).unwrap();
    let open = pre
        .open(
            ROOT,
            Some(run.seed),
            ChatMessage::user("note"),
            Vec::new(),
            None,
        )
        .unwrap();
    for base in [&pay, &close, &dismiss, &clear, &rebind, &fire, &open] {
        let line = Line::Decision(base.clone());
        assert!(line.apply(&pre).is_ok(), "{line:?}");
    }
    let forgeries = [
        forged!(pay, Pay.report => |report| *report = None),
        forged!(pay, Pay.report => |report| *report = Some((GRAND, "done".into()))),
        forged!(close, Close.closed => |closed| closed.clear()),
        forged!(close, Close.taken => |taken| *taken = Some(surface)),
        forged!(close, Close.withdrawn => |withdrawn| withdrawn.clear()),
        forged!(close, Close.failed => |failed| *failed = None),
        forged!(close, Close.report => |report| *report = None),
        forged!(dismiss, Dismiss.closed => |closed| closed.clear()),
        forged!(clear, Clear.command => |command| *command = surface),
        forged!(clear, Clear.closed => |closed| closed.reverse()),
        forged!(clear, Clear.withdrawn => |withdrawn| withdrawn.clear()),
        forged!(rebind, Rebind.closed => |closed| closed.clear()),
        forged!(rebind, Rebind.withdrawn => |withdrawn| withdrawn.push(human)),
        forged!(fire, Fire.booking => |booking| *booking -= 1),
        forged!(fire, Fire.next_unix_ms => |next| *next = Some(AT)),
        forged!(fire, Fire.wakeup => |wakeup| *wakeup = None),
        forged!(open, Open.turn => |turn| *turn += 1),
        forged!(open, Open.interrupted => |interrupted| *interrupted = false),
        forged!(open, Open.imported => |imported| imported.clear()),
        forged!(open, Open.discarded => |discarded| discarded.clear()),
        forged!(open, Open.reserved => |reserved| *reserved = Some(human)),
        forged!(open, Open.report => |report| *report = Some((CHILD, "lost".into()))),
    ];
    let before = run.facts();
    for (field, decision) in forgeries {
        run.assert_refused(Line::Decision(decision), &format!("field `{field}`"));
        assert_eq!(run.facts(), before, "{field}");
    }
}

#[test]
fn a_refusal_after_encoding_leaves_the_context_ledger_and_file_unchanged() {
    let mut run = Seeded::new();
    let line = Line::Local {
        agent: ROOT,
        rows: NonEmpty {
            first: LocalRow::Control(LocalControl::JobOpened),
            rest: vec![LocalRow::Authored(
                LocalTranscript::Rewound { anchor: 99 }.into(),
            )],
        },
    };
    assert!(
        line.apply(&run.log.pre(AT, Some(&run.context))).is_ok(),
        "only the context, which admits after encoding, refuses this line"
    );
    let before = run.facts();
    run.assert_refused(line, "turn 99 is not recorded");
    assert_eq!(run.facts(), before);
    let job = local(ROOT, LocalRow::Control(LocalControl::JobOpened));
    assert!(run.log.append(job, Some(&mut run.context), AT).is_ok());
}
