use super::*;
use crate::provider::Usage;
use crate::record::{LocalControl, Schedule, ScheduleOrigin};
use ral_core::path::Visibility;

const CRASH: &str = "record.jsonl.crash";
const TAIL: &[u8] = b"{interrupted append";
const CONTINUE: &str = "Carry on where you left off.";

fn publish(dir: &OwnDir, name: &str, bytes: &[u8]) {
    drop(dir.publish(name, bytes, Visibility::Private).unwrap());
}

fn step(
    run: &Arc<Run>,
    agent: AgentId,
    state: &mut ControlState,
    decision: Decision,
    at: u64,
) -> Commit {
    run.decide(decision, [(agent, state)], None, Some(at))
        .unwrap()
        .commits
        .pop()
        .unwrap()
}

/// Fire `label`'s current booking, returning the line that posts its wakeup.
fn fire(
    run: &Arc<Run>,
    agent: AgentId,
    state: &mut ControlState,
    label: &str,
    next: Option<u64>,
    text: &str,
    at: u64,
) -> Commit {
    run.decide_by(
        agent,
        |pre| pre.fire(agent, label, next, text.into()),
        [(agent, state)],
        None,
        Some(at),
    )
    .unwrap()
    .commits
    .pop()
    .unwrap()
}

fn book(
    log: &AgentLog,
    state: &mut ControlState,
    label: &str,
    cron: bool,
    origin: ScheduleOrigin,
) -> u64 {
    log.seam()
        .local(
            rows_of(
                NonEmpty::one(LocalControl::Scheduled {
                    label: label.into(),
                    schedule: Schedule {
                        prompt: format!("{label} input"),
                        trigger: "test trigger".into(),
                        cron: cron.then(|| "* * * * *".into()),
                        next_unix_ms: 10,
                        fires: 0,
                        origin,
                    },
                }),
                [],
            ),
            Some(state),
            None,
            None,
        )
        .unwrap()
        .number()
}

fn request(now: u64, seeded: bool) -> ResumeOptions {
    ResumeOptions {
        now,
        headless: false,
        seed: seeded.then(|| (SeedKind::Continue, CONTINUE.into())),
        resume_on_reset: false,
    }
}

fn resume(
    dir: &OwnDir,
    root: AgentId,
    prepared: &BTreeMap<AgentId, Prepared>,
    now: u64,
    already_staged: bool,
) -> PostId {
    let before = dir.read(RECORD).unwrap();
    let mut tree = scanned(dir);
    let plan = admit(&mut tree, request(now, true)).unwrap();
    assert_eq!(
        dir.read(RECORD).unwrap(),
        before,
        "the dry run does not write"
    );
    let (run, mut agents) = reconcile_tree(dir, tree, &plan, prepared);
    let state = &mut agents.get_mut(&root).unwrap().control;
    assert_eq!(state.mail().life(), Life::Interrupted);
    let seed = if already_staged {
        assert_eq!(plan.stage, [] as [(AgentId, SeedKind, String); 0]);
        plan.reserved[&root]
    } else {
        assert!(plan.reserved.is_empty());
        assert_eq!(plan.stage, [(root, SeedKind::Continue, CONTINUE.into())]);
        let stage = step(
            &run,
            root,
            state,
            Decision::Stage(NonEmpty::collect(plan.stage).unwrap()),
            now,
        );
        run.certify(stage.number()).unwrap();
        PostId::of(&stage)
    };
    let disk = scanned(dir);
    for (id, live) in agents {
        assert_eq!(disk.agents[&id].control, live.control);
        assert_eq!(
            disk.agents[&id].context.as_ref().unwrap().linked(),
            live.context.unwrap().linked(),
        );
    }
    seed
}

#[test]
fn fixed_clock_retry_converges_at_each_maintenance_configuration_and_stage_cut() {
    let dir = fixture_dir("recovery-cuts");
    let (root, mut root_state) = founding(&dir, "original system", RecordedGrants::default());
    let (root_id, child_id) = (root.id(), AgentId::new(1));
    let child = mnemon(&root, child_id);
    let mut child_state = scanned(&dir).agents.remove(&child_id).unwrap().control;
    let task = child_state.mail().pending().next().unwrap().0;
    drop(
        child
            .seam()
            .local(
                rows_of(
                    NonEmpty {
                        first: LocalControl::Taken {
                            posts: NonEmpty::one(task),
                        },
                        rest: vec![LocalControl::JobOpened],
                    },
                    [],
                ),
                Some(&mut child_state),
                None,
                None,
            )
            .unwrap(),
    );
    let _ = book(
        &child,
        &mut child_state,
        "once",
        false,
        ScheduleOrigin::Agent,
    );
    let _ = book(
        &root,
        &mut root_state,
        "spent reset",
        false,
        ScheduleOrigin::ProviderReset,
    );
    let _ = book(
        &root,
        &mut root_state,
        "armed reset",
        false,
        ScheduleOrigin::ProviderReset,
    );
    let cron = book(&root, &mut root_state, "cron", true, ScheduleOrigin::Agent);
    let run = root.seam().run();
    drop(fire(
        run,
        root_id,
        &mut root_state,
        "spent reset",
        None,
        "obsolete reset input",
        10,
    ));
    let pending_cron = PostId::of(&fire(
        run,
        root_id,
        &mut root_state,
        "cron",
        Some(20),
        "already pending cron input",
        10,
    ));
    let usage = Usage {
        input: 23,
        output: 5,
        ..Usage::default()
    };
    drop(
        child
            .seam()
            .emit(Forensic::UsageDelta {
                usage,
                generation: None,
                provider: None,
            })
            .unwrap(),
    );

    let tree = scanned(&dir);
    let activity = tree.agents[&child_id].last_activity;
    let now = activity + 60_000;
    let offset = usize::try_from(tree.measured_len).unwrap();
    let archive_name = offset.to_string();
    let prepared = BTreeMap::from([(
        root_id,
        Prepared {
            selection: Selected::for_test("another model"),
            system: "configured system".into(),
            fallback: None,
        },
    )]);
    dir.append(RECORD).unwrap().write_all(TAIL).unwrap();
    let torn = dir.read(RECORD).unwrap();
    drop((tree, child, root));

    let seed = resume(&dir, root_id, &prepared, now, false);
    let complete = dir.read(RECORD).unwrap();
    let archive = dir.dir(CRASH).unwrap();
    assert_eq!(archive.read(&archive_name).unwrap(), TAIL);
    assert_eq!(archive.list().unwrap().len(), 1);
    let tree = scanned(&dir);
    assert_eq!(
        (tree.usage.input, tree.usage.output),
        (usage.input, usage.output)
    );
    assert_eq!(tree.agents[&child_id].last_activity, activity);
    let child = &tree.agents[&child_id];
    assert!(matches!(
        child.control.mail().status(),
        Some((_, Status::Failed(Cause::Restarted)))
    ));
    assert!(child.control.schedules().is_empty());
    assert!(child.control.mail().pending().next().is_none());
    let root = &tree.agents[&root_id];
    assert_eq!(
        root.control
            .mail()
            .pending()
            .map(|(id, _)| id)
            .collect::<Vec<_>>(),
        [seed]
    );
    assert_eq!(root.control.schedules().booked("cron"), Some(cron));
    let schedule = root.control.schedules().get("cron").unwrap();
    assert_eq!((schedule.next_unix_ms, schedule.fires), (now + 1, 2));
    assert_eq!(root.control.schedules().iter().count(), 1);
    let snapshot = tree.snapshot(root_id).unwrap();
    let rows = snapshot
        .records()
        .unwrap()
        .collect::<io::Result<Vec<_>>>()
        .unwrap();
    let mut reports = rows.iter().filter(|row| {
        matches!(row.value(), Record::Control(Control::Posted(Post {
            sender: Sender::Report { child }, ..
        })) if *child == child_id)
    });
    let report = PostId(reports.next().unwrap().locus().seq().commit());
    assert!(reports.next().is_none());
    assert!(rows.iter().any(|row| {
        matches!(row.value(), Record::Control(Control::SessionResumed {
            interrupted: true, imported
        }) if imported == &[pending_cron, report])
    }));
    let messages = root.context.as_ref().unwrap().rendered();
    let [opening] = messages.as_slice() else {
        panic!("one root opening")
    };
    let text = opening.content.first_text().unwrap();
    assert_eq!(text.matches("already pending cron input").count(), 1);
    assert!(!text.contains("[scheduled 'cron'"));
    assert!(!text.contains("obsolete reset input"));
    let child_messages = child.context.as_ref().unwrap().rendered();
    let [opening] = child_messages.as_slice() else {
        panic!("one helper opening")
    };
    let text = opening.content.first_text().unwrap();
    assert_eq!(text.matches("once input").count(), 1);
    assert!(text.contains("missed at"));

    let ends = complete[offset..]
        .split_inclusive(|b| *b == b'\n')
        .scan(offset, |end, line| {
            *end += line.len();
            Some(*end)
        });
    let cuts: Vec<_> = std::iter::once(offset).chain(ends).collect();
    assert_eq!(
        cuts.len(),
        9,
        "truncation, two helper lines, three root maintenance lines, two configuration lines, staging"
    );
    for (image, staged) in std::iter::once((torn.as_slice(), false)).chain(
        cuts.into_iter()
            .map(|end| (&complete[..end], end == complete.len())),
    ) {
        let retry = fixture_dir("retry-cut");
        publish(&retry, RECORD, image);
        let archive = retry.create_dir(CRASH).unwrap();
        publish(&archive, &archive_name, TAIL);
        assert_eq!(
            resume(&retry, root_id, &prepared, now, staged),
            seed,
            "cut at {}",
            image.len()
        );
        assert_eq!(
            retry.read(RECORD).unwrap(),
            complete,
            "cut at {}",
            image.len()
        );
        assert_eq!(archive.read(&archive_name).unwrap(), TAIL);
        assert_eq!(archive.list().unwrap().len(), 1);
    }

    let mut tree = scanned(&dir);
    let plan = admit(&mut tree, request(now, false)).unwrap();
    assert!(plan.stage.is_empty() && plan.reserved.is_empty());
    let (run, agents) = reconcile_tree(&dir, tree, &plan, &prepared);
    let root = &agents[&root_id];
    assert_eq!(root.control.mail().life(), Life::Interrupted);
    assert!(root.control.mail().post(seed).is_none());
    let old_end = complete.len();
    let reopened = dir.read(RECORD).unwrap();
    assert_eq!(&reopened[..old_end], complete);
    assert_eq!(
        reopened[old_end..].split_inclusive(|b| *b == b'\n').count(),
        1
    );
    let snapshot = scanned(&dir).snapshot(root_id).unwrap();
    let rows = snapshot
        .records()
        .unwrap()
        .collect::<io::Result<Vec<_>>>()
        .unwrap();
    let opening = run.written().unwrap().commit;
    let withdrawn = rows.iter().find_map(|row| {
        if row.locus().seq().commit() == opening
            && let Record::Control(Control::Withdrawn { posts }) = row.value()
        {
            Some(posts)
        } else {
            None
        }
    });
    assert_eq!(withdrawn, Some(&NonEmpty::one(seed)));
    let mut tree = scanned(&dir);
    let plan = admit(&mut tree, request(now, false)).unwrap();
    drop(reconcile_tree(&dir, tree, &plan, &prepared));
    assert_eq!(dir.read(RECORD).unwrap(), reopened);
}
