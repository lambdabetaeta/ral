use super::*;
use crate::bus::{InheritanceSeeds, Publisher};
use crate::provider::Usage;
use crate::record::tests::pending_post;
use crate::record::{
    Authored, BlockKind, Blocks, Burst, Delta, End, Forest, Line, LocalControl, LocalPost,
    LocalRow, LocalSender, LocalTranscript, Pre, Presentation, Refusal, Schedule, ScheduleOrigin,
    Sum,
};
use genai::chat::Binary;
use std::sync::Arc;

fn raw_append(dir: &OwnDir, bytes: &[u8]) {
    dir.append(RECORD).unwrap().write_all(bytes).unwrap();
}

fn raw_record(dir: &OwnDir, line: &Line) {
    let mut bytes = commit_line(line);
    bytes.push(b'\n');
    raw_append(dir, &bytes);
}

fn post_for(log: &AgentLog, state: &mut ControlState, sender: LocalSender, text: &str) -> PostId {
    let line = log
        .seam()
        .local(
            rows_of(
                NonEmpty::one(LocalControl::Posted(LocalPost {
                    sender,
                    text: text.into(),
                })),
                [],
            ),
            Some(state),
            None,
            None,
        )
        .unwrap();
    PostId::of(&line)
}

fn stage_prompt(run: &Arc<Run>, id: AgentId, state: &mut ControlState, text: &str) -> PostId {
    let stage = Decision::Stage(NonEmpty::one((id, SeedKind::Prompt, text.into())));
    let mut appended = run.decide(stage, [(id, state)], None, None).unwrap();
    PostId::of(&appended.commits.pop().unwrap())
}

#[test]
fn live_slices_and_blocks_match_the_scanned_prefix() {
    let dir = fixture_dir("scan-parity");
    let (mut root, mut state) = founding(&dir, "sys", RecordedGrants::default());
    let id = root.id();
    let child = mnemon(&root, AgentId::new(1));
    root.append_user(
        "question".into(),
        None,
        Voice::Human,
        Some("preface".into()),
    )
    .unwrap();
    let post = post_for(
        &root,
        &mut state,
        LocalSender::Human { preface: None },
        "steer",
    );
    drop(
        root.seam()
            .local(
                rows_of(
                    NonEmpty::one(LocalControl::Taken {
                        posts: NonEmpty::one(post),
                    }),
                    [],
                ),
                Some(&mut state),
                None,
                None,
            )
            .unwrap(),
    );
    root.append_steering("steer".into(), Voice::Human, None)
        .unwrap();
    root.append_assistant(ChatMessage::assistant("answer"), None)
        .unwrap();
    let mut live = Blocks::<()>::new();
    let live_rows: Vec<_> = commits(root.seam())
        .into_iter()
        .flat_map(Commit::into_records)
        .collect();
    for row in &live_rows {
        drop(live.try_step(row).unwrap());
    }
    let tree = scanned(&dir);
    let snapshot = tree.snapshot(id).unwrap();
    let disk = snapshot
        .records()
        .unwrap()
        .collect::<io::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        disk.iter()
            .map(|r| (r.agent(), r.locus()))
            .collect::<Vec<_>>(),
        live_rows
            .iter()
            .map(|r| (r.agent(), r.locus()))
            .collect::<Vec<_>>()
    );
    assert!(disk.iter().all(|r| r.agent() != child.id()));
    let mut folded = Blocks::<()>::new();
    for row in &disk {
        drop(folded.try_step(row).unwrap());
    }
    assert_eq!(folded.last_input(), live.last_input());
    assert_eq!(
        folded.prompts().collect::<Vec<_>>(),
        live.prompts().collect::<Vec<_>>()
    );
    assert_eq!(tree.agents[&id].control, state);
    assert_eq!(
        tree.agents[&id].last_activity,
        disk.last().unwrap().at_unix_ms()
    );
    assert_eq!(
        tree.agents[&id]
            .context
            .as_ref()
            .unwrap()
            .transcript_index(),
        root.context().transcript_index()
    );
}

#[test]
fn invalid_transcript_is_refused_before_append_and_as_a_sealed_line_at_scan() {
    let mut agent = fresh_root();
    let path = agent.context().run_dir().clone();
    let before = path.read(RECORD).unwrap();
    let forbidden = LocalTranscript::ToolDispatched {
        id: "unsolicited".into(),
    };
    assert!(matches!(
        agent.record_line(NonEmpty::one(forbidden.clone().into())),
        Err(Unavailable::Ended)
    ));
    assert_eq!(path.read(RECORD).unwrap(), before);
    let refusal = agent
        .seam()
        .fault()
        .expect("the refused line cuts its root");
    assert!(matches!(refusal.cause(), Cause::Refused(_)));

    raw_record(
        &path,
        &Line::Local {
            agent: agent.id(),
            rows: NonEmpty::one(LocalRow::Authored(forbidden.into())),
        },
    );
    let malformed = path.read(RECORD).unwrap();
    let error = scan(path.open_update(RECORD).unwrap(), &path)
        .err()
        .expect("a valid seal is not a valid decision");
    assert!(error.to_string().contains("refused line 2"), "{error}");
    assert_eq!(path.read(RECORD).unwrap(), malformed);
    assert!(path.stat("record.jsonl.crash").is_none());
}

#[test]
fn scan_distinguishes_a_final_tear_from_foreign_or_interior_damage() {
    for (tail, can_quarantine) in [
        (b"{torn".as_slice(), true),
        (b"{torn}\n".as_slice(), true),
        (b"[1]\n".as_slice(), false),
        (b"{torn}\n[1]\n".as_slice(), false),
    ] {
        let log = fresh_root();
        let dir = log.context().run_dir();
        let prefix = dir.read(RECORD).unwrap();
        raw_append(dir, tail);
        let image = dir.read(RECORD).unwrap();
        let tree = scan(dir.open_update(RECORD).unwrap(), dir);
        assert!(dir.stat("record.jsonl.crash").is_none());
        assert_eq!(dir.read(RECORD).unwrap(), image);
        if can_quarantine {
            let mut tree = tree.unwrap();
            let offset = prefix.len();
            assert_eq!(tree.tear, Some((offset as u64, image.len() as u64)));
            tree.quarantine(dir).unwrap();
            assert_eq!(dir.read(RECORD).unwrap(), prefix);
            let archive = dir.dir("record.jsonl.crash").unwrap();
            assert_eq!(archive.read(&offset.to_string()).unwrap(), tail);
            raw_append(dir, tail);
            scanned(dir).quarantine(dir).unwrap();
            assert_eq!(
                archive.list().unwrap().len(),
                1,
                "retry reuses the same artifact"
            );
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
    let sealed = format!(
        "{{\"sum\":\"{}\",\"commit\":{old}}}\n",
        Sum::of(old.as_bytes())
    );
    for bytes in [b"".as_slice(), b"{head".as_slice(), sealed.as_bytes()] {
        let dir = fixture_dir("damaged-head");
        drop(
            dir.publish(RECORD, bytes, ral_core::path::Visibility::Private)
                .unwrap(),
        );
        assert!(scan(dir.open_update(RECORD).unwrap(), &dir).is_err());
        assert_eq!(dir.read(RECORD).unwrap(), bytes);
        assert!(dir.stat("record.jsonl.crash").is_none());
    }
}

#[test]
fn recovery_pays_a_helper_once_and_imports_its_report_in_the_parent() {
    let root = fresh_root();
    let child = mnemon(&root, AgentId::new(1));
    let dir = root.context().run_dir();
    let mut tree = scanned(dir);
    let control = &mut tree.agents.get_mut(&child.id()).unwrap().control;
    let task = control.mail().pending().next().unwrap().0;
    drop(
        child
            .seam()
            .local(
                rows_of(
                    NonEmpty::one(LocalControl::Taken {
                        posts: NonEmpty::one(task),
                    }),
                    [],
                ),
                Some(control),
                None,
                None,
            )
            .unwrap(),
    );
    let mut tree = scanned(dir);
    let activity = tree.agents[&child.id()].last_activity;
    let mut request = options(Some((
        SeedKind::Continue,
        "Carry on where you left off.".into(),
    )));
    request.headless = true;
    request.now = activity + 5;
    let plan = admit(&mut tree, request).unwrap();
    assert_eq!(plan.stage.len(), 1);
    assert_eq!(plan.stage[0].0, root.id());
    let (run, agents) = reconcile_tree(dir, tree, &plan, &BTreeMap::new());
    assert_eq!(agents[&root.id()].control.mail().life(), Life::Interrupted);
    assert!(agents[&root.id()].control.mail().pending().next().is_none());
    assert!(matches!(
        agents[&child.id()].control.mail().status(),
        Some((_, Status::Failed(Cause::Restarted)))
    ));
    let parent = &agents[&root.id()].context.as_ref().unwrap().rendered();
    assert!(parent.iter().any(|m| {
        m.content
            .first_text()
            .is_some_and(|t| t.contains("report from agent 1"))
    }));
    let written = run.written().unwrap();
    let mut retry = scanned(dir);
    assert_eq!(retry.agents[&child.id()].last_activity, activity);
    let retry_plan = admit(&mut retry, options(None)).unwrap();
    let (run, _) = reconcile_tree(dir, retry, &retry_plan, &BTreeMap::new());
    assert_eq!(
        run.written().unwrap(),
        written,
        "a second opening owes no additional line"
    );
}

#[test]
fn a_staged_prompt_is_reused_or_imported_once() {
    let (root, mut state) = AgentLog::for_test(AgentId::new(0), "model").unwrap();
    let first = stage_prompt(root.seam().run(), root.id(), &mut state, "old prompt");
    let dir = root.context().run_dir();
    let mut tree = scanned(dir);
    let plan = admit(
        &mut tree,
        options(Some((SeedKind::Prompt, "old prompt".into()))),
    )
    .unwrap();
    assert_eq!(plan.reserved.get(&root.id()), Some(&first));
    assert_eq!(plan.stage, [] as [(AgentId, SeedKind, String); 0]);
    let (_, mut agents) = reconcile_tree(dir, tree, &plan, &BTreeMap::new());
    let agent = agents.remove(&root.id()).unwrap();
    assert!(agent.control.mail().post(first).is_some());
    assert_eq!(agent.control.mail().life(), Life::Idle);

    let mut tree = scanned(dir);
    let plan = admit(
        &mut tree,
        options(Some((SeedKind::Prompt, "new prompt".into()))),
    )
    .unwrap();
    assert!(plan.reserved.is_empty());
    assert_eq!(
        plan.stage,
        [(root.id(), SeedKind::Prompt, "new prompt".into())]
    );
    let (_, agents) = reconcile_tree(dir, tree, &plan, &BTreeMap::new());
    let agent = &agents[&root.id()];
    assert_eq!(agent.control.mail().life(), Life::Interrupted);
    assert!(agent.control.mail().post(first).is_none());
    let imported = agent.context.as_ref().unwrap().rendered();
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
fn read_only_admission_leaves_seed_and_booking_intact() {
    let (log, mut state) = AgentLog::for_test(AgentId::new(0), "model").unwrap();
    let _ = stage_prompt(log.seam().run(), log.id(), &mut state, "do something");
    let first = LocalControl::Scheduled {
        label: "cron".into(),
        schedule: Schedule {
            prompt: "check".into(),
            trigger: "soon".into(),
            cron: Some("0 0 * * *".into()),
            next_unix_ms: 5,
            fires: 0,
            origin: ScheduleOrigin::Agent,
        },
    };
    drop(
        log.seam()
            .local(
                rows_of(NonEmpty::one(first), []),
                Some(&mut state),
                None,
                None,
            )
            .unwrap(),
    );
    let dir = log.context().run_dir();
    let before = dir.read(RECORD).unwrap();
    let mut tree = scanned(dir);
    let mut no_seed = options(None);
    no_seed.headless = true;
    assert!(admit(&mut tree, no_seed).is_err());
    assert_eq!(dir.read(RECORD).unwrap(), before);
    assert!(dir.stat("record.jsonl.crash").is_none());
}

#[test]
fn recovery_discards_a_spent_reset_wakeup_but_imports_one_missed_booking() {
    let (root, mut state) = AgentLog::for_test(AgentId::new(0), "model").unwrap();
    let schedule = |origin, prompt: &str| Schedule {
        prompt: prompt.into(),
        trigger: "once".into(),
        cron: None,
        next_unix_ms: 1,
        fires: 0,
        origin,
    };
    for (label, booking) in [
        (
            "reset",
            schedule(ScheduleOrigin::ProviderReset, "old reset notice"),
        ),
        ("check", schedule(ScheduleOrigin::Agent, "check the meter")),
    ] {
        drop(
            root.seam()
                .local(
                    rows_of(
                        NonEmpty::one(LocalControl::Scheduled {
                            label: label.into(),
                            schedule: booking,
                        }),
                        [],
                    ),
                    Some(&mut state),
                    None,
                    None,
                )
                .unwrap(),
        );
    }
    let id = root.id();
    drop(
        root.seam()
            .run()
            .decide_by(
                id,
                |pre| pre.fire(id, "reset", None, "old reset notice".into()),
                [(id, &mut state)],
                None,
                Some(2),
            )
            .unwrap(),
    );
    assert!(state.schedules().booked("reset").is_none());
    assert_eq!(state.mail().pending().count(), 1);
    let dir = root.context().run_dir();
    let mut tree = scanned(dir);
    let mut request = options(None);
    request.now = 1000;
    request.resume_on_reset = false;
    let plan = admit(&mut tree, request).unwrap();
    let (run, agents) = reconcile_tree(dir, tree, &plan, &BTreeMap::new());
    let root = &agents[&id];
    assert!(root.control.schedules().is_empty());
    assert!(root.control.mail().pending().next().is_none());
    assert_eq!(root.control.mail().life(), Life::Idle);
    let context = root.context.as_ref().unwrap().rendered();
    let note = context.last().unwrap().content.first_text().unwrap();
    assert!(!note.contains("old reset notice"));
    assert_eq!(note.matches("check the meter").count(), 1);
    assert!(note.contains("missed at"));
    let cursor = run.written().unwrap();
    let mut tree = scanned(dir);
    let plan = admit(&mut tree, options(None)).unwrap();
    let (retry, _) = reconcile_tree(dir, tree, &plan, &BTreeMap::new());
    assert_eq!(retry.written().unwrap(), cursor);
}

#[test]
fn closing_a_helper_in_flight_patches_its_resident_call_without_a_result() {
    let root = fresh_root();
    let mut child = mnemon(&root, AgentId::new(1));
    child
        .append_user("do something".into(), None, Voice::Peer, None)
        .unwrap();
    child
        .append_assistant(assistant_with_tool("in-flight"), None)
        .unwrap();
    let dispatch = child
        .record_line(NonEmpty {
            first: LocalTranscript::ToolDispatched {
                id: "in-flight".into(),
            }
            .into(),
            rest: vec![Authored::Present(
                Display::ToolCall {
                    tool: RAL_TOOL.into(),
                    cmd: "pwd".into(),
                    summary: Some("where".into()),
                }
                .into(),
            )],
        })
        .unwrap();
    let id = BlockId::new(dispatch.records().rest[0].locus().seq());
    let dir = root.context().run_dir();
    let mut tree = scanned(dir);
    let held = tree
        .agents
        .iter_mut()
        .map(|(id, agent)| (*id, &mut agent.control));
    let (actor, helper) = (root.id(), child.id());
    let slices = root
        .seam()
        .run()
        .decide_by(
            actor,
            |pre| pre.dismiss(actor, helper, vec![usage_row()]),
            held,
            None,
            None,
        )
        .unwrap();
    let [child_slice, root_slice] = slices.commits.as_slice() else {
        panic!("two slices")
    };
    assert_eq!(
        (child_slice.agent(), root_slice.agent()),
        (child.id(), root.id())
    );
    assert_eq!(child_slice.prev(), dispatch.number());
    assert!(
        child_slice.records().first.locus().seq().index()
            < root_slice.records().first.locus().seq().index()
    );

    let prefix = scanned(dir);
    assert!(!prefix.forest.get(child.id()).unwrap().is_open());
    assert!(prefix.agents[&child.id()].context.is_none());
    let snapshot = prefix.snapshot(child.id()).unwrap();
    let mut blocks = Blocks::<()>::new();
    let mut patched = None;
    for row in snapshot.records().unwrap() {
        let row = row.unwrap();
        assert!(!matches!(
            row.value(),
            Record::Transcript(Transcript::ToolResult(_))
        ));
        let (delta, _) = blocks.try_step(&row).unwrap();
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
        .find(|call| call.id() == id)
        .unwrap();
    assert_eq!(call.verdict(), Some(Verdict::of("", true)));
}

#[test]
fn recovery_preserves_narrowing_and_only_records_a_changed_system() {
    let dir = fixture_dir("model-resume");
    let (log, mut state) = founding(&dir, "same", RecordedGrants::default());
    drop(
        log.seam()
            .local(
                rows_of(
                    NonEmpty::one(LocalControl::WindowNarrowed {
                        model: "model".into(),
                        context_window: 100,
                    }),
                    [],
                ),
                Some(&mut state),
                None,
                None,
            )
            .unwrap(),
    );
    for text in ["same", "changed", "changed"] {
        let mut tree = scanned(&dir);
        let plan = admit(&mut tree, options(None)).unwrap();
        let prepared = Prepared {
            selection: state.model().selected().clone(),
            system: text.into(),
            fallback: None,
        };
        let (_, agents) =
            reconcile_tree(&dir, tree, &plan, &BTreeMap::from([(log.id(), prepared)]));
        assert_eq!(agents[&log.id()].control.model().window(), Some(100));
    }
    let before = scanned(&dir);
    let snapshot = before.snapshot(log.id()).unwrap();
    let systems: Vec<_> = snapshot
        .records()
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
fn imported_binary_reads_are_total_metadata_and_grep_never_reads_payloads() {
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
    log.import_note(ChatMessage::user(parts)).unwrap();
    complete_round(&mut log, "next", "done");
    let check = |ctx: &Context| {
        let read = ctx.read_transcript(&[1]).unwrap();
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
        let answer = ctx.grep_transcript(&regex("needle"), Some(&[1])).unwrap();
        assert_eq!(answer.total, 1);
        assert_eq!(answer.hits[0].text, "needle next to malformed attachment");
        assert_eq!(
            ctx.grep_transcript(&regex("=|Zg|Zm|https://|part-"), Some(&[1]))
                .unwrap()
                .total,
            0
        );
    };
    check(log.context());
    log.evict(Span::single(1), None, EditAuthority::Harness)
        .unwrap();
    check(log.context());
    check(&read_context(&log));
}

/// A run being written, beside everything its writer keeps in memory.
struct Live {
    dir: TestDir,
    run: Arc<Run>,
    states: BTreeMap<AgentId, ControlState>,
    logs: BTreeMap<AgentId, AgentLog>,
    publisher: Arc<Publisher>,
    lines: u64,
    /// The scanned forest after the last line.
    forest: Forest,
}

const AT: u64 = 1_000;

fn usage_row() -> Presentation {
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

fn started_as(lineage: Lineage, name: &str) -> Started {
    Started {
        lineage,
        name: name.into(),
        selected: Selected::for_test("model"),
        grants: RecordedGrants::default(),
    }
}

fn posted(sender: LocalSender) -> LocalControl {
    LocalControl::Posted(LocalPost {
        sender,
        text: "input".into(),
    })
}

fn assert_same_context(who: AgentId, live: &Context, scanned: &Context) {
    assert_eq!(
        live.transcript_index(),
        scanned.transcript_index(),
        "index of agent {who}"
    );
    assert_eq!(
        live.evictions(),
        scanned.evictions(),
        "evictions of agent {who}"
    );
    assert_eq!(live.next_id(), scanned.next_id(), "next id of agent {who}");
    assert_eq!(live.system(), scanned.system(), "system of agent {who}");
    assert_eq!(
        serde_json::to_value(live.rendered()).unwrap(),
        serde_json::to_value(scanned.rendered()).unwrap(),
        "rendering of agent {who}"
    );
}

impl Live {
    fn found() -> Self {
        let dir = fixture_dir("scan-parity-every-variant");
        let publisher = FleetBus::session().0;
        let started = started_as(Lineage::Found { resumable: true }, "main");
        let (run, state, birth) = Run::found(
            &dir,
            &SessionScope::default(),
            Arc::clone(&publisher),
            started.clone(),
            "sys".into(),
        )
        .unwrap();
        let root = AgentLog::born(run.emitter(birth.agent()), &dir, &started, &birth, None);
        let mut live = Self {
            states: BTreeMap::from([(root.id(), state)]),
            logs: BTreeMap::from([(root.id(), root)]),
            dir,
            run,
            publisher,
            lines: 0,
            forest: Forest::default(),
        };
        live.check();
        live
    }

    /// The file is a prefix of one line more than the last: `scan` accepts it
    /// and rebuilds what the writer holds.
    fn check(&mut self) {
        let tree = scanned(&self.dir);
        self.lines += 1;
        assert_eq!(tree.written.commit, self.lines, "a step writes one line");
        assert!(tree.tear.is_none());
        assert_eq!(self.run.written().unwrap(), tree.written);
        for (id, node) in tree.forest.iter() {
            let ended = match node.end {
                End::Open => None,
                End::Closed(line) => Some(line),
            };
            assert!(self.run.has_head(id), "head of agent {id}");
            assert_eq!(self.run.closed_at(id), ended, "end of agent {id}");
            assert_eq!(
                self.run.subtree(id).unwrap(),
                tree.forest.subtree(id),
                "subtree of agent {id}"
            );
        }
        assert_eq!(
            self.states.keys().collect::<Vec<_>>(),
            tree.agents.keys().collect::<Vec<_>>(),
            "agents after line {}",
            self.lines
        );
        for (id, saved) in &tree.agents {
            assert_eq!(
                self.states.get(id),
                Some(&saved.control),
                "control state of agent {id} after line {}",
                self.lines
            );
            match &saved.context {
                Some(scanned) => assert_same_context(*id, self.logs[id].context(), scanned),
                None => assert!(!tree.forest.get(*id).unwrap().is_open()),
            }
        }
        assert_eq!(
            format!("{:?}", tree.usage),
            format!("{:?}", self.publisher.meter().total()),
            "usage after line {}",
            self.lines
        );
        self.forest = tree.forest;
    }

    /// The slice names the agent's previous line as the scan does.
    fn assert_prev(&self, commit: &Commit) {
        let last = self.forest.get(commit.agent()).map_or(0, |node| node.last);
        assert_eq!(
            commit.prev(),
            last,
            "the writer's previous line of agent {} before line {}",
            commit.agent(),
            commit.number()
        );
    }

    fn pending(&self, agent: AgentId, wanted: impl Fn(&Sender) -> bool) -> PostId {
        pending_post(&self.states[&agent], wanted)
    }

    /// Write `decision` through the log, then hold the agents it births.
    /// `context` names the agent whose transcript the line needs; `seeds` are
    /// the birth's inheritance.
    fn decide(
        &mut self,
        decision: Decision,
        context: Option<AgentId>,
        seeds: Option<InheritanceSeeds>,
    ) {
        self.decide_by(AgentId::new(0), |_| Ok(decision), context, seeds);
    }

    /// As [`Self::decide`], for a decision built from the state before it.
    fn decide_by(
        &mut self,
        agent: AgentId,
        build: impl FnOnce(&Pre<'_>) -> Result<Decision, Refusal>,
        context: Option<AgentId>,
        mut seeds: Option<InheritanceSeeds>,
    ) {
        let held = self.states.iter_mut().map(|(id, state)| (*id, state));
        let context = match context {
            Some(id) => self.logs.get_mut(&id).map(AgentLog::context_mut),
            None => None,
        };
        let written = self
            .run
            .decide_by(agent, build, held, context, Some(AT))
            .unwrap();
        let mut born = written.born;
        for commit in written.commits {
            self.assert_prev(&commit);
            if let Some(state) = born.take_if(|_| !self.states.contains_key(&commit.agent())) {
                let agent = commit.agent();
                let Record::Control(Control::SessionStarted(started)) =
                    commit.records().first.value()
                else {
                    panic!("a birth opens with its head")
                };
                let log = AgentLog::born(
                    self.run.emitter(agent),
                    &self.dir,
                    started,
                    &commit,
                    seeds.take(),
                );
                drop(self.logs.insert(agent, log));
                drop(self.states.insert(agent, state));
            }
        }
        self.check();
    }

    fn local(&mut self, agent: AgentId, control: LocalControl) -> PostId {
        let commit = self
            .run
            .emitter(agent)
            .local(
                rows_of(NonEmpty::one(control), []),
                Some(self.states.get_mut(&agent).unwrap()),
                None,
                None,
            )
            .unwrap();
        self.assert_prev(&commit);
        self.check();
        PostId::of(&commit)
    }

    fn log(&mut self, agent: AgentId, act: impl FnOnce(&mut AgentLog)) {
        act(self.logs.get_mut(&agent).unwrap());
        self.check();
    }

    fn take_first(&mut self, agent: AgentId) {
        let first = self.states[&agent].mail().pending().next().unwrap().0;
        self.local(
            agent,
            LocalControl::Taken {
                posts: NonEmpty::one(first),
            },
        );
    }

    fn spawn(&mut self, parent: AgentId, child: AgentId) {
        let (link, seeds) = self.logs[&parent].prepare_inheritance();
        let spawn = Decision::Spawn {
            child,
            started: started_as(Lineage::Helper { parent }, "helper"),
            task: "task".into(),
            inherited: Some(link),
            system: String::new(),
            rows: vec![usage_row()],
        };
        self.decide(spawn, Some(parent), Some(seeds));
    }
}

/// Every kind of decision, and some local lines, written through the log to a
/// real file. After each line, the file is a prefix that `scan` accepts, and
/// the scan equals what the writer holds.
#[test]
fn scan_agrees_with_the_writer_after_every_line_of_every_decision() {
    let [root, h1, h2, h3, h4, h5, h6, h7, r1, r2] =
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9].map(AgentId::new);
    let mut live = Live::found();
    live.log(root, |log| {
        log.append_user("one".into(), None, Voice::Human, None)
            .unwrap();
    });
    live.log(root, |log| {
        log.append_assistant(ChatMessage::assistant("answer"), None)
            .unwrap();
    });
    live.local(root, posted(LocalSender::Human { preface: None }));
    live.log(root, |log| {
        drop(log.seam().emit(usage_row()).unwrap());
    });

    for helper in [h1, h2, h3, h4, h5, h6] {
        live.spawn(root, helper);
    }
    let message = Decision::Message {
        actor: root,
        target: h2,
        text: "look at this".into(),
        rows: vec![usage_row()],
    };
    live.decide(message, None, None);

    live.take_first(h1);
    live.decide_by(
        h1,
        |pre| pre.pay(h1, Status::Stopped, Some("done".into())),
        None,
        None,
    );
    live.decide_by(
        h1,
        |pre| pre.close(h1, None, Cause::Ended, None),
        None,
        None,
    );
    live.decide_by(
        h6,
        |pre| pre.close(h6, None, Cause::Ended, Some("closed".into())),
        None,
        None,
    );
    live.decide_by(
        root,
        |pre| pre.dismiss(root, h2, vec![usage_row()]),
        None,
        None,
    );

    let booking = LocalControl::Scheduled {
        label: "cron".into(),
        schedule: Schedule {
            prompt: "check".into(),
            trigger: "every minute".into(),
            cron: Some("* * * * *".into()),
            next_unix_ms: 1,
            fires: 0,
            origin: ScheduleOrigin::Agent,
        },
    };
    live.local(root, booking);
    for next in [AT + 1, AT + 2] {
        live.decide_by(
            root,
            |pre| pre.fire(root, "cron", Some(next), "tick".into()),
            None,
            None,
        );
    }
    let stage = Decision::Stage(NonEmpty::one((root, SeedKind::Prompt, "again".into())));
    live.decide(stage, None, None);

    let new = live.local(root, posted(LocalSender::Command(Verb::New { name: None })));
    let hatch = Decision::Hatch {
        child: r1,
        started: started_as(Lineage::New { actor: root }, "new"),
        command: new,
        inherited: None,
        system: "sys".into(),
        rows: Vec::new(),
    };
    live.decide(hatch, None, None);
    let branch = live.local(
        root,
        posted(LocalSender::Command(Verb::Branch { name: None })),
    );
    let (link, seeds) = live.logs[&root].prepare_inheritance();
    let hatch = Decision::Hatch {
        child: r2,
        started: started_as(Lineage::Branch { actor: root }, "branch"),
        command: branch,
        inherited: Some(link),
        system: "sys".into(),
        rows: vec![usage_row()],
    };
    live.decide(hatch, Some(root), Some(seeds));
    let stage = Decision::Stage(NonEmpty {
        first: (r1, SeedKind::Continue, "carry on".into()),
        rest: vec![(r2, SeedKind::Prompt, "go".into())],
    });
    live.decide(stage, None, None);
    live.take_first(r2);
    live.decide_by(r2, |pre| pre.pay(r2, Status::Stopped, None), None, None);

    live.take_first(h5);
    let reopen = |live: &mut Live, agent, report: Option<&str>| {
        let report = report.map(Into::into);
        live.decide_by(
            agent,
            |pre| {
                pre.open(
                    agent,
                    None,
                    ChatMessage::user("resumed"),
                    Vec::new(),
                    report,
                )
            },
            Some(agent),
            None,
        );
    };
    reopen(&mut live, h5, Some("restarted"));
    reopen(&mut live, r1, None);

    live.decide_by(
        root,
        |pre| pre.rebind(root, "rebound".into()),
        Some(root),
        None,
    );
    live.spawn(root, h7);
    let command = live.local(root, posted(LocalSender::Command(Verb::Clear)));
    live.decide_by(root, |pre| pre.clear(root, command), Some(root), None);
    let seed = live.pending(root, |sender| matches!(sender, Sender::Seed(_)));
    live.decide_by(
        root,
        |pre| {
            pre.open(
                root,
                Some(seed),
                ChatMessage::user("resumed"),
                vec![usage_row()],
                None,
            )
        },
        Some(root),
        None,
    );
}
