use super::*;
use crate::agent::recover::{Assembled, preflight, reopenable};
use crate::provider::Bureau;
use crate::provider::credential::CredentialStore;
use crate::record::recover::{Admitted, Outcome, ResumeOptions, ValidatedTree, admit, plan, scan};
use crate::record::{Schedule, ScheduleOrigin, Selected, Status};
use std::collections::BTreeMap;

pub(super) fn scan_run(dir: &OwnDir) -> ValidatedTree {
    scan(dir.open_update(RECORD).unwrap(), dir).unwrap()
}

pub(super) fn options() -> ResumeOptions {
    ResumeOptions {
        now: crate::app::now_unix_ms(),
        headless: false,
        seed: None,
        resume_on_reset: false,
    }
}

pub(super) fn planned(dir: &OwnDir) -> (ValidatedTree, Admitted, ResumeOptions) {
    let mut tree = scan_run(dir);
    let options = options();
    let admitted = admit(&mut tree, &options, |id, agent| {
        reopenable(id, agent, &options).map(drop)
    })
    .unwrap();
    (tree, admitted, options)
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

/// A launch with a script for each helper reopened on a model not the launch's.
fn resume_config(dir: &OwnDir) -> LaunchConfig {
    LaunchConfig {
        bureau: Arc::new(Bureau::scripted(
            std::iter::repeat_with(Script::new).take(4),
        )),
        ..launch_config(dir, 3)
    }
}

pub(super) fn resume(dir: &OwnDir, tag: &str) -> crate::host::Host {
    let (tree, admitted, options) = planned(dir);
    let (host, staged) = crate::host::Host::resume(
        resume_config(dir),
        "system".into(),
        identity_engine(tag),
        &scripted("new-model", Script::new()),
        tree,
        admitted,
        &options,
    )
    .unwrap();
    assert_eq!(staged, []);
    host
}

/// Recover `tree` through assembly, returning what preflight found of each agent.
fn recover(
    dir: &OwnDir,
    tag: &str,
    cfg: LaunchConfig,
    tree: ValidatedTree,
    admitted: Admitted,
) -> (BTreeMap<AgentId, Outcome>, Assembled) {
    let options = options();
    let (prepared, outcomes) = preflight(
        cfg,
        "system".into(),
        identity_engine(tag),
        &scripted("new-model", Script::new()),
        &tree,
        &options,
    )
    .unwrap();
    let recovery = plan(tree, admitted, &options, &outcomes).unwrap();
    let seeds = recovery.seeds().to_vec();
    let recovered = recovery.commit(dir).unwrap();
    let run = crate::bus::Run::new(
        recovered.log,
        prepared.root_scope(),
        prepared.publisher().clone(),
    );
    (outcomes, prepared.assemble(run, recovered.contexts, &seeds))
}

fn lost(outcomes: &BTreeMap<AgentId, Outcome>, id: AgentId) -> &str {
    match outcomes.get(&id) {
        Some(Outcome::Lost(why)) => why,
        _ => panic!("agent {id} is not lost"),
    }
}

fn malformed_grants() -> RecordedGrants {
    RecordedGrants::decode(&ral_core::data::FOValue::Unit).unwrap()
}

fn openrouter(model: &str) -> Selected {
    Selected {
        service: "openrouter".into(),
        account: "openrouter".into(),
        ..Selected::for_test(model)
    }
}

#[test]
fn a_helper_that_cannot_reopen_is_closed_and_the_resume_succeeds() {
    enum Fault {
        Grant,
        Account,
        Cron,
    }
    for (fault, tag, says) in [
        (Fault::Grant, "lost-grant", "unusable recorded grants"),
        (Fault::Account, "lost-account", "openrouter"),
        (Fault::Cron, "lost-cron", "invalid cron"),
    ] {
        let dir = tmp(tag);
        let parent = founded(&dir, tag);
        let helper = parent.fresh_child_named("doomed").unwrap();
        let id = helper.id();
        match fault {
            Fault::Grant => {}
            Fault::Account => helper
                .address()
                .set_model_for_test(openrouter("some-model"))
                .unwrap(),
            Fault::Cron => {
                let booking = Schedule {
                    prompt: "wake".into(),
                    trigger: "cron".into(),
                    cron: Some("not a cron".into()),
                    next_unix_ms: crate::app::now_unix_ms() + 3_600_000,
                    fires: 0,
                    origin: ScheduleOrigin::Agent,
                };
                let _ = helper
                    .address()
                    .schedule("broken", booking, Vec::new())
                    .unwrap();
            }
        }
        drop((helper, parent));
        let (mut tree, admitted, _) = planned(&dir);
        if matches!(fault, Fault::Grant) {
            tree.agents.get_mut(&id).unwrap().started.grants = malformed_grants();
        }
        let cfg = LaunchConfig {
            bureau: Arc::new(Bureau::offline_for_test(CredentialStore::default())),
            ..launch_config(&dir, 3)
        };
        let (outcomes, assembled) = recover(&dir, tag, cfg, tree, admitted);
        let why = lost(&outcomes, id);
        assert!(why.contains(says), "{why}");
        assert!(assembled.fleet().registry.resolve("doomed").is_none());
        assert!(assembled.fleet().registry.resolve("main").is_some());
        drop(assembled);
        let tree = scan_run(&dir);
        assert!(!tree.forest.get(id).unwrap().is_open());
        assert!(tree.forest.get(AgentId::new(0)).unwrap().is_open());
    }
}

#[test]
fn a_lost_helpers_descendants_are_closed_and_never_booted() {
    let dir = tmp("lost-subtree");
    let parent = founded(&dir, "lost-subtree");
    let child = parent.fresh_child_named("child").unwrap();
    let grandchild = child.fresh_child_named("grandchild").unwrap();
    let ids = [child.id(), grandchild.id()];
    drop((grandchild, child, parent));
    let (mut tree, admitted, _) = planned(&dir);
    tree.agents.get_mut(&ids[0]).unwrap().started.grants = malformed_grants();
    let (outcomes, assembled) = recover(&dir, "lost-subtree", resume_config(&dir), tree, admitted);
    let _ = lost(&outcomes, ids[0]);
    assert!(
        !outcomes.contains_key(&ids[1]),
        "no outcome, so never booted"
    );
    assert!(
        ids.iter()
            .all(|&id| assembled.fleet().registry.get(id).is_none())
    );
    drop(assembled);
    let tree = scan_run(&dir);
    assert!(
        ids.iter()
            .all(|&id| !tree.forest.get(id).unwrap().is_open())
    );
}

#[test]
fn a_reopened_helper_keeps_its_recorded_model_without_a_listing() {
    let dir = tmp("kept-model");
    let parent = founded(&dir, "kept-model");
    let helper = parent.fresh_child_named("helper").unwrap();
    let id = helper.id();
    let saved = openrouter("withdrawn-model");
    helper.address().set_model_for_test(saved.clone()).unwrap();
    drop((helper, parent));
    let account = crate::provider::Account::built_in("openrouter");
    let mut store = CredentialStore::default();
    store.declare(account.clone());
    store.save_key(&account.id, "sk-test".into());
    let bureau = Arc::new(Bureau::offline_for_test(store));
    let (tree, admitted, _) = planned(&dir);
    let cfg = LaunchConfig {
        bureau: bureau.clone(),
        ..launch_config(&dir, 3)
    };
    let (outcomes, assembled) = recover(&dir, "kept-model", cfg, tree, admitted);
    assert!(matches!(
        &outcomes[&id],
        Outcome::Ready { selected, .. } if **selected == saved
    ));
    bureau.with_catalog(|catalog| assert_eq!(catalog.cached_listing(&account.id), None));
    drop(assembled);
    assert_eq!(
        scan_run(&dir).agents[&id].control.model().selected(),
        &saved
    );
}

#[test]
fn resumed_agent_keeps_completed_turns_and_adds_an_opening_note() {
    let dir = tmp("resume-agent");
    let mut root = founded(&dir, "resume-agent");
    close_exchange(&mut root, "before the crash", "saved answer");
    root.seam().certify().unwrap();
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
    helper.address().close(Cause::Ended, None).unwrap();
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
    let prefix = dir.read(RECORD).unwrap();
    let syncs = parent.seam().sync_count();
    let unwind = catch_unwind(AssertUnwindSafe(|| {
        grandchild
            .address()
            .inspect(|_| panic!("panic under the run lock"))
    }))
    .unwrap_err();
    assert_eq!(
        unwind.downcast_ref::<&str>(),
        Some(&"panic under the run lock")
    );
    assert!(matches!(
        address.rebound("must not install".into(), &mut parent.body.log),
        Err(Unavailable::Failed(_))
    ));
    assert!(!address.is_live());
    assert!(address.home().is_cancelled());
    assert_eq!(parent.seam().sync_count(), syncs);
    drop((grandchild, child, parent));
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
    let (prepared, _) = preflight(
        resume_config(&dir),
        "system".into(),
        identity_engine("resume-helper-grants"),
        &scripted("new-model", Script::new()),
        &tree,
        &options(),
    )
    .unwrap();
    assert_eq!(prepared.probe_grants(id), recorded);
}
