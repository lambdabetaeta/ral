use super::*;
use crate::record::Status;
use crate::record::recover::{ResumeOptions, ResumePlan, ValidatedTree, admit_resume, scan};

pub(super) fn scan_run(dir: &OwnDir) -> ValidatedTree {
    scan(dir.open_update(RECORD).unwrap(), dir).unwrap()
}

pub(super) fn planned(dir: &OwnDir) -> (ValidatedTree, ResumePlan) {
    let mut tree = scan_run(dir);
    let plan = admit_resume(
        &mut tree,
        ResumeOptions {
            now: crate::app::now_unix_ms(),
            headless: false,
            seed: None,
            allow_schedule: false,
            resume_on_reset: false,
        },
        |_, _| Ok(()),
        crate::agent::recover::timer_successor,
    )
    .unwrap();
    (tree, plan)
}

pub(super) fn founded(dir: &OwnDir, tag: &str) -> Agent {
    Agent::born_for_test(
        launch_config(dir, 3),
        "system".into(),
        identity_engine(tag),
        scripted("old-model", Script::new()),
    )
    .unwrap()
}

pub(super) fn resume(dir: &OwnDir, tag: &str) -> crate::host::Host {
    let (tree, plan) = planned(dir);
    let (host, staged) = crate::host::Host::resume(
        launch_config(dir, 3),
        "system".into(),
        identity_engine(tag),
        &scripted("new-model", Script::new()),
        tree,
        plan,
    )
    .unwrap();
    assert_eq!(staged, []);
    host
}

#[test]
fn resumed_agent_keeps_completed_turns_and_adds_an_opening_note() {
    let dir = tmp("resume-agent");
    let mut root = founded(&dir, "resume-agent");
    close_exchange(&mut root, "before the crash", "saved answer");
    root.seam().sync().unwrap();
    let before = root.rendered_messages();
    let bytes = dir.read(RECORD).unwrap().len() as u64;
    drop(root);
    let host = resume(&dir, "resume-agent");
    let born = host
        .feed()
        .drain_pending()
        .into_iter()
        .find_map(|signal| match signal {
            crate::bus::Signal::Born(_, born) => born.resumed,
            _ => None,
        })
        .expect("a resumed owner attaches");
    assert_eq!(born.turn, 2);
    assert_eq!(born.bytes, bytes);
    assert_eq!(host.end(), [] as [String; 0]);
    let tree = scan_run(&dir);
    let root = &tree.agents[&AgentId::new(0)];
    let after = root.context.as_ref().unwrap().rendered();
    assert_eq!(
        serde_json::to_vec(&after[..before.len()]).unwrap(),
        serde_json::to_vec(&before).unwrap()
    );
    assert_eq!(after.len(), before.len() + 1);
    let note = after.last().unwrap().content.first_text().unwrap();
    for loss in ["bindings", "cwd", "scratch", "workers", "pins"] {
        assert!(
            note.to_lowercase().contains(loss),
            "resume note must name {loss}: {note}"
        );
    }
}

#[test]
fn resume_allocates_above_closed_and_open_heads() {
    let dir = tmp("resume-ids");
    let root = founded(&dir, "resume-ids");
    let helper = root.fresh_child_named("old-helper").unwrap();
    let id = helper.id();
    helper
        .address()
        .close(Cause::Ended, None, |id| root.fleet.registry.get(id))
        .unwrap();
    let closed = dir.read(RECORD).unwrap();
    drop((helper, root));
    assert_eq!(
        dir.read(RECORD).unwrap(),
        closed,
        "cutting the root writes no line"
    );
    let host = resume(&dir, "resume-ids");
    assert!(host.fleet().log.allocate().unwrap() > id);
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn a_poisoned_rebind_cuts_without_an_epoch_and_the_tree_resumes() {
    use crate::record::Unavailable;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let dir = tmp("resume-poisoned-rebind");
    let mut parent = founded(&dir, "resume-poisoned-rebind");
    let child = parent.fresh_child_named("child").unwrap();
    let grandchild = child.fresh_child_named("grandchild").unwrap();
    let ids = [parent.id(), child.id(), grandchild.id()];
    let address = parent.address().clone();
    let fleet = parent.fleet.clone();
    let prefix = dir.read(RECORD).unwrap();
    let syncs = parent.seam().sync_count();
    let pending = child.address().queued_posts();
    let resolve = |id| {
        if id == grandchild.id() {
            let unwind = catch_unwind(AssertUnwindSafe(|| {
                grandchild
                    .address()
                    .transact(|_| panic!("poison after discovery"))
            }))
            .unwrap_err();
            assert_eq!(
                unwind.downcast_ref::<&str>(),
                Some(&"poison after discovery")
            );
        }
        Some(fleet.registry.get(id).expect("bound descendant"))
    };
    assert!(matches!(
        address.rebound("must not install".into(), resolve, &mut parent.body.log),
        Err(Unavailable::Ended)
    ));
    assert_eq!(parent.generation(), 0);
    assert_eq!(child.address().queued_posts(), pending);
    assert!(address.inspect(|view| !view.is_live()).unwrap());
    assert!(address.home().is_cancelled());
    assert_eq!(parent.seam().sync_count(), syncs);
    drop((grandchild, child, parent, fleet));
    assert_eq!(dir.read(RECORD).unwrap(), prefix);

    let host = resume(&dir, "resume-poisoned-rebind");
    for id in ids {
        let address = host.fleet().registry.get(id).unwrap();
        assert!(address.is_live());
        assert_eq!(address.root().id(), ids[0]);
    }
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn resumed_root_keeps_the_seed_reply_without_reporting_again() {
    let dir = tmp("resume-published-status");
    let mut root = founded(&dir, "resume-published-status");
    root.seed("go".into());
    let _exchange = root.take_exchange().unwrap();
    let status = Status::Replied(ral_core::data::FOValue::Unit);
    root.report(status.clone());
    let before = root
        .address()
        .inspect(|view| view.status_at().map(|(line, _)| line))
        .unwrap()
        .unwrap();
    drop(root);
    let host = resume(&dir, "resume-published-status");
    let addr = host.fleet().registry.get(AgentId::new(0)).unwrap();
    assert!(
        addr.inspect(|view| view.status_at() == Some((before, &status)))
            .unwrap()
    );
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn recovery_preflights_a_helper_under_its_recorded_narrowings() {
    let dir = tmp("resume-helper-grants");
    let (_files, paths) = two_dirs();
    let parent = founded(&dir, "resume-helper-grants");
    let grant = format!(
        "`restrict [fs: [read: [`absolute '{}']]]",
        ral_core::path::shown(paths[0].parent().unwrap())
    );
    let helper = marshalled_child(&parent, "narrow", &grant);
    let id = helper.id();
    let recorded = helper.body.log.grants().clone();
    assert_ne!(recorded, RecordedGrants::default());
    drop((helper, parent));
    let tree = scan_run(&dir);
    let prepared = crate::agent::recover::preflight(
        launch_config(&dir, 3),
        "system".into(),
        identity_engine("resume-helper-grants"),
        &scripted("new-model", Script::new()),
        &tree,
    )
    .unwrap();
    assert_eq!(prepared.probe_grants(id), recorded);
}
