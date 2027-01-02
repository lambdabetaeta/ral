use super::*;
use crate::provider::Usage;
use crate::record::posting::{Posting, draft};
use crate::record::tests::{pending_post, post_line, sealed};
use crate::record::{
    AgentCommand, Audience, Authored, Birth, BirthKind, BlockKind, Blocks, Burst, Delta, Dismisser,
    End, Line, LocalControl, LocalPost, LocalRow, LocalSender, LocalTranscript, Locus, PostingId,
    PreState, Refusal, Schedule, ScheduleOrigin, SideRow, Token,
};
use crate::schedule::Cron;
use genai::chat::Binary;
use ral_core::data::datum::UnsignedInt;
use std::sync::Arc;

fn raw_append(dir: &OwnDir, bytes: &[u8]) {
    dir.append(RECORD).unwrap().write_all(bytes).unwrap();
}

fn control_line(log: &AgentLog, control: LocalControl) -> Commit {
    let rows = rows_of(NonEmpty::one(control), []);
    log.emitter()
        .exarchate()
        .write_rows(log.id(), rows, None)
        .unwrap()
}

fn stage_prompt(exarchate: &Arc<Exarchate>, id: AgentId, text: &str) -> PostId {
    let stage = Decision::Stage(NonEmpty::one((id, SeedKind::Prompt, text.into())));
    let mut appended = exarchate.write(stage, None).unwrap();
    PostId::of(&appended.commits.pop().unwrap())
}

/// The writer refuses it live, which cuts its root; a seal does not make it
/// valid, and a tear after it does not excuse it.
#[test]
fn replay_refuses_invalid_call_sequences_as_foreign_without_touching_the_file() {
    let batch = |ids: &[&str]| LocalTranscript::AssistantMessage {
        turn: 2,
        message: ChatMessage::assistant(ids.iter().map(|id| tool_call(id)).collect::<Vec<_>>()),
        stop_reason: None,
        reply_author: None,
    };
    let dispatched = |id: &str| LocalTranscript::ToolDispatched { id: id.into() };
    let result = |id: &str| {
        LocalTranscript::ToolResult(ToolResult {
            id: id.into(),
            content: "result".into(),
        })
    };
    let abc = || batch(&["a", "b", "c"]);
    let foreign = "is foreign protocol data";
    for (case, rows, reason) in [
        (
            "empty id",
            vec![batch(&[""])],
            "a tool call has an empty id",
        ),
        (
            "repeated id",
            vec![batch(&["a", "c", "a"])],
            "tool call id \"a\" is repeated",
        ),
        ("result out of order", vec![abc(), result("c")], foreign),
        (
            "result of another than the dispatched call",
            vec![abc(), dispatched("a"), result("c")],
            foreign,
        ),
        (
            "dispatch while dispatched",
            vec![abc(), dispatched("a"), dispatched("a")],
            foreign,
        ),
        (
            "dispatch out of order",
            vec![abc(), dispatched("c")],
            foreign,
        ),
        (
            "result after the last",
            vec![batch(&["a"]), result("a"), result("a")],
            foreign,
        ),
    ] {
        let mut log = fresh_root();
        log.append_user("where?".into(), Voice::Human).unwrap();
        let dir = log.context().dir().clone();
        let (last, accepted) = rows.split_last().unwrap();
        for row in accepted {
            drop(log.record_line(NonEmpty::one(row.clone().into())).unwrap());
        }
        let before = dir.read(RECORD).unwrap();
        let refused = log.record_line(NonEmpty::one(last.clone().into()));
        let told = refused.expect_err(case).to_string();
        assert!(told.contains(reason), "{case}: {told}");
        assert!(told.contains("no line was appended"), "{case}: {told}");
        assert_eq!(dir.read(RECORD).unwrap(), before, "{case}");
        let fault = log.emitter().fault().expect("the refusal cuts the root");
        assert_eq!(fault.to_string(), told, "{case}");

        let line = Line::Local {
            agent: log.id(),
            rows: NonEmpty::one(LocalRow::Authored(last.clone().into())),
        };
        raw_append(&dir, &commit_line(&line));
        raw_append(&dir, b"\n{torn");
        let image = dir.read(RECORD).unwrap();
        let error = scan(dir.open_update(RECORD).unwrap(), &dir).err();
        let error = error.expect(case).to_string();
        assert!(error.contains("refused line"), "{case}: {error}");
        assert!(error.contains(reason), "{case}: {error}");
        assert_eq!(dir.read(RECORD).unwrap(), image, "{case}");
    }
}

#[test]
fn scan_distinguishes_a_final_tear_from_foreign_or_interior_damage() {
    let row = |text: &str| {
        let row = SideRow::from(Forensic::SystemNote { text: text.into() });
        commit_line(&Line::Local {
            agent: AgentId::new(0),
            rows: NonEmpty::one(LocalRow::Authored(row.into())),
        })
    };
    // A sealed line of the right length whose bytes are not all on disk.
    let whole = String::from_utf8(row("alpha")).unwrap();
    let unsealed = whole.replace("alpha", "gamma") + "\n";
    let interior = format!("{unsealed}{whole}\n");
    for (tail, is_tear) in [
        (b"{torn".as_slice(), true),
        (b"{torn}\n".as_slice(), true),
        (unsealed.as_bytes(), true),
        (b"[1]\n".as_slice(), false),
        (b"{torn}\n[1]\n".as_slice(), false),
        (interior.as_bytes(), false),
    ] {
        let log = fresh_root();
        let dir = log.context().dir();
        let prefix = dir.read(RECORD).unwrap();
        raw_append(dir, tail);
        let image = dir.read(RECORD).unwrap();
        let tree = scan(dir.open_update(RECORD).unwrap(), dir);
        assert_eq!(dir.read(RECORD).unwrap(), image);
        if is_tear {
            let offset = prefix.len();
            assert_eq!(
                tree.unwrap().tear(),
                Some((offset as u64, image.len() as u64))
            );
            drop(recover(dir, &options(None)));
            let recovered = dir.read(RECORD).unwrap();
            assert_eq!(&recovered[..offset], prefix);
            assert!(scanned(dir).tear().is_none());
            assert!(dir.stat("record.jsonl.crash").is_none(), "no tear is kept");
            raw_append(dir, tail);
            drop(recover(dir, &options(None)));
            assert_eq!(dir.read(RECORD).unwrap(), recovered);
        } else {
            assert!(
                tree.is_err(),
                "foreign data and interior damage are not tears"
            );
        }
    }
}

#[test]
fn an_empty_or_torn_published_head_and_an_old_sealed_body_refuse_read_only() {
    let old = r#"{"at_unix_ms":0,"records":[{"Control":"job_opened"}]}"#;
    let sealed = sealed(old);
    for bytes in [b"".as_slice(), b"{head".as_slice(), sealed.as_bytes()] {
        let dir = fixture_dir("damaged-head");
        drop(
            dir.write_new(RECORD, bytes, ral_core::path::Visibility::Private)
                .unwrap(),
        );
        let refused = scan(dir.open_update(RECORD).unwrap(), &dir).err().unwrap();
        let foreign = refused.to_string().contains("written by another version");
        assert_eq!(foreign, bytes == sealed.as_bytes(), "{refused}");
        assert_eq!(dir.read(RECORD).unwrap(), bytes);
    }
}

#[test]
fn admission_refuses_two_roots_headless_and_one_name_twice() {
    let root = fresh_root();
    let exarchate = root.emitter().exarchate();
    let new = LocalControl::Posted(LocalPost {
        sender: LocalSender::Command(AgentCommand::New { name: None }),
        text: "/new".into(),
        pictures: Vec::new(),
    });
    let command = PostId::of(&control_line(&root, new));
    let started = scanned(root.context().dir())
        .replay
        .head(root.id())
        .started
        .clone();
    let second = Decision::Birth(Birth {
        child: AgentId::new(1),
        actor: root.id(),
        started,
        kind: BirthKind::New { command },
        system: String::new(),
        rows: Vec::new(),
    });
    drop(exarchate.write(second, None).unwrap());
    for (headless, reason) in [
        (true, "exactly one open agent that answers to you, not 2"),
        (false, "both hold the open name"),
    ] {
        let mut options = options(Some((SeedKind::Prompt, "go on".into())));
        options.headless = headless;
        let mut tree = scanned(root.context().dir());
        let refused = admit(&mut tree, &options, |_, _| Ok(())).err().unwrap();
        assert!(refused.to_string().contains(reason), "{refused}");
    }
}

#[test]
fn a_staged_prompt_is_reused_or_imported_once() {
    let root = fresh_root();
    let first = stage_prompt(root.emitter().exarchate(), root.id(), "old prompt");
    let dir = root.context().dir();
    let (exarchate, _, seeds) =
        recover(dir, &options(Some((SeedKind::Prompt, "old prompt".into()))));
    assert_eq!(seeds, [(root.id(), first)]);
    let state = exarchate.control(root.id());
    assert!(state.mail().post(first).is_some());
    assert_eq!(state.mail().life(), Life::Idle);

    let (exarchate, contexts, seeds) =
        recover(dir, &options(Some((SeedKind::Prompt, "new prompt".into()))));
    let [(seeded, staged)] = seeds[..] else {
        panic!("one staged seed")
    };
    assert_eq!(seeded, root.id());
    assert_ne!(staged, first);
    let state = exarchate.control(root.id());
    assert_eq!(state.mail().life(), Life::Interrupted);
    assert!(state.mail().post(first).is_none());
    assert_eq!(
        state.mail().post(staged).map(|post| post.text.as_str()),
        Some("new prompt")
    );
    let imported = contexts[&root.id()].rendered();
    assert_eq!(
        imported
            .iter()
            .filter(|m| m
                .content
                .first_text()
                .is_some_and(|t| t.contains("old prompt")))
            .count(),
        1
    );
}

#[test]
fn a_missed_booking_is_imported_once_and_interrupts_nothing() {
    let root = fresh_root();
    let id = root.id();
    let missed = LocalControl::Scheduled {
        label: "check".into(),
        schedule: Schedule {
            prompt: "check the meter".into(),
            trigger: "once".into(),
            cron: None,
            next_unix_ms: 1,
            fires: 0,
            origin: ScheduleOrigin::Agent,
        },
    };
    drop(control_line(&root, missed));
    let dir = root.context().dir();
    let (exarchate, contexts, _) = recover(dir, &options(None));
    let state = exarchate.control(id);
    assert!(state.schedules().is_empty());
    assert!(state.mail().pending().next().is_none());
    assert_eq!(state.mail().life(), Life::Idle);
    let context = contexts[&id].rendered();
    let note = context.last().unwrap().content.first_text().unwrap();
    assert_eq!(note.matches("check the meter").count(), 1);
    assert!(note.contains("missed at"));
    let written = exarchate.written().unwrap();
    let (retry, _, _) = recover(dir, &options(None));
    assert_eq!(retry.written().unwrap(), written);
}

/// It stays dismissed, its timer and its unread mail untouched by that; but the post of its parent,
/// for which a crash left no line, wakes it unless the person's word stands.
#[test]
fn a_dismissed_helper_is_resumed_dismissed_and_woken_only_by_a_post_that_may() {
    for (person, told) in [(true, false), (true, true), (false, false), (false, true)] {
        let root = fresh_root();
        let child = mnemon(&root, AgentId::new(1));
        let (dir, parent, id) = (root.context().dir(), root.id(), child.id());
        let booked = LocalControl::Scheduled {
            label: "check".into(),
            schedule: Schedule {
                prompt: "check the meter".into(),
                trigger: "once".into(),
                cron: None,
                next_unix_ms: 1,
                fires: 0,
                origin: ScheduleOrigin::Agent,
            },
        };
        drop(control_line(&child, booked));
        drop(control_line(&child, posted(LocalSender::Surface)));
        let by = if person {
            by_person()
        } else {
            let rows = Vec::new();
            Dismisser::Agent {
                agent: parent,
                rows,
            }
        };
        let exarchate = root.emitter().exarchate();
        let build = |pre: &PreState<'_>| pre.dismiss(by, id, "dismissed".into());
        drop(exarchate.write_built(id, None, 1, build).unwrap());

        let options = options(None);
        let mut tree = scanned(dir);
        let mut admitted = admit(&mut tree, &options, |_, _| Ok(())).unwrap();
        let posting = Posting {
            id: PostingId(1),
            author: parent,
            mentions: [("child".into(), id)].into(),
            ..draft(Audience::Private, "@child go on")
        };
        admitted.posts.extend(told.then_some(posting));
        let outcomes = ready(&tree);
        let planned = plan(tree, admitted, &options, &outcomes, None, None).unwrap();
        let recovered = planned.commit().unwrap();
        let state = recovered.log.control(id).unwrap();
        let (woken, by_person) = (told && !person, person);
        let life = if woken {
            Life::Interrupted
        } else {
            Life::Dismissed { by_person }
        };
        assert_eq!(state.mail().life(), life, "{person} {told}");
        assert_eq!(state.schedules().is_empty(), woken, "{person} {told}");
    }
}

#[test]
fn closing_a_helper_in_flight_patches_its_resident_call_without_a_result() {
    let root = fresh_root();
    let mut child = mnemon(&root, AgentId::new(1));
    child
        .append_user("do something".into(), Voice::Peer)
        .unwrap();
    child
        .append_assistant(assistant_with_tool("in-flight"), None, None)
        .unwrap();
    let _ = child
        .record_line(NonEmpty {
            first: LocalTranscript::ToolDispatched {
                id: "in-flight".into(),
            }
            .into(),
            rest: vec![Authored::Side(
                ViewEvent::ToolCall {
                    tool: RAL_TOOL.into(),
                    cmd: "pwd".into(),
                    summary: Some("where".into()),
                }
                .into(),
            )],
        })
        .unwrap();
    let dir = root.context().dir();
    let (actor, helper) = (root.id(), child.id());
    let slices = root
        .emitter()
        .exarchate()
        .write_built(actor, None, crate::app::now_unix_ms(), |pre| {
            pre.close(helper, Cause::Ended, "closed".into())
        })
        .unwrap();
    let [child_slice, root_slice] = slices.commits.as_slice() else {
        panic!("two slices")
    };
    assert_eq!(
        (child_slice.agent(), root_slice.agent()),
        (child.id(), root.id())
    );
    assert!(
        child_slice.records().first.locus().seq().index()
            < root_slice.records().first.locus().seq().index()
    );

    let prefix = scanned(dir);
    assert!(!prefix.replay.forest().get(child.id()).unwrap().is_open());
    assert!(prefix.replay.context(child.id()).is_none());
    let mut blocks = Blocks::<()>::default();
    let mut patched = None;
    for row in prefix.records(child.id()).unwrap() {
        let row = row.unwrap();
        assert!(!matches!(
            row.value(),
            Record::Transcript(Transcript::ToolResult(_))
        ));
        let (delta, _) = blocks.step(&row);
        if matches!(row.value(), Record::Control(Control::SessionClosed)) {
            patched = Some(delta);
        }
    }
    assert!(matches!(patched, Some(Delta::Patched(_))));
    let call = blocks
        .blocks()
        .iter()
        .filter_map(|block| {
            if let BlockKind::Burst(burst) = block.kind() {
                Some(burst)
            } else {
                None
            }
        })
        .flat_map(Burst::calls)
        .find(|call| call.intent() == "where")
        .unwrap();
    assert_eq!(call.verdict(), Some(Verdict::of("", true)));
}

#[test]
fn recovery_preserves_narrowing_and_only_records_a_changed_system() {
    let dir = fixture_dir("model-resume");
    let log = starting(&dir, "same", RecordedGrants::default());
    drop(control_line(
        &log,
        LocalControl::WindowNarrowed {
            model: "model".into(),
            context_window: 100,
        },
    ));
    let state = log.emitter().exarchate().control(log.id());
    for text in ["same", "changed", "changed"] {
        let (exarchate, _, _) = recover_with(&dir, &options(None), |outcomes| {
            let prepared = Outcome::Ready {
                selected: Box::new(state.model().selected().clone()),
                system: text.into(),
            };
            let _ = outcomes.insert(log.id(), prepared);
        });
        assert_eq!(exarchate.control(log.id()).model().window(), Some(100));
    }
    let before = scanned(&dir);
    let systems: Vec<_> = before
        .records(log.id())
        .unwrap()
        .map(|r| r.unwrap().into_value())
        .filter_map(|r| {
            if let Record::Transcript(Transcript::System { text }) = r {
                Some(text)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(systems, ["same", "changed"]);
}

#[test]
fn binary_reads_are_total_metadata_and_grep_never_reads_payloads() {
    let mut log = fresh_root();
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
    log.append_user("parts".into(), Voice::Human).unwrap();
    log.append_assistant(ChatMessage::assistant(parts), None, None)
        .unwrap();
    complete_round(&mut log, "next", "done");
    let check = |ctx: &Context| {
        let read = ctx.read_transcript(Span::single(2)).unwrap();
        let parts = &read[0].messages[0].parts;
        assert_eq!(parts.len(), fixtures.len() + 2);
        for (index, (_, expected)) in fixtures.iter().enumerate() {
            assert!(
                matches!(&parts[index + 1], TranscriptPart::Binary { content_type, name, bytes }
                if content_type == "application/octet-stream" && name == &format!("part-{index}") && bytes.0 == *expected)
            );
        }
        assert!(
            matches!(parts.last(), Some(TranscriptPart::Binary { content_type, name, bytes: UnsignedInt(0) })
            if content_type == "image/png" && name == "remote.png")
        );
        let over = Some(Span::single(2));
        let answer = ctx.grep_transcript(&regex("needle"), over).unwrap();
        assert_eq!(answer.total.0, 1);
        assert_eq!(answer.hits[0].text, "needle next to malformed attachment");
        assert_eq!(
            ctx.grep_transcript(&regex("=|Zg|Zm|https://|part-"), over)
                .unwrap()
                .total
                .0,
            0
        );
    };
    check(log.context());
    gist_and_fold(&mut log, &[(2, 2, "parts")]);
    check(log.context());
    check(&read_context(&log));
}

/// An exarchate being written, beside everything its writer keeps in memory.
struct Live {
    dir: TestDir,
    exarchate: Arc<Exarchate>,
    logs: BTreeMap<AgentId, AgentLog>,
    lines: u64,
    /// Published rows after the start line.
    rows: Vec<(AgentId, Locus)>,
}

const AT: u64 = 1_000;

fn usage_row() -> SideRow {
    Forensic::UsageDelta {
        usage: Usage {
            input: 3,
            output: 5,
            ..Usage::default()
        },
        generation: None,
        provider: None,
    }
    .into()
}

fn started_as(name: &str) -> Started {
    Started {
        name: name.into(),
        selected: ModelSelection::for_test("model"),
        grants: RecordedGrants::default(),
        began: None,
    }
}

fn by_person() -> Dismisser {
    let window = Token::mint().unwrap();
    Dismisser::Person { window, action: 1 }
}

fn posted(sender: LocalSender) -> LocalControl {
    LocalControl::Posted(LocalPost {
        sender,
        text: "input".into(),
        pictures: Vec::new(),
    })
}

impl Live {
    fn start() -> Self {
        let dir = fixture_dir("scan-parity-every-variant");
        let started = started_as("main");
        let (exarchate, birth) = Exarchate::start(
            &dir,
            &SessionScope::default(),
            Decision::Start {
                started: started.clone(),
                tools: true,
                place: None,
                returns: false,
                machine: false,
                system: "sys".into(),
            },
        )
        .unwrap();
        let root = AgentLog::born(
            exarchate.emitter(birth.agent()),
            &dir,
            &started,
            &birth,
            None,
        );
        let mut live = Self {
            logs: BTreeMap::from([(root.id(), root)]),
            dir,
            exarchate,
            lines: 0,
            rows: Vec::new(),
        };
        live.check();
        live
    }

    /// The file is a prefix of one line more than the last: `scan` accepts it
    /// and rebuilds what the writer holds.
    fn check(&mut self) {
        let tree = scanned(&self.dir);
        self.lines += 1;
        assert_eq!(
            tree.replay.written().commit,
            self.lines,
            "a step writes one line"
        );
        assert!(tree.tear().is_none());
        assert_eq!(self.exarchate.written().unwrap(), tree.replay.written());
        for (id, node) in tree.replay.forest().iter() {
            let ended = match node.end {
                End::Open => None,
                End::Closed(line) => Some(line),
            };
            assert!(self.exarchate.last(id).is_ok(), "head of agent {id}");
            assert_eq!(self.exarchate.closed_at(id), ended, "end of agent {id}");
            assert_eq!(
                self.exarchate.subtree(id),
                tree.replay.forest().subtree(id),
                "subtree of agent {id}"
            );
        }
        for (id, _) in tree.replay.forest().iter() {
            assert_eq!(
                self.exarchate.control(id),
                *tree.replay.control(id),
                "control state of agent {id} after line {}",
                self.lines
            );
            match tree.replay.context(id) {
                Some(scanned) => {
                    let when = format!("of agent {id} after line {}", self.lines);
                    assert_same_context(self.logs[&id].context(), scanned, &when);
                }
                None => assert!(!tree.replay.forest().get(id).unwrap().is_open()),
            }
        }
        assert_eq!(
            format!("{:?}", tree.replay.usage()),
            format!("{:?}", self.exarchate.usage()),
            "usage after line {}",
            self.lines
        );
    }

    /// Keep the slice's rows.
    fn published(&mut self, commit: &Commit) {
        let rows = commit.records().iter();
        self.rows
            .extend(rows.map(|row| (row.agent(), row.locus().clone())));
    }

    fn pending(&self, agent: AgentId, wanted: impl Fn(&Sender) -> bool) -> PostId {
        pending_post(&self.exarchate.control(agent), wanted)
    }

    /// Write `decision` through the log, then hold the agents it births.
    /// `context` names the agent whose transcript the line needs.
    fn decide(&mut self, decision: Decision, context: Option<AgentId>) {
        self.decide_by(AgentId::new(0), |_| Ok(decision), context);
    }

    /// As [`Self::decide`], for a decision built from the state before it.
    fn decide_by(
        &mut self,
        agent: AgentId,
        build: impl FnOnce(&PreState<'_>) -> Result<Decision, Refusal>,
        context: Option<AgentId>,
    ) {
        let context = match context {
            Some(id) => self.logs.get_mut(&id).map(AgentLog::context_mut),
            None => None,
        };
        let mut inherits_from = None;
        let build = |pre: &PreState<'_>| {
            let decision = build(pre)?;
            if let Decision::Birth(birth) = &decision {
                inherits_from = birth.inherits_from();
            }
            Ok(decision)
        };
        let written = self
            .exarchate
            .write_built(agent, context, AT, build)
            .unwrap();
        for commit in written.commits {
            self.published(&commit);
            let agent = commit.agent();
            if !self.logs.contains_key(&agent) {
                let Record::Control(Control::SessionStarted { started, .. }) =
                    commit.records().first.value()
                else {
                    panic!("a birth opens with its head")
                };
                let log = AgentLog::born(
                    self.exarchate.emitter(agent),
                    &self.dir,
                    started,
                    &commit,
                    inherits_from.map(|actor| self.logs[&actor].context()),
                );
                drop(self.logs.insert(agent, log));
            }
        }
        self.check();
    }

    fn local(&mut self, agent: AgentId, control: LocalControl) -> PostId {
        let rows = rows_of(NonEmpty::one(control), []);
        let commit = self.exarchate.write_rows(agent, rows, None).unwrap();
        self.published(&commit);
        self.check();
        PostId::of(&commit)
    }

    fn log(&mut self, agent: AgentId, act: impl FnOnce(&mut AgentLog)) {
        act(self.logs.get_mut(&agent).unwrap());
        self.check();
    }

    fn take_first(&mut self, agent: AgentId) {
        let first = self
            .exarchate
            .control(agent)
            .mail()
            .pending()
            .next()
            .unwrap()
            .0;
        self.local(
            agent,
            LocalControl::Taken {
                posts: NonEmpty::one(first),
            },
        );
    }

    fn spawn(&mut self, parent: AgentId, child: AgentId) {
        let spawn = Decision::Birth(Birth {
            child,
            actor: parent,
            started: started_as("helper"),
            kind: BirthKind::Helper {
                task: "task".into(),
                memory: Memory::Mnemon,
            },
            system: String::new(),
            rows: vec![usage_row()],
        });
        self.decide(spawn, None);
    }
}

/// Every kind of decision, and some local lines, written through the log to a
/// real file. After each line, the file is a prefix that `scan` accepts, and
/// the scan equals what the writer holds.
#[test]
fn scan_agrees_with_the_writer_after_every_line_of_every_decision() {
    let [root, h1, h2, h3, h4, h5, h6, h7, r1, r2] =
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9].map(AgentId::new);
    let mut live = Live::start();
    live.log(root, |log| {
        log.append_user("one".into(), Voice::Human).unwrap();
    });
    live.log(root, |log| {
        log.append_assistant(ChatMessage::assistant("answer"), None, None)
            .unwrap();
    });
    live.local(root, posted(LocalSender::Human));
    live.log(root, |log| {
        drop(log.emitter().emit(usage_row()).unwrap());
    });

    for helper in [h1, h2, h3, h4, h5, h6] {
        live.spawn(root, helper);
    }
    let message = post_line(root, vec![h2], vec![usage_row()]);
    live.decide(message, None);

    live.take_first(h1);
    live.decide_by(h1, |pre| pre.pay_stopped(h1), None);
    live.decide_by(h1, |pre| pre.close(h1, Cause::Ended, "closed".into()), None);
    live.decide_by(h6, |pre| pre.close(h6, Cause::Ended, "closed".into()), None);
    live.decide_by(
        root,
        |pre| {
            let rows = vec![usage_row()];
            pre.dismiss(Dismisser::Agent { agent: root, rows }, h2, String::new())
        },
        None,
    );
    live.decide(post_line(root, vec![h2], Vec::new()), None);
    live.decide_by(
        h2,
        |pre| pre.dismiss(by_person(), h2, "dismissed".into()),
        None,
    );

    let booking = LocalControl::Scheduled {
        label: "cron".into(),
        schedule: Schedule {
            prompt: "check".into(),
            trigger: "every minute".into(),
            cron: Some(Cron::parse("* * * * *").unwrap()),
            next_unix_ms: 1,
            fires: 0,
            origin: ScheduleOrigin::Agent,
        },
    };
    live.local(root, booking);
    for _ in 0..2 {
        live.decide_by(root, |pre| pre.fire(root, "cron"), None);
    }
    let stage = Decision::Stage(NonEmpty::one((root, SeedKind::Prompt, "again".into())));
    live.decide(stage, None);

    let new = live.local(
        root,
        posted(LocalSender::Command(AgentCommand::New { name: None })),
    );
    let hatch = Decision::Birth(Birth {
        child: r1,
        actor: root,
        started: started_as("new"),
        kind: BirthKind::New { command: new },
        system: "sys".into(),
        rows: Vec::new(),
    });
    live.decide(hatch, None);
    let branch = live.local(
        root,
        posted(LocalSender::Command(AgentCommand::Branch { name: None })),
    );
    let hatch = Decision::Birth(Birth {
        child: r2,
        actor: root,
        started: started_as("branch"),
        kind: BirthKind::Branch { command: branch },
        system: "sys".into(),
        rows: vec![usage_row()],
    });
    live.decide(hatch, None);
    let stage = Decision::Stage(NonEmpty {
        first: (r1, SeedKind::Continue, "carry on".into()),
        rest: vec![(r2, SeedKind::Prompt, "go".into())],
    });
    live.decide(stage, None);
    live.take_first(r2);
    live.decide_by(r2, |pre| pre.pay_stopped(r2), None);

    live.take_first(h5);
    let reopen = |live: &mut Live, agent| {
        let history = live.logs[&agent].context().clone();
        live.decide_by(
            agent,
            |pre| {
                pre.open(
                    &history,
                    None,
                    "resumed".into(),
                    String::new(),
                    Vec::new(),
                    "restarted".into(),
                )
            },
            Some(agent),
        );
    };
    for agent in [h2, h5, r1] {
        reopen(&mut live, agent);
    }

    live.decide_by(root, |pre| pre.rebind(root, "rebound".into()), Some(root));
    live.spawn(root, h7);
    let command = live.local(root, posted(LocalSender::Command(AgentCommand::Clear)));
    live.decide_by(root, |pre| pre.clear(root, command), Some(root));
    let seed = live.pending(root, |sender| matches!(sender, Sender::Seed(_)));
    let history = live.logs[&root].context().clone();
    live.decide_by(
        root,
        |pre| {
            pre.open(
                &history,
                Some(seed),
                "resumed".into(),
                String::new(),
                vec![usage_row()],
                "restarted".into(),
            )
        },
        Some(root),
    );

    let tree = scanned(&live.dir);
    for id in [root, h1, h2, h3, h4, h5, h6, h7, r1, r2] {
        let read: Vec<_> = tree
            .records(id)
            .unwrap()
            .map(|row| row.unwrap())
            .map(|row| (row.agent(), row.locus().clone()))
            .collect();
        assert!(read.iter().all(|(agent, _)| *agent == id));
        for row in live.rows.iter().filter(|(agent, _)| *agent == id) {
            assert!(read.contains(row), "agent {id} reads its row {row:?}");
        }
    }
}
