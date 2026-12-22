use super::*;
use crate::provider::Usage;
use crate::record::{Authored, LocalControl, LocalTranscript, Schedule, ScheduleOrigin};
use ral_core::path::Visibility;

const TAIL: &[u8] = b"{interrupted append";
const CONTINUE: &str = "Carry on where you left off.";

fn publish(dir: &OwnDir, name: &str, bytes: &[u8]) {
    drop(dir.publish(name, bytes, Visibility::Private).unwrap());
}

/// Fire `label`'s current booking, returning the line that posts its wakeup.
fn fire(
    run: &Arc<Run>,
    agent: AgentId,
    label: &str,
    next: Option<u64>,
    text: &str,
    at: u64,
) -> Commit {
    run.write_built(agent, None, at, |pre| {
        pre.fire(agent, label, next, text.into())
    })
    .unwrap()
    .commits
    .pop()
    .unwrap()
}

fn book(log: &AgentLog, label: &str, cron: bool, origin: ScheduleOrigin) -> u64 {
    let booking = LocalControl::Scheduled {
        label: label.into(),
        schedule: Schedule {
            prompt: format!("{label} input"),
            trigger: "test trigger".into(),
            cron: cron.then(|| "* * * * *".into()),
            next_unix_ms: 10,
            fires: 0,
            origin,
        },
    };
    log.seam()
        .run()
        .write_rows(log.id(), rows_of(NonEmpty::one(booking), []), None)
        .unwrap()
        .number()
}

/// Commit a resume of `dir` under `outcomes`, checking that planning writes
/// nothing and that the file replays to what the commit holds.
fn resume(
    dir: &OwnDir,
    options: &ResumeOptions,
    outcomes: &BTreeMap<AgentId, Outcome>,
) -> (Arc<Run>, Vec<(AgentId, PostId)>) {
    let before = dir.read(RECORD).unwrap();
    let mut tree = scanned(dir);
    let admitted = admit(&mut tree, options, |_, _| Ok(())).unwrap();
    let recovery = plan(tree, admitted, options, outcomes).unwrap();
    assert_eq!(dir.read(RECORD).unwrap(), before, "planning does not write");
    let seeds = recovery.seeds().to_vec();
    let recovered = recovery.commit(dir).unwrap();
    let run = Run::new(
        recovered.log,
        &SessionScope::default(),
        FleetBus::session().0,
    );
    let disk = scanned(dir);
    for (id, context) in recovered.contexts {
        assert_eq!(disk.agents[&id].control, run.control(id));
        assert_eq!(
            disk.agents[&id].context.as_ref().unwrap().linked(),
            context.linked(),
        );
    }
    (run, seeds)
}

/// Preflight's answer to the run in `dir`, with `root` reconfigured.
fn reconfigured(
    dir: &OwnDir,
    options: &ResumeOptions,
    root: AgentId,
) -> BTreeMap<AgentId, Outcome> {
    let mut outcomes = ready(&scanned(dir), options);
    let Some(Outcome::Ready {
        selected, system, ..
    }) = outcomes.get_mut(&root)
    else {
        panic!("an open root")
    };
    **selected = Selected::for_test("another model");
    *system = "configured system".into();
    outcomes
}

fn lose(outcomes: &mut BTreeMap<AgentId, Outcome>, helper: AgentId, below: &[AgentId], why: &str) {
    for id in below {
        drop(outcomes.remove(id));
    }
    drop(outcomes.insert(helper, Outcome::Lost(why.into())));
}

fn take_task(helper: &AgentLog) {
    let run = helper.seam().run();
    let task = run.control(helper.id()).mail().pending().next().unwrap().0;
    let taken = NonEmpty {
        first: LocalControl::Taken {
            posts: NonEmpty::one(task),
        },
        rest: vec![LocalControl::JobOpened],
    };
    drop(
        run.write_rows(helper.id(), rows_of(taken, []), None)
            .unwrap(),
    );
}

fn rows_in(dir: &OwnDir, agent: AgentId) -> Vec<Recorded<Record>> {
    scanned(dir)
        .snapshot(agent)
        .unwrap()
        .records()
        .unwrap()
        .collect::<io::Result<_>>()
        .unwrap()
}

/// The lines that posted `child`'s reports to `parent`.
fn reports(dir: &OwnDir, parent: AgentId, child: AgentId) -> Vec<(u64, String)> {
    rows_in(dir, parent)
        .iter()
        .filter_map(|row| match row.value() {
            Record::Control(Control::Posted(Post {
                sender: Sender::Report { child: from },
                text,
            })) if *from == child => Some((row.locus().seq().commit(), text.clone())),
            _ => None,
        })
        .collect()
}

fn opening_text(context: &Context) -> String {
    let messages = context.rendered();
    messages
        .last()
        .and_then(|message| message.content.first_text())
        .expect("an opening")
        .to_owned()
}

#[test]
fn every_prefix_of_the_recovery_batch_converges() {
    let dir = fixture_dir("recovery-cuts");
    let root = founding(&dir, "original system", RecordedGrants::default());
    let root_id = root.id();
    let (child_id, lost_id, below_id) = (AgentId::new(1), AgentId::new(2), AgentId::new(3));
    let mut child = mnemon(&root, child_id);
    let lost = mnemon(&root, lost_id);
    let below = mnemon(&lost, below_id);
    take_task(&child);
    take_task(&lost);
    child
        .append_user("work".into(), None, Voice::Peer, None)
        .unwrap();
    child
        .append_assistant(assistant_with_tool("in-flight"), None)
        .unwrap();
    let call = Display::ToolCall {
        tool: RAL_TOOL.into(),
        cmd: "pwd".into(),
        summary: Some("where".into()),
    };
    let dispatched = LocalTranscript::ToolDispatched {
        id: "in-flight".into(),
    };
    drop(
        child
            .record_line(NonEmpty {
                first: dispatched.into(),
                rest: vec![Authored::Present(call.into())],
            })
            .unwrap(),
    );
    let _ = book(&child, "once", false, ScheduleOrigin::Agent);
    let _ = book(&root, "spent reset", false, ScheduleOrigin::ProviderReset);
    let _ = book(&root, "armed reset", false, ScheduleOrigin::ProviderReset);
    let cron = book(&root, "cron", true, ScheduleOrigin::Agent);
    let run = root.seam().run();
    drop(fire(
        run,
        root_id,
        "spent reset",
        None,
        "obsolete reset input",
        10,
    ));
    let pending_cron = PostId::of(&fire(
        run,
        root_id,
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
    let offset = usize::try_from(tree.measured_len).unwrap();
    let options = ResumeOptions {
        now: activity + 60_000,
        headless: false,
        seed: Some((SeedKind::Continue, CONTINUE.into())),
        resume_on_reset: false,
    };
    let mut outcomes = reconfigured(&dir, &options, root_id);
    lose(&mut outcomes, lost_id, &[below_id], "its account is gone");
    dir.append(RECORD).unwrap().write_all(TAIL).unwrap();
    let torn = dir.read(RECORD).unwrap();
    drop((tree, child, lost, below, root));

    let (_, seeds) = resume(&dir, &options, &outcomes);
    let [(seeded, seed)] = seeds[..] else {
        panic!("one seed")
    };
    assert_eq!(seeded, root_id);
    let complete = dir.read(RECORD).unwrap();

    let tree = scanned(&dir);
    assert_eq!(
        (tree.usage.input, tree.usage.output),
        (usage.input, usage.output)
    );
    assert_eq!(tree.agents[&child_id].last_activity, activity);
    for (id, cause) in [
        (child_id, Cause::Restarted),
        (lost_id, Cause::Restarted),
        (below_id, Cause::Ended),
    ] {
        assert!(
            matches!(
                tree.agents[&id].control.mail().status(),
                Some((_, Status::Failed(found))) if *found == cause
            ),
            "status of agent {id}"
        );
        assert_eq!(tree.forest.get(id).unwrap().is_open(), id == child_id);
    }
    let child = &tree.agents[&child_id];
    assert!(child.control.schedules().is_empty());
    assert!(child.control.mail().pending().next().is_none());
    let root = &tree.agents[&root_id];
    assert_eq!(root.control.mail().life(), Life::Interrupted);
    assert_eq!(
        root.control.model().selected(),
        &Selected::for_test("another model")
    );
    assert_eq!(
        &**root.context.as_ref().unwrap().system(),
        "configured system"
    );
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
    assert_eq!(
        (schedule.next_unix_ms, schedule.fires),
        (options.now + 1, 2)
    );
    assert_eq!(root.control.schedules().iter().count(), 1);
    let [(lost_report, _)] = reports(&dir, root_id, lost_id)[..] else {
        panic!("one report of the lost helper")
    };
    let [(child_report, _)] = reports(&dir, root_id, child_id)[..] else {
        panic!("one report of the reopened helper")
    };
    assert!(rows_in(&dir, root_id).iter().any(|row| {
        matches!(row.value(), Record::Control(Control::SessionResumed {
            interrupted: true, imported
        }) if imported
            .iter()
            .map(|post| post.get())
            .eq([pending_cron.get(), lost_report, child_report]))
    }));
    let text = opening_text(root.context.as_ref().unwrap());
    assert!(text.contains("child-1 (agent 1)") && !text.contains("child-2 (agent 2)"));
    assert_eq!(text.matches("already pending cron input").count(), 1);
    assert!(!text.contains("[scheduled 'cron'"));
    assert!(!text.contains("obsolete reset input"));
    let text = opening_text(child.context.as_ref().unwrap());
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
        10,
        "truncation; the close; the helper's repair, fire and opening; the root's \
         retirement, fire, opening and configuration; the stage"
    );
    let images = std::iter::once(torn.as_slice()).chain(cuts.iter().map(|&end| &complete[..end]));
    for image in images {
        let retry = fixture_dir("retry-cut");
        publish(&retry, RECORD, image);
        let (_, retried) = resume(&retry, &options, &outcomes);
        assert_eq!(retried, seeds, "cut at {}", image.len());
        assert_eq!(
            retry.read(RECORD).unwrap(),
            complete,
            "cut at {}",
            image.len()
        );
    }

    let options = ResumeOptions {
        seed: None,
        ..options
    };
    let outcomes = reconfigured(&dir, &options, root_id);
    let (run, seeds) = resume(&dir, &options, &outcomes);
    assert_eq!(seeds, []);
    let state = run.control(root_id);
    assert_eq!(state.mail().life(), Life::Interrupted);
    assert!(state.mail().post(seed).is_none());
    let reopened = dir.read(RECORD).unwrap();
    assert_eq!(&reopened[..complete.len()], complete);
    assert_eq!(
        reopened[complete.len()..]
            .split_inclusive(|b| *b == b'\n')
            .count(),
        1
    );
    let opening = run.written().unwrap().commit;
    assert!(rows_in(&dir, root_id).iter().any(|row| {
        row.locus().seq().commit() == opening
            && matches!(row.value(), Record::Control(Control::Withdrawn { posts })
                if *posts == NonEmpty::one(seed))
    }));
    drop(resume(&dir, &options, &outcomes));
    assert_eq!(dir.read(RECORD).unwrap(), reopened);
}

#[test]
fn a_lost_helper_pays_its_debt_and_its_parent_imports_the_report() {
    let dir = fixture_dir("lost-debtor");
    let root = founding(&dir, "system", RecordedGrants::default());
    let (root_id, lost_id) = (root.id(), AgentId::new(1));
    let lost = mnemon(&root, lost_id);
    take_task(&lost);
    drop((root, lost));

    let options = options(None);
    let mut outcomes = ready(&scanned(&dir), &options);
    lose(&mut outcomes, lost_id, &[], "its account is gone");
    let (run, _) = resume(&dir, &options, &outcomes);

    let [(report, text)] = &reports(&dir, root_id, lost_id)[..] else {
        panic!("one report")
    };
    assert!(text.contains("failed after"), "{text}");
    assert!(text.contains("its account is gone"), "{text}");
    let state = run.control(lost_id);
    assert_eq!(
        state.mail().status(),
        Some(&(*report, Status::Failed(Cause::Restarted))),
        "the debt is paid on the line that reports it"
    );
    assert_eq!(
        rows_in(&dir, lost_id)
            .iter()
            .filter(|row| matches!(row.value(), Record::Control(Control::SessionClosed)))
            .count(),
        1
    );
    assert!(run.control(root_id).mail().pending().next().is_none());
    let tree = scanned(&dir);
    let imported = opening_text(tree.agents[&root_id].context.as_ref().unwrap());
    assert!(imported.contains("its account is gone"), "{imported}");
    let written = dir.read(RECORD).unwrap();
    drop(resume(&dir, &options, &outcomes));
    assert_eq!(dir.read(RECORD).unwrap(), written, "the debt is paid once");
}
