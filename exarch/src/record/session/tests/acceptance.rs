use super::*;
use crate::record::{BlockKind, Blocks, Burst, Delta, Schedule, ScheduleOrigin, Sum};
use genai::chat::Binary;

fn raw_append(dir: &OwnDir, bytes: &[u8]) {
    dir.append(RECORD).unwrap().write_all(bytes).unwrap();
}

fn raw_record(dir: &OwnDir, record: Record) {
    let mut bytes = commit_line(&[record]);
    bytes.push(b'\n');
    raw_append(dir, &bytes);
}

fn post_for(log: &AgentLog, state: &mut ControlState, sender: Sender, text: &str) -> PostId {
    let line = log
        .seam()
        .commit_to(
            state,
            NonEmpty::one(Control::Posted(Post {
                sender,
                text: text.into(),
            })),
            Vec::new(),
        )
        .unwrap();
    PostId::of(&line)
}

fn stage_prompt(run: &RunLog, id: AgentId, state: &mut ControlState, text: &str) -> PostId {
    let line = judge::stage(NonEmpty::one((id, SeedKind::Prompt, text.into())));
    let mut slices = run
        .commit_with(NonEmpty::one(Group::Steps {
            agent: id,
            state,
            records: line.first.1,
        }))
        .unwrap();
    PostId::of(&slices.pop().unwrap().0)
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
    let post = post_for(&root, &mut state, Sender::Human { preface: None }, "steer");
    drop(
        root.seam()
            .commit_to(
                &mut state,
                NonEmpty::one(Control::Taken {
                    posts: NonEmpty::one(post),
                }),
                Vec::new(),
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
    let forbidden = Transcript::ToolDispatched {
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

    raw_record(&path, forbidden.into());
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
            .commit_to(
                control,
                NonEmpty::one(Control::Taken {
                    posts: NonEmpty::one(task),
                }),
                Vec::new(),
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
fn read_only_admission_leaves_seed_and_unauthorized_booking_intact() {
    let (log, mut state) = AgentLog::for_test(AgentId::new(0), "model").unwrap();
    let _ = stage_prompt(log.seam().run(), log.id(), &mut state, "do something");
    let first = Control::Scheduled {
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
            .commit_to(&mut state, NonEmpty::one(first), Vec::new())
            .unwrap(),
    );
    let dir = log.context().run_dir();
    let before = dir.read(RECORD).unwrap();
    let mut tree = scanned(dir);
    let mut no_seed = options(None);
    no_seed.headless = true;
    assert!(admit(&mut tree, no_seed).is_err());
    let mut no_schedule = options(Some((SeedKind::Prompt, "do something".into())));
    no_schedule.allow_schedule = false;
    assert!(admit(&mut tree, no_schedule).is_err());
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
                .commit_to(
                    &mut state,
                    NonEmpty::one(Control::Scheduled {
                        label: label.into(),
                        schedule: booking,
                    }),
                    Vec::new(),
                )
                .unwrap(),
        );
    }
    let id = root.id();
    let reset = judge::fire(id, &state, "reset", None, "old reset notice".into()).unwrap();
    drop(
        root.seam()
            .run()
            .commit_with_at(
                NonEmpty::one(Group::Steps {
                    agent: id,
                    state: &mut state,
                    records: reset.first.1,
                }),
                2,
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
            first: Transcript::ToolDispatched {
                id: "in-flight".into(),
            }
            .into(),
            rest: vec![
                Display::ToolCall {
                    tool: RAL_TOOL.into(),
                    cmd: "pwd".into(),
                    summary: Some("where".into()),
                }
                .into(),
            ],
        })
        .unwrap();
    let id = BlockId::new(dispatch.records().rest[0].locus().seq());
    let dir = root.context().run_dir();
    let mut tree = scanned(dir);
    let line = judge::dismiss(
        &tree.forest,
        |id| &tree.agents[&id].control,
        root.id(),
        child.id(),
        Vec::new(),
    );
    let mut closing = tree.agents.remove(&child.id()).unwrap().control;
    let actor = &mut tree.agents.get_mut(&root.id()).unwrap().control;
    let mut tail = line.rest.into_iter();
    let (_, actor_rows) = tail.next().unwrap();
    assert!(tail.next().is_none());
    let slices = root
        .seam()
        .run()
        .commit_with(NonEmpty {
            first: Group::Steps {
                agent: child.id(),
                state: &mut closing,
                records: line.first.1,
            },
            rest: vec![Group::Steps {
                agent: root.id(),
                state: actor,
                records: actor_rows,
            }],
        })
        .unwrap();
    let [(child_slice, _), (root_slice, _)] = slices.as_slice() else {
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
    assert_eq!(
        prefix.agents[&child.id()].control.mail().life(),
        Life::Closed
    );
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
            .commit_to(
                &mut state,
                NonEmpty::one(Control::WindowNarrowed {
                    model: "model".into(),
                    context_window: 100,
                }),
                Vec::new(),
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
