use super::*;
use crate::picture::tests::pictured;
use crate::provider::{ProviderError, Tuning};
use crate::record::Token;
use crate::record::context::Row;
use crate::record::decision::build::{opening_mail, opens};
use crate::record::posting::{Posting, draft};
use crate::record::recover::{Outcome, Recovery, ResumeOptions, Unwritten, admit, plan, scan};
use crate::record::tests::{DEEP, listening, on_a_tiny_stack, post_line};
use crate::record::{
    AgentCommand, Audience, Birth, BirthKind, Brief, Control, Decision, Dismisser, FolderChange,
    FolderOutcome, Forensic, Life, Lineage, LocalControl, LocalPost, LocalRow, LocalSender,
    LocalTranscript, ModelSelection, PostingId, RecordedFolder, Schedule, ScheduleOrigin, SeedKind,
    Sender, SideRow, Started, Status, Survivors,
};
use crate::schedule::Cron;
use genai::chat::ChatMessage;
use ral_core::protocol::RecordedGrants;
use ral_core::test_helper::deep::deep_list;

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
    let (_, mut bytes) = seal(at, line);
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
        &Line::Decision(post_line(
            child,
            vec![root],
            vec![
                SideRow::Forensic(Forensic::SystemNote {
                    text: "first".into(),
                }),
                SideRow::Forensic(Forensic::SystemNote {
                    text: "third".into(),
                }),
            ],
        )),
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
    let second = lines.next().unwrap().unwrap();
    let end = second.cursor().end;
    let mut records = second.records();
    records.swap(1, 2);
    let slices = slices(records);
    assert_eq!((slices[0].agent(), slices[1].agent()), (child, root));
    assert_eq!(slices[0].records().rest[0].locus().seq(), Seq::new(2, 1));
    assert_eq!(slices[1].records().first.locus().seq(), Seq::new(2, 2));
    assert_eq!(slices[0].bytes(), one.len() as u64..end);
    assert_eq!(slices[0].at_unix_ms(), 11);
    assert!(lines.next().is_none());
}

#[test]
fn a_deep_reply_round_trips_through_a_physical_line() {
    on_a_tiny_stack(|| {
        let reply = deep_list(DEEP);
        let bytes = encoded(
            10,
            &Line::Decision(Decision::Pay {
                agent: AgentId::new(2),
                settles: None,
                rows: Vec::new(),
                status: Status::Replied(reply.clone()),
                report: None,
                posting: None,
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
fn the_seal_covers_original_body_bytes_not_a_reencoding() {
    let body = br#"{ "line" : {"local":{"agent":0,"rows":[{"authored":{"side":{"forensic":{"error":{"text":"\u0062ravo"}}}}}]}} , "at_unix_ms" : 18446744073709551615 }"#;
    let bytes = raw::sealed_fixture(body);
    let sealed = unseal(&bytes).unwrap();
    assert_eq!(sealed.body().source(), body);
    assert_eq!(sealed.sum, Checksum::of(body));
    let line = PhysicalLine::decode(&sealed, 1, 0..bytes.len() as u64).unwrap();
    let key = only(&line);
    let (normalized, _) = seal(line.at_unix_ms(), line.line());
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
            br#"{"at_unix_ms":0,"line":{"local":{"agent":0,"rows":[]}}}"#
        )),
        Unsealed::Records(_)
    ));
    assert!(matches!(
        fault(&raw::sealed_fixture(
            br#"{"at_unix_ms":0,"line":{"local":{"agent":0,"rows":["job_opened"]}}}"#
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
                selected: ModelSelection::for_test("model"),
                grants: RecordedGrants::default(),
                began: None,
            },
            kind: BirthKind::Helper {
                task: "task".into(),
                memory: crate::record::Memory::Amnemon,
            },
            system: "helper".into(),
            rows: vec![SideRow::Forensic(Forensic::Cancelled)],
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
        sum: Checksum::of(b"different"),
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
        raw::sealed_fixture(br#"{"at_unix_ms":0,"line":{"local":{"agent":0,"rows":[]}}}"#);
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
        sum: Checksum::of(b"different"),
        ..locus
    };
    assert!(matches!(
        reader.record(root, &stale),
        Err(RecordReadFailure::LocusSealMismatch(_))
    ));
}

fn start_in(dir: &OwnDir) {
    let mut draft = Draft::starting(dir, 1);
    let _ = draft
        .push(Line::Decision(Decision::Start {
            started: Started {
                name: "main".into(),
                selected: ModelSelection::for_test("model"),
                grants: RecordedGrants::default(),
                began: None,
            },
            system: String::new(),
            tools: true,
            place: None,
            returns: false,
            machine: false,
        }))
        .unwrap();
    drop(draft.publish().unwrap());
}

/// A resume of [`start_in`]'s exarchate with a prompt, planned and not committed.
fn planned(dir: &OwnDir) -> Recovery {
    let mut tree = scan(dir.open_update(RECORD).unwrap(), dir).unwrap();
    let options = ResumeOptions {
        now: 2,
        headless: false,
        seed: Some((SeedKind::Prompt, "go on".into())),
        resume_on_reset: true,
        shells: crate::record::recover::OldShellStatus::Here,
    };
    let admitted = admit(&mut tree, &options, |_, _| Ok(())).unwrap();
    let ready = Outcome::Ready {
        selected: Box::new(ModelSelection::for_test("model")),
        system: String::new(),
    };
    plan(
        tree,
        admitted,
        &options,
        &BTreeMap::from([(AgentId::new(0), ready)]),
        None,
        None,
    )
    .unwrap()
}

#[test]
fn a_short_write_is_uncertain_and_an_unopened_batch_is_not_staged() {
    let dir = OwnDir::for_test("short-batch").unwrap();
    start_in(&dir);
    let started = dir.read(RECORD).unwrap();
    let mut short = planned(&dir);
    short.fail_after(5);
    assert!(matches!(short.commit(), Err(Unwritten::Uncertain(_))));
    let torn = dir.read(RECORD).unwrap();
    assert_eq!(torn.len(), started.len() + 5);
    assert_eq!(&torn[..started.len()], started);
    drop(planned(&dir).commit().unwrap());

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
        start_in(&dir);
        let refused = planned(&dir);
        resize(&dir);
        let image = dir.read(RECORD).unwrap();
        assert!(
            matches!(refused.commit(), Err(Unwritten::Untouched(_))),
            "{tag}"
        );
        assert_eq!(dir.read(RECORD).unwrap(), image, "{tag}");
    }
}

/// A message still queued at a restart goes on with its pictures, once.
#[test]
fn a_resume_hands_on_queued_pictures_once() {
    let dir = OwnDir::for_test("queued-picture").unwrap();
    start_in(&dir);
    let pictures = pictured("see", &[1, 2]).pictures;
    let json = |message: &ChatMessage| serde_json::to_value(message).unwrap();
    let sent: Vec<_> = (pictures.iter()).map(|p| json(&p.message(None))).collect();
    let post = LocalControl::Posted(LocalPost {
        sender: LocalSender::Human,
        text: "see".into(),
        pictures,
    });
    let line = local(AgentId::new(0), LocalRow::Control(post));
    let mut file = dir.append(RECORD).unwrap();
    file.write_all(&encoded(2, &line)).unwrap();
    for _ in 0..2 {
        let recovered = planned(&dir).commit().unwrap();
        let shown = recovered.contexts[&AgentId::new(0)].rendered();
        let pictured = shown.iter().filter(|m| !m.content.binaries().is_empty());
        assert_eq!(pictured.map(json).collect::<Vec<_>>(), sent);
        assert!(format!("{shown:?}").contains("see [2 pictures]"));
    }
}

const AT: u64 = 100;
const ROOT: AgentId = AgentId::new(0);
const CHILD: AgentId = AgentId::new(1);
const GRAND: AgentId = AgentId::new(2);

fn born() -> Started {
    Started {
        name: "agent".into(),
        selected: ModelSelection::for_test("model"),
        grants: RecordedGrants::default(),
        began: None,
    }
}

/// The file, the ledger of the three agents, and the root's context.
type Facts = (
    Vec<u8>,
    Cursor,
    [(Option<Node>, Option<ControlState>); 3],
    Vec<Row>,
    String,
);

fn booking(agent: AgentId, label: &str, cron: Option<&str>, origin: ScheduleOrigin) -> Line {
    let schedule = Schedule {
        prompt: "check".into(),
        trigger: "often".into(),
        cron: cron.map(|expr| Cron::parse(expr).unwrap()),
        next_unix_ms: 1,
        fires: 0,
        origin,
    };
    let label = label.into();
    local(
        agent,
        LocalRow::Control(LocalControl::Scheduled { label, schedule }),
    )
}

fn helper(child: AgentId, actor: AgentId, rows: Vec<SideRow>) -> Decision {
    Decision::Birth(Birth {
        child,
        actor,
        started: born(),
        kind: BirthKind::Helper {
            task: "task".into(),
            memory: crate::record::Memory::Amnemon,
        },
        system: "system".into(),
        rows,
    })
}

fn person() -> Dismisser {
    Dismisser::Person {
        window: "1".repeat(Token::LEN).parse().unwrap(),
        action: 1,
    }
}

fn parent(agent: AgentId) -> Dismisser {
    let rows = Vec::new();
    Dismisser::Agent { agent, rows }
}

fn dismissal(by: Dismisser, target: AgentId, below: Vec<AgentId>) -> Decision {
    let report = None;
    Decision::Dismiss {
        by,
        target,
        below,
        report,
    }
}

/// An exarchate on disk with something for every decision to restate.
struct Seeded {
    dir: ral_core::own::TestDir,
    log: Log,
    /// The root's transcript.
    context: Context,
    /// The helper's command.
    command: PostId,
    surface: PostId,
    human: PostId,
    clear: PostId,
    new: PostId,
    seed: PostId,
}

impl Seeded {
    /// The root over a helper and its helper, both owing their tasks; the
    /// helper has a pending `/context`; the root a `/clear`, a `/new`, a seed, a
    /// cron and a one-shot wakeup.
    fn new() -> Self {
        let dir = OwnDir::for_test("seeded").unwrap();
        let mut draft = Draft::starting(&dir, AT);
        let mut push = |line| draft.push(line).unwrap();
        let _ = push(Line::Decision(Decision::Start {
            started: born(),
            tools: true,
            place: None,
            returns: false,
            machine: false,
            system: "system".into(),
        }));
        for (child, parent) in [(CHILD, ROOT), (GRAND, CHILD)] {
            let _ = push(Line::Decision(helper(child, parent, Vec::new())));
        }
        let mut post = |agent, sender| {
            let row = LocalControl::Posted(LocalPost {
                sender,
                text: "input".into(),
                pictures: Vec::new(),
            });
            PostId::of(&push(local(agent, LocalRow::Control(row)))[0])
        };
        let command = post(CHILD, LocalSender::Command(AgentCommand::Context));
        let _ = post(CHILD, LocalSender::Surface);
        let surface = post(ROOT, LocalSender::Surface);
        let human = post(ROOT, LocalSender::Human);
        let clear = post(ROOT, LocalSender::Command(AgentCommand::Clear));
        let requested = Some("requested".into());
        let new = post(
            ROOT,
            LocalSender::Command(AgentCommand::New { name: requested }),
        );
        for (label, cron) in [("cron", Some("* * * * *")), ("once", None)] {
            let _ = push(booking(ROOT, label, cron, ScheduleOrigin::Agent));
        }
        let seed = PostId::of(
            &push(Line::Decision(Decision::Stage(NonEmpty::one((
                ROOT,
                SeedKind::Prompt,
                "go".into(),
            )))))[0],
        );
        let mut recovered = draft
            .publish()
            .unwrap_or_else(|_| panic!("the start line publishes"));
        let context = recovered.contexts.remove(&ROOT).unwrap();
        Self {
            dir,
            log: recovered.log,
            context,
            command,
            surface,
            human,
            clear,
            new,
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
            self.context.rows(),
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
    let mut exarchate = Seeded::new();
    let (surface, human) = (exarchate.surface, exarchate.human);
    let pre = exarchate.log.pre(AT);
    let pay = pre.pay_stopped(CHILD).unwrap();
    let close = pre.close(CHILD, Cause::Ended, "closed".into()).unwrap();
    let [dismiss, orders] =
        [person(), parent(ROOT)].map(|by| pre.dismiss(by, CHILD, "dismissed".into()).unwrap());
    let clear = pre.clear(ROOT, exarchate.clear).unwrap();
    let rebind = pre.rebind(ROOT, "rebound".into()).unwrap();
    let fire = pre.fire(ROOT, "cron").unwrap();
    let open = pre
        .open(
            &exarchate.context,
            Some(exarchate.seed),
            "note".into(),
            String::new(),
            Vec::new(),
            String::new(),
        )
        .unwrap();
    for base in [
        &pay, &close, &dismiss, &orders, &clear, &rebind, &fire, &open,
    ] {
        let line = Line::Decision(base.clone());
        assert!(line.apply(&pre).is_ok(), "{line:?}");
    }
    let forgeries = [
        forged!(pay, Pay.report => |report| *report = None),
        forged!(pay, Pay.report => |report| *report = Some((GRAND, "done".into()))),
        forged!(close, Close.closed => |closed| closed.clear()),
        forged!(close, Close.report => |report| *report = None),
        forged!(dismiss, Dismiss.below => |below| below.clear()),
        forged!(dismiss, Dismiss.report => |report| *report = None),
        forged!(orders, Dismiss.report => |report| *report = Some((ROOT, "done".into()))),
        forged!(clear, Clear.command => |command| *command = surface),
        forged!(clear, Clear.closed => |closed| closed.reverse()),
        forged!(clear, Clear.withdrawn => |withdrawn| withdrawn.push(withdrawn[0])),
        forged!(rebind, Rebind.closed => |closed| closed.clear()),
        forged!(rebind, Rebind.withdrawn => |withdrawn| withdrawn.extend([surface; 2])),
        forged!(fire, Fire.booking => |booking| *booking -= 1),
        forged!(fire, Fire.next_unix_ms => |next| *next = Some(AT)),
        forged!(open, Open.turn => |turn| *turn += 1),
        forged!(open, Open.imported => |imported| imported.clear()),
        forged!(open, Open.imported => |imported| imported.push(imported[0])),
        forged!(open, Open.discarded => |discarded| discarded.clear()),
        forged!(open, Open.discarded => |discarded| discarded.push(exarchate.seed)),
        forged!(open, Open.reserved => |reserved| *reserved = None),
        forged!(open, Open.reserved => |reserved| *reserved = Some(human)),
        forged!(open, Open.report => |report| *report = Some((CHILD, "lost".into()))),
    ];
    let before = exarchate.facts();
    for (field, decision) in forgeries {
        exarchate.assert_refused(Line::Decision(decision), &format!("field `{field}`"));
        assert_eq!(exarchate.facts(), before, "{field}");
    }
}

#[test]
fn a_line_the_state_forbids_is_refused_and_nothing_is_written() {
    let mut exarchate = Seeded::new();
    let unborn = AgentId::new(3);
    let task = |exarchate: &Seeded, agent, wanted: fn(&Sender) -> bool| {
        crate::record::tests::pending_post(exarchate.log.control(agent).unwrap(), wanted)
    };
    let of_agent: fn(&Sender) -> bool = |sender| matches!(sender, Sender::Agent { .. });
    let owed = task(&exarchate, CHILD, of_agent);
    let withdraw = |agent, post| {
        let posts = NonEmpty::one(post);
        local(agent, LocalRow::Control(LocalControl::Withdrawn { posts }))
    };
    let named = |name: &str, kind| {
        let started = Started {
            name: name.into(),
            ..born()
        };
        Decision::Birth(Birth {
            child: unborn,
            actor: ROOT,
            started,
            kind,
            system: "system".into(),
            rows: Vec::new(),
        })
    };
    let once = exarchate
        .log
        .control(ROOT)
        .unwrap()
        .schedules()
        .booked("once");
    let own_decision = "withdrawn only inside the decision of its sender";
    let seed = |agent| (agent, SeedKind::Prompt, "go".to_owned());
    let twice = NonEmpty {
        first: seed(ROOT),
        rest: vec![seed(ROOT)],
    };
    let command = exarchate.new;
    let forbidden = [
        (
            Decision::Start {
                started: born(),
                tools: true,
                place: None,
                returns: false,
                machine: false,
                system: "system".into(),
            },
            "only line 1",
        ),
        (
            Decision::Pay {
                agent: ROOT,
                settles: None,
                rows: Vec::new(),
                status: Status::Stopped,
                report: None,
                posting: None,
            },
            "taken, unanswered seed",
        ),
        (helper(GRAND, ROOT, Vec::new()), "already used"),
        (helper(AgentId::new(u64::MAX), ROOT, Vec::new()), "exhausts"),
        (
            helper(unborn, AgentId::new(9), Vec::new()),
            "unknown or closed",
        ),
        (
            named("other", BirthKind::New { command }),
            "differs from the requested name",
        ),
        (
            named(
                "requested",
                BirthKind::New {
                    command: exarchate.clear,
                },
            ),
            "not the pending command",
        ),
        (
            named("requested", BirthKind::Branch { command }),
            "not the pending command",
        ),
        (
            post_line(ROOT, vec![ROOT], Vec::new()),
            "not posted to its author",
        ),
        (
            dismissal(parent(ROOT), GRAND, Vec::new()),
            "open direct helper",
        ),
        (
            dismissal(person(), ROOT, vec![GRAND, CHILD]),
            "the first agent is never dismissed",
        ),
        (
            Decision::Rebind {
                owner: CHILD,
                system: "system".into(),
                closed: vec![GRAND],
                withdrawn: Vec::new(),
            },
            "only a human root can rebind",
        ),
        (
            Decision::Fire {
                agent: ROOT,
                label: "once".into(),
                booking: once.unwrap(),
                next_unix_ms: Some(AT + 1),
                wakeup: Some((ScheduleOrigin::Agent, "input".into())),
            },
            "only a recurring booking has a successor",
        ),
        (
            Decision::Stage(NonEmpty::one(seed(CHILD))),
            "distinct, open human root",
        ),
        (Decision::Stage(twice), "distinct, open human root"),
    ]
    .map(|(decision, reason)| (Line::Decision(decision), reason));
    let post = || {
        LocalRow::Control(LocalControl::Posted(LocalPost {
            sender: LocalSender::Surface,
            text: "input".into(),
            pictures: Vec::new(),
        }))
    };
    let forbidden_rows = [
        (withdraw(CHILD, owed), own_decision),
        (withdraw(ROOT, exarchate.seed), own_decision),
        (withdraw(ROOT, owed), "is not pending"),
        (
            booking(CHILD, "reset", None, ScheduleOrigin::ProviderReset),
            "only a human root",
        ),
        (
            booking(ROOT, "cron", None, ScheduleOrigin::ProviderReset),
            "cannot change origin",
        ),
        (
            Line::Local {
                agent: ROOT,
                rows: NonEmpty {
                    first: post(),
                    rest: vec![post()],
                },
            },
            "at most one new post",
        ),
    ];
    let before = exarchate.facts();
    for (line, reason) in forbidden.into_iter().chain(forbidden_rows) {
        exarchate.assert_refused(line, reason);
        assert_eq!(exarchate.facts(), before, "{reason}");
    }

    // Settled calls are no longer owed, reports belong to their sender, and closed agents are absent.
    let append = |exarchate: &mut Seeded, line| exarchate.log.append(line, None, AT).unwrap();
    let pay =
        |exarchate: &Seeded| Line::Decision(exarchate.log.pre(AT).pay_stopped(GRAND).unwrap());
    let untaken = task(&exarchate, GRAND, of_agent);
    let taken = LocalControl::Taken {
        posts: NonEmpty::one(untaken),
    };
    drop(append(
        &mut exarchate,
        local(GRAND, LocalRow::Control(taken)),
    ));
    let paid = pay(&exarchate);
    drop(append(&mut exarchate, paid.clone()));
    exarchate.assert_refused(paid, "field `report`");
    let clear = |agent| {
        let sender = LocalSender::Command(AgentCommand::Clear);
        let text = "/clear".into();
        let row = LocalControl::Posted(LocalPost {
            sender,
            text,
            pictures: Vec::new(),
        });
        local(agent, LocalRow::Control(row))
    };
    let command = PostId::of(&append(&mut exarchate, clear(CHILD)).commits[0]);
    let mut unpaid = exarchate.log.pre(AT).clear(CHILD, command).unwrap();
    let Decision::Clear { withdrawn, .. } = &mut unpaid else {
        unreachable!("a clear was built")
    };
    withdrawn.push(owed);
    exarchate.assert_refused(Line::Decision(unpaid), "a request of the owner's parent");
    let posts = NonEmpty::one(owed);
    let take = LocalRow::Control(LocalControl::Taken { posts });
    drop(append(&mut exarchate, local(CHILD, take)));
    let clear = exarchate.log.pre(AT).clear(CHILD, command).unwrap();
    exarchate.assert_refused(Line::Decision(clear), "no taken parent request");
    let report = task(&exarchate, CHILD, |sender| {
        matches!(sender, Sender::Report { .. })
    });
    exarchate.assert_refused(withdraw(CHILD, report), own_decision);
    let closed = exarchate
        .log
        .pre(AT)
        .close(GRAND, Cause::Ended, "closed".into())
        .unwrap();
    drop(append(&mut exarchate, Line::Decision(closed)));
    let late = SideRow::Forensic(Forensic::Cancelled);
    exarchate.assert_refused(local(GRAND, LocalRow::Authored(late.into())), "or closed");
}

#[test]
fn the_first_agent_is_never_closed() {
    let mut exarchate = Seeded::new();
    let pre = exarchate.log.pre(AT);
    let close = pre.close(ROOT, Cause::Ended, "closed".into()).unwrap();
    let before = exarchate.facts();
    exarchate.assert_refused(Line::Decision(close), "the first agent is never closed");
    assert_eq!(exarchate.facts(), before);
}

/// A builder of `decision` that chose otherwise than today's.
type Choose = fn(&mut Seeded) -> Decision;

/// The root's opening as built today, then changed by `edit`.
fn opening(exarchate: &Seeded, edit: impl FnOnce(&mut Decision)) -> Decision {
    let pre = exarchate.log.pre(AT);
    let mut open = pre
        .open(
            &exarchate.context,
            Some(exarchate.seed),
            "note".into(),
            String::new(),
            Vec::new(),
            String::new(),
        )
        .unwrap();
    edit(&mut open);
    open
}

/// The root's cron fire as built today, its wakeup then changed by `edit`.
fn firing(
    exarchate: &Seeded,
    edit: impl FnOnce(&mut Option<(ScheduleOrigin, String)>),
) -> Decision {
    let pre = exarchate.log.pre(AT);
    let mut fire = pre.fire(ROOT, "cron").unwrap();
    let Decision::Fire { wakeup, .. } = &mut fire else {
        unreachable!("a fire was built")
    };
    edit(wakeup);
    fire
}

#[test]
fn a_line_that_chose_otherwise_than_today_is_accepted_and_read_back() {
    let rows: [(&str, Choose); 8] = [
        ("Clear.withdrawn", |exarchate| {
            let mut clear = exarchate.log.pre(AT).clear(ROOT, exarchate.clear).unwrap();
            let Decision::Clear { withdrawn, .. } = &mut clear else {
                unreachable!("a clear was built")
            };
            *withdrawn = vec![exarchate.human];
            clear
        }),
        ("Rebind.withdrawn", |exarchate| {
            let pre = exarchate.log.pre(AT);
            let mut rebind = pre.rebind(ROOT, "rebound".into()).unwrap();
            let Decision::Rebind { withdrawn, .. } = &mut rebind else {
                unreachable!("a rebind was built")
            };
            *withdrawn = vec![exarchate.human];
            rebind
        }),
        ("Open.imported and Open.discarded", |exarchate| {
            opening(exarchate, |open| {
                let Decision::Open {
                    imported,
                    discarded,
                    ..
                } = open
                else {
                    unreachable!("an opening was built")
                };
                std::mem::swap(imported, discarded);
            })
        }),
        ("Open.interrupted", |exarchate| {
            opening(exarchate, |open| {
                let Decision::Open { interrupted, .. } = open else {
                    unreachable!("an opening was built")
                };
                *interrupted = false;
            })
        }),
        ("an opening with nothing to settle", |exarchate| {
            let first = Line::Decision(opening(exarchate, |_| {}));
            let _ = exarchate
                .log
                .append(first, Some(&mut exarchate.context), AT)
                .unwrap();
            opening(exarchate, |_| {})
        }),
        ("Fire.wakeup, none though none is pending", |exarchate| {
            firing(exarchate, |wakeup| *wakeup = None)
        }),
        ("Fire.wakeup, a second one", |exarchate| {
            let first = Line::Decision(firing(exarchate, |_| {}));
            let _ = exarchate.log.append(first, None, AT).unwrap();
            firing(exarchate, |wakeup| {
                *wakeup = Some((ScheduleOrigin::Agent, "again".into()));
            })
        }),
        ("Fire.wakeup's origin", |exarchate| {
            firing(exarchate, |wakeup| {
                *wakeup = Some((ScheduleOrigin::ProviderReset, "wake".into()));
            })
        }),
    ];
    for (field, choose) in rows {
        let mut exarchate = Seeded::new();
        let line = Line::Decision(choose(&mut exarchate));
        let written = exarchate.log.append(line, Some(&mut exarchate.context), AT);
        let written = written.expect(field).commits;
        let tree = scan(exarchate.dir.open_update(RECORD).unwrap(), &exarchate.dir).expect(field);
        assert_eq!(tree.replay.written(), exarchate.log.written(), "{field}");
        for id in [ROOT, CHILD, GRAND] {
            assert_eq!(
                tree.replay.forest().get(id),
                exarchate.log.node(id),
                "{field}"
            );
            assert_eq!(
                Some(tree.replay.control(id)),
                exarchate.log.control(id),
                "{field}"
            );
        }
        let scanned = tree.replay.context(ROOT).expect("an open root");
        assert_eq!(scanned.rows(), exarchate.context.rows());
        for commit in written {
            let read: Vec<_> = tree
                .records(commit.agent())
                .unwrap()
                .map(|row| row.unwrap().locus().clone())
                .collect();
            for row in commit.records() {
                assert!(read.contains(row.locus()), "{field}");
            }
        }
    }
}

#[test]
fn what_an_opening_makes_of_each_pending_post_and_job() {
    let id = AgentId::new(1);
    let agent = || Sender::Agent {
        from: id,
        audience: Audience::Private,
    };
    let posts = [
        (Sender::Human, true, true),
        (agent(), true, true),
        (Sender::Report { child: id }, true, true),
        (Sender::Seed(SeedKind::Prompt), true, true),
        (Sender::Answer { done: false }, true, true),
        (Sender::Answer { done: true }, true, true),
        (
            Sender::Wakeup {
                booking: 1,
                origin: ScheduleOrigin::Agent,
            },
            false,
            true,
        ),
        (Sender::Command(AgentCommand::Context), false, false),
        (Sender::Surface, false, true),
        (Sender::Seed(SeedKind::Continue), false, false),
    ];
    let idle = || ControlState::open(born().selected, "born");
    for (sender, interrupts, imports) in posts {
        let mut state = idle();
        let post = Post {
            sender: sender.clone(),
            text: "input".into(),
            pictures: Vec::new(),
        };
        state.mail.enqueue(1, post).unwrap();
        let (interrupted, imported, discarded) = opening_mail(&state, None);
        assert_eq!(
            (interrupted, imported.len(), discarded.len()),
            (interrupts, usize::from(imports), usize::from(!imports)),
            "{sender:?}"
        );
    }
    let mut working = idle();
    working
        .step_local(1, None, &LocalControl::JobOpened)
        .unwrap();
    assert_eq!(opening_mail(&working, None), (true, Vec::new(), Vec::new()));

    // A request taken with no job open is still owed a reply.
    let mut reopened = idle();
    let mail = &mut reopened.mail;
    mail.reopen(1, Some(id), false, &[], &[]).unwrap();
    assert!(!opens(&reopened, Some(id), &[], &[]));
    let request = Post {
        sender: agent(),
        text: "task".into(),
        pictures: Vec::new(),
    };
    reopened.mail.enqueue(2, request).unwrap();
    let request = reopened.mail.pending().next().unwrap().0;
    reopened.mail.take_one(request, Some(id)).unwrap();
    assert!(opens(&reopened, Some(id), &[], &[]));
}

/// A folder asked back is shared again only once an answer says that nothing changed.
#[test]
fn what_an_asking_and_its_answer_leave_shared() {
    let told = |outcome| {
        let folder = RecordedFolder {
            name: "work".into(),
            folder: "/work".into(),
            read_only: false,
            withdrawn: None,
        };
        LocalControl::Briefed(Brief {
            brief: "b".into(),
            folders: vec![folder],
            outcome,
            profile: None,
        })
    };
    let ask = LocalControl::Posted(LocalPost {
        sender: LocalSender::Command(AgentCommand::Folder(FolderChange::Withdraw {
            folder: 0,
            survivors: Survivors::Spare,
        })),
        text: "take back".into(),
        pictures: Vec::new(),
    });
    let take = |post| LocalControl::Taken {
        posts: NonEmpty::one(post),
    };
    let step = |state: &mut ControlState, line, row| state.step_local(line, None, &row).unwrap();
    let shared = |state: &ControlState| state.shared().count();
    let asked = || {
        let mut state = ControlState::open(born().selected, "born");
        step(&mut state, 1, told(None));
        assert_eq!(shared(&state), 1);
        step(&mut state, 2, ask.clone());
        assert_eq!(shared(&state), 0, "asked and not answered");
        let post = state.mail.pending().next().unwrap().0;
        (state, post)
    };

    let (mut reopened, post) = asked();
    reopened.mail.reopen(3, None, false, &[], &[post]).unwrap();
    assert_eq!(shared(&reopened), 0, "discarded by an opening");

    let refused = FolderOutcome::Refused("no".into());
    let busy = FolderOutcome::Busy {
        folder: 0,
        by: "worker".into(),
    };
    for outcome in [refused, busy] {
        let (mut state, post) = asked();
        step(&mut state, 3, take(post));
        step(&mut state, 3, told(Some(outcome)));
        assert_eq!(shared(&state), 1);
    }

    let (mut state, post) = asked();
    step(&mut state, 3, take(post));
    let ended = FolderOutcome::Ended {
        why: "unconfirmed".into(),
        unseen: None,
        adding: None,
    };
    step(&mut state, 3, told(Some(ended)));
    assert_eq!(shared(&state), 0, "an end proves nothing of the folder");

    let (mut state, first) = asked();
    step(&mut state, 3, ask.clone());
    step(&mut state, 4, take(first));
    step(
        &mut state,
        4,
        told(Some(FolderOutcome::Refused("no".into()))),
    );
    assert_eq!(shared(&state), 0, "the other asking is pending");
}

/// Which posts and bookings outlive an epoch, a payment and a close.
#[test]
fn what_an_epoch_a_payment_or_a_close_leaves_of_mail_and_bookings() {
    let mut exarchate = Seeded::new();
    let control = |agent, row| local(agent, LocalRow::Control(row));
    let mut append = |line| {
        let mut appended = exarchate.log.append(line, None, AT).unwrap();
        PostId::of(&appended.commits.pop().unwrap())
    };
    let _ = append(booking(
        CHILD,
        "cron",
        Some("* * * * *"),
        ScheduleOrigin::Agent,
    ));
    let from_child = append(Line::Decision(post_line(CHILD, vec![ROOT], Vec::new())));
    let mut fire = |agent| {
        let pre = exarchate.log.pre(AT);
        let fire = pre.fire(agent, "cron");
        let line = Line::Decision(fire.unwrap());
        PostId::of(&exarchate.log.append(line, None, AT).unwrap().commits[0])
    };
    let (root_wakeup, child_wakeup) = (fire(ROOT), fire(CHILD));
    for agent in [ROOT, CHILD] {
        let posts = exarchate.log.control(agent).unwrap().mail().pending();
        let asked = posts
            .filter(|(_, post)| matches!(post.sender, Sender::Seed(_) | Sender::Agent { .. }))
            .map(|(id, _)| id)
            .find(|&id| id != from_child);
        let posts = NonEmpty::one(asked.unwrap());
        let taken = control(agent, LocalControl::Taken { posts });
        drop(exarchate.log.append(taken, None, AT).unwrap());
    }
    let next = (ROOT, SeedKind::Prompt, "next".to_owned());
    let next = Line::Decision(Decision::Stage(NonEmpty::one(next)));
    let staged = PostId::of(&exarchate.log.append(next, None, AT).unwrap().commits[0]);

    let pre = exarchate.log.pre(AT);
    let after = |decision, agent| -> (Vec<PostId>, bool) {
        let stepped = Line::Decision(decision).apply(&pre).unwrap();
        let state = &stepped.touched[&agent];
        let pending = state.mail().pending().map(|(id, _)| id).collect();
        (pending, state.schedules().is_empty())
    };
    let everything = vec![
        exarchate.surface,
        exarchate.human,
        exarchate.clear,
        exarchate.new,
        from_child,
        root_wakeup,
        staged,
    ];
    assert_eq!(
        after(pre.rebind(ROOT, "again".into()).unwrap(), ROOT),
        (
            vec![
                exarchate.surface,
                exarchate.human,
                exarchate.clear,
                exarchate.new,
                root_wakeup,
                staged
            ],
            false
        )
    );
    assert_eq!(
        after(pre.clear(ROOT, exarchate.clear).unwrap(), ROOT),
        (vec![exarchate.human, exarchate.new, staged], true)
    );
    let paid = pre.pay_stopped(ROOT).unwrap();
    assert_eq!(after(paid, ROOT), (everything, false));
    let (pending, no_bookings) = after(pre.pay_stopped(CHILD).unwrap(), CHILD);
    assert!(!no_bookings && pending.contains(&child_wakeup));
    let failed = Status::Failed(Cause::Ended);
    let failed = pre.pay(CHILD, failed, "done".into(), None, Vec::new(), None);
    let (pending, no_bookings) = after(failed.unwrap(), CHILD);
    assert!(
        no_bookings && pending.contains(&exarchate.command) && !pending.contains(&child_wakeup)
    );
    let closed = pre.close(CHILD, Cause::Ended, "done".into()).unwrap();
    assert_eq!(after(closed, CHILD), (vec![], true));

    let root_of = |agent| exarchate.log.node(agent).unwrap().root;
    assert_eq!([CHILD, GRAND].map(root_of), [ROOT, ROOT]);
}

/// What somebody asked goes and what came by itself stays; then no job opens and no command is
/// taken, and only the person or, where the person's word does not stand, the parent wakes it.
#[test]
fn a_dismissal_leaves_what_came_by_itself_and_ends_by_a_post_that_may_wake() {
    let mut exarchate = Seeded::new();
    let append = |exarchate: &mut Seeded, line| {
        let mut appended = exarchate.log.append(line, None, AT).unwrap();
        PostId::of(&appended.commits.pop().unwrap())
    };
    let control = |agent, row| local(agent, LocalRow::Control(row));
    let post = |sender| {
        let (text, pictures) = ("input".into(), Vec::new());
        LocalControl::Posted(LocalPost {
            sender,
            text,
            pictures,
        })
    };
    let dismiss = |exarchate: &mut Seeded, by| {
        let decision = exarchate.log.pre(AT).dismiss(by, CHILD, "dismissed".into());
        append(exarchate, Line::Decision(decision.unwrap()))
    };
    let life = |exarchate: &Seeded, agent| exarchate.log.control(agent).unwrap().mail().life();
    let _ = append(&mut exarchate, control(CHILD, post(LocalSender::Human)));
    let cron = booking(CHILD, "cron", Some("* * * * *"), ScheduleOrigin::Agent);
    let _ = append(&mut exarchate, cron);
    let fire = exarchate.log.pre(AT).fire(CHILD, "cron").unwrap();
    let wakeup = append(&mut exarchate, Line::Decision(fire));
    let paid = exarchate.log.pre(AT).pay_stopped(GRAND).unwrap();
    let report = append(&mut exarchate, Line::Decision(paid));
    let told = dismiss(&mut exarchate, person());

    let state = exarchate.log.control(CHILD).unwrap();
    let pending: Vec<_> = (state.mail().pending())
        .map(|(id, post)| (id, &post.sender))
        .collect();
    assert!(
        matches!(pending[..], [(_, Sender::Surface), (first, _), (second, _)]
            if [first, second] == [wakeup, report]),
        "{pending:?}"
    );
    assert!(!state.schedules().is_empty());
    let status = state.mail().status().map(|(_, status)| status);
    assert_eq!(status, Some(&Status::Failed(Cause::Dismissed)));
    let hears = exarchate.log.post(ROOT, told).map(|post| &post.sender);
    assert_eq!(hears, Some(&Sender::Report { child: CHILD }));
    let stands = Life::Dismissed { by_person: true };
    assert_eq!([CHILD, GRAND].map(|id| life(&exarchate, id)), [stands; 2]);

    let job = control(CHILD, LocalControl::JobOpened);
    exarchate.assert_refused(job, "an idle or interrupted session");
    let command = post(LocalSender::Command(AgentCommand::Context));
    exarchate.assert_refused(control(CHILD, command), "takes no command");
    let of_parent = || Line::Decision(post_line(ROOT, vec![CHILD], Vec::new()));
    exarchate.assert_refused(of_parent(), "may not wake it");
    let _ = dismiss(&mut exarchate, parent(ROOT));
    exarchate.assert_refused(of_parent(), "may not wake it");
    let called_off = |exarchate: &Seeded| exarchate.log.control(CHILD).unwrap().mail().called_off();
    assert!(called_off(&exarchate), "also when dismissed again");

    let _ = append(&mut exarchate, control(CHILD, post(LocalSender::Human)));
    assert_eq!(life(&exarchate, CHILD), Life::Idle);
    assert_eq!(life(&exarchate, GRAND), stands, "each is woken by itself");

    let _ = dismiss(&mut exarchate, parent(ROOT));
    assert!(!called_off(&exarchate), "nothing was owed this time");
    let of_grandchild = Line::Decision(post_line(GRAND, vec![CHILD], Vec::new()));
    exarchate.assert_refused(of_grandchild, "may not wake it");
    let _ = append(&mut exarchate, of_parent());
    assert_eq!(life(&exarchate, CHILD), Life::Idle);
}

/// The rows that count as activity, each on a line stamped with its number.
#[test]
fn an_agent_was_last_active_at_its_latest_input_job_reply_or_dispatch() {
    let dir = OwnDir::for_test("activity").unwrap();
    let post = LocalControl::Posted(LocalPost {
        sender: LocalSender::Surface,
        text: "input".into(),
        pictures: Vec::new(),
    });
    let posts = NonEmpty::one(crate::record::PostId(2));
    let batch = ChatMessage::assistant(vec![genai::chat::ToolCall {
        call_id: "a".into(),
        fn_name: "ral".into(),
        fn_arguments: serde_json::json!({}),
        thought_signatures: None,
    }]);
    let control = |row| local(ROOT, LocalRow::Control(row));
    let said = |row: LocalTranscript| local(ROOT, LocalRow::Authored(row.into()));
    let start = Line::Decision(Decision::Start {
        started: born(),
        tools: true,
        place: None,
        returns: false,
        machine: false,
        system: "system".into(),
    });
    let lines = [
        (start, 1),
        (control(post), 1),
        (control(LocalControl::Taken { posts }), 3),
        (control(LocalControl::JobOpened), 4),
        (row("a new system prompt"), 4),
        (
            said(LocalTranscript::UserPrompt {
                turn: 1,
                text: "work".into(),
                voice: crate::record::Voice::Human,
            }),
            4,
        ),
        (
            said(LocalTranscript::AssistantMessage {
                turn: 2,
                message: batch,
                stop_reason: None,
                reply_author: None,
            }),
            7,
        ),
        (said(LocalTranscript::ToolDispatched { id: "a".into() }), 8),
    ];
    let mut replay = Replay::new(dir.clone());
    for (at, (line, active)) in (1..).zip(lines) {
        let (_, sealed) = seal_next(replay.written(), line, at).unwrap();
        let _ = replay.accept(&sealed).unwrap();
        assert_eq!(replay.head(ROOT).last_activity, active, "line {at}");
    }
}

/// Descendants close before their owner and a report comes last.
/// Side rows belong to the line but not to the folds.
#[test]
fn a_decision_line_has_one_physical_order_and_its_presentation_no_authority() {
    let exarchate = Seeded::new();
    let unborn = AgentId::new(3);
    let pre = exarchate.log.pre(AT);
    let owners = |decision: &Decision| -> Vec<AgentId> {
        let rows = Line::Decision(decision.clone()).project().into_iter();
        rows.map(|(agent, _)| agent).collect()
    };
    let close = pre.close(CHILD, Cause::Ended, "closed".into()).unwrap();
    assert_eq!(owners(&close), [GRAND, CHILD, CHILD, ROOT]);
    let clear = pre.clear(ROOT, exarchate.clear).unwrap();
    assert_eq!(owners(&clear)[..2], [GRAND, CHILD]);

    type Build<'a> = &'a dyn Fn(Vec<SideRow>) -> Decision;
    let hatch = |rows| {
        let started = Started {
            name: "requested".into(),
            ..born()
        };
        Decision::Birth(Birth {
            child: unborn,
            actor: ROOT,
            started,
            kind: BirthKind::New {
                command: exarchate.new,
            },
            system: "system".into(),
            rows,
        })
    };
    let posted = |rows| post_line(ROOT, vec![CHILD], rows);
    let dismiss = |rows| {
        let agent = ROOT;
        let by = Dismisser::Agent { agent, rows };
        pre.dismiss(by, CHILD, String::new()).unwrap()
    };
    let open = |rows| {
        pre.open(
            &exarchate.context,
            None,
            "note".into(),
            String::new(),
            rows,
            String::new(),
        )
        .unwrap()
    };
    let cases: [(Build<'_>, &[AgentId]); 4] = [
        (
            &|rows| helper(unborn, ROOT, rows),
            &[ROOT, unborn, unborn, unborn],
        ),
        (&hatch, &[ROOT, ROOT, unborn, unborn]),
        (&dismiss, &[GRAND, CHILD, ROOT]),
        (&open, &[ROOT; 4]),
    ];
    for (build, order) in cases {
        let shown = build(vec![SideRow::Forensic(Forensic::Cancelled)]);
        assert_eq!(owners(&shown), order, "{shown:?}");
        let stepped = |decision| Line::Decision(decision).apply(&pre).unwrap();
        let (bare, shown) = (stepped(build(Vec::new())), stepped(shown));
        assert_eq!(bare.touched, shown.touched);
        assert_eq!(bare.delta, shown.delta);
    }
    let row = SideRow::Forensic(Forensic::Cancelled);
    assert_eq!(owners(&posted(vec![row])), [ROOT, CHILD]);
    assert_eq!(owners(&posted(Vec::new())), [CHILD]);
}

#[test]
fn a_refusal_after_encoding_leaves_the_context_ledger_and_file_unchanged() {
    let mut exarchate = Seeded::new();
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
        line.apply(&exarchate.log.pre(AT)).is_ok(),
        "only the context, which admits after encoding, refuses this line"
    );
    let before = exarchate.facts();
    exarchate.assert_refused(line, "there is no turn 99");
    assert_eq!(exarchate.facts(), before);
    let job = || local(ROOT, LocalRow::Control(LocalControl::JobOpened));
    assert!(
        exarchate
            .log
            .append(job(), Some(&mut exarchate.context), AT)
            .is_ok()
    );
    exarchate.assert_refused(job(), "an idle or interrupted session");

    // A settlement says what the fold says of its job.
    let open = exarchate.log.control(ROOT).unwrap().mail().job().unwrap();
    let settled = |stopped| {
        let row = LocalControl::JobSettled { job: open, stopped };
        local(ROOT, LocalRow::Control(row))
    };
    exarchate.assert_refused(settled(true), "stopped: true");
    let stop = local(ROOT, LocalRow::Control(LocalControl::Stopped));
    assert!(
        exarchate
            .log
            .append(stop, Some(&mut exarchate.context), AT)
            .is_ok()
    );
    exarchate.assert_refused(settled(false), "stopped: false");
}

#[test]
fn a_ledger_alone_folds_what_the_exarchate_folded() {
    let mut exarchate = Seeded::new();
    let mut append = |line: fn(&Seeded) -> Line| {
        let line = line(&exarchate);
        let _ = exarchate
            .log
            .append(line, Some(&mut exarchate.context), AT)
            .unwrap();
    };
    append(|_| {
        let window = "1".repeat(Token::LEN).parse().unwrap();
        let row = LocalControl::Asked { window, action: 1 };
        local(CHILD, LocalRow::Control(row))
    });
    append(|exarchate| Line::Decision(opening(exarchate, |_| {})));
    append(|exarchate| {
        let turn = exarchate.context.next_id();
        local(
            ROOT,
            LocalRow::Authored(
                LocalTranscript::UserPrompt {
                    turn,
                    text: "more".into(),
                    voice: crate::record::Voice::Human,
                }
                .into(),
            ),
        )
    });
    append(|exarchate| {
        let anchor = exarchate.context.current_turn().unwrap();
        local(
            ROOT,
            LocalRow::Authored(LocalTranscript::Rewound { anchor }.into()),
        )
    });
    append(|_| {
        let sender = LocalSender::Command(AgentCommand::Clear);
        let text = "/clear".into();
        let row = LocalControl::Posted(LocalPost {
            sender,
            text,
            pictures: Vec::new(),
        });
        local(ROOT, LocalRow::Control(row))
    });
    append(|exarchate| {
        let mail = exarchate.log.control(ROOT).unwrap().mail();
        let (command, _) = mail.pending().last().unwrap();
        Line::Decision(exarchate.log.pre(AT).clear(ROOT, command).unwrap())
    });

    let bytes = exarchate.dir.read(RECORD).unwrap();
    let mut ledger = Ledger::new();
    for line in bytes.split_inclusive(|&byte| byte == b'\n') {
        drop(ledger.read(line, |_, _| {}).unwrap());
    }
    assert_eq!(ledger.written(), exarchate.log.written());
    for agent in [ROOT, CHILD, GRAND] {
        assert_eq!(
            ledger.control(agent),
            exarchate.log.control(agent),
            "{agent}"
        );
        assert_eq!(
            ledger.forest().get(agent),
            exarchate.log.node(agent),
            "{agent}"
        );
        assert_eq!(ledger.waits(agent), exarchate.log.waits(agent), "{agent}");
    }
}

#[test]
fn a_listeners_birth_gives_it_what_it_hears_and_each_post_moves_the_cursor() {
    let mut exarchate = Seeded::new();
    let child = AgentId::new(3);
    let born_to_hear = Line::Decision(Decision::Birth(Birth {
        child,
        actor: ROOT,
        started: Started {
            name: "ear".into(),
            ..born()
        },
        kind: BirthKind::Listener(Box::new(listening("a"))),
        system: "system".into(),
        rows: Vec::new(),
    }));
    drop(
        exarchate
            .log
            .append(born_to_hear, Some(&mut exarchate.context), AT)
            .unwrap(),
    );
    let heard = |cursor: Option<&str>| {
        let sender = LocalSender::Server {
            cursor: cursor.map(Into::into),
        };
        let text = "event".into();
        let post = LocalControl::Posted(LocalPost {
            sender,
            text,
            pictures: Vec::new(),
        });
        local(child, LocalRow::Control(post))
    };
    let at = |log: &Log| log.control(child).unwrap().listening().cloned();
    assert_eq!(at(&exarchate.log), Some(listening("a")));
    assert_eq!(
        exarchate
            .log
            .control(child)
            .unwrap()
            .mail()
            .pending()
            .count(),
        0
    );
    drop(exarchate.log.append(heard(Some("b")), None, AT).unwrap());
    assert_eq!(at(&exarchate.log), Some(listening("b")));
    drop(exarchate.log.append(heard(None), None, AT).unwrap());
    assert_eq!(at(&exarchate.log), None);
    exarchate.assert_refused(heard(Some("c")), "does not listen");

    let mut ledger = Ledger::new();
    let bytes = exarchate.dir.read(RECORD).unwrap();
    for line in bytes.split_inclusive(|&byte| byte == b'\n') {
        drop(ledger.read(line, |_, _| {}).unwrap());
    }
    assert_eq!(ledger.control(child), exarchate.log.control(child));
    let lineage = exarchate.log.node(child).unwrap().lineage;
    assert_eq!(lineage, Lineage::Listener { parent: ROOT });
}

fn forensic(agent: AgentId, row: Forensic) -> Line {
    local(agent, LocalRow::Authored(SideRow::Forensic(row).into()))
}

#[test]
fn spent_counts_each_request_without_an_end_as_unreported() {
    type Next = fn(&Seeded) -> Line;
    let prompt: Next = |exarchate| {
        let (turn, text) = (exarchate.context.next_id(), "more".into());
        let voice = crate::record::Voice::Human;
        let row = LocalTranscript::UserPrompt { turn, text, voice };
        local(ROOT, LocalRow::Authored(row.into()))
    };
    let answer: Next = |exarchate| {
        let row = LocalTranscript::AssistantMessage {
            turn: exarchate.context.next_id(),
            message: ChatMessage::assistant("done"),
            stop_reason: None,
            reply_author: None,
        };
        local(ROOT, LocalRow::Authored(row.into()))
    };
    let failure: Next = |_| {
        let error = ProviderError::Cancelled;
        forensic(CHILD, Forensic::ProviderError { error })
    };
    let close: Next = |exarchate| {
        let pre = exarchate.log.pre(AT);
        let closed = pre.close(CHILD, Cause::Ended, "closed".into());
        Line::Decision(closed.unwrap())
    };
    let resume: Next = |exarchate| Line::Decision(opening(exarchate, |_| {}));
    let cases: [(AgentId, &[Next], [u32; 2]); 5] = [
        (ROOT, &[prompt, answer], [0, 0]),
        (CHILD, &[failure], [0, 0]),
        (CHILD, &[close], [1, 1]),
        (ROOT, &[resume], [1, 1]),
        (CHILD, &[], [0, 1]),
    ];
    for (case, (agent, after, unreported)) in cases.into_iter().enumerate() {
        let mut exarchate = Seeded::new();
        let turn = exarchate.context.next_id();
        let (tuning, via) = (Tuning::default(), None);
        let asked = forensic(agent, Forensic::TurnStarted { turn, tuning, via });
        let _ = exarchate.log.append(asked, None, AT).unwrap();
        for next in after {
            let line = next(&exarchate);
            let _ = exarchate
                .log
                .append(line, Some(&mut exarchate.context), AT)
                .unwrap();
        }
        let ledger = &exarchate.log.ledger;
        let counted = [ledger.usage(), ledger.spent()].map(|usage| usage.unreported);
        assert_eq!(
            counted, unreported,
            "case {case}: the running total, and that at the end"
        );
    }
}

#[test]
fn a_post_is_not_told_to_an_ancestor_that_has_begun_afresh() {
    let mut exarchate = Seeded::new();
    let posting = Posting {
        id: PostingId(1),
        author: GRAND,
        mentions: [("main".into(), ROOT), ("peer".into(), AgentId::new(3))].into(),
        ..draft(Audience::Private, "hello")
    };
    let told = |log: &Log| {
        let line = log.pre(AT).post(&posting, Vec::new(), |_| true);
        let Decision::Post { to, .. } = line else {
            panic!("a post's line");
        };
        to
    };
    assert_eq!(told(&exarchate.log), [ROOT]);
    let clear = exarchate.log.pre(AT).clear(ROOT, exarchate.clear).unwrap();
    let line = Line::Decision(clear);
    drop(
        exarchate
            .log
            .append(line, Some(&mut exarchate.context), AT)
            .unwrap(),
    );
    let born = Line::Decision(helper(AgentId::new(3), ROOT, Vec::new()));
    drop(
        exarchate
            .log
            .append(born, Some(&mut exarchate.context), AT)
            .unwrap(),
    );
    assert_eq!(told(&exarchate.log), [AgentId::new(3)]);
}
