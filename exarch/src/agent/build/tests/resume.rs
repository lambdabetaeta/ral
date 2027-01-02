use super::*;
use crate::agent::recover::{Assembled, preflight, reopenable};
use crate::app::BOARD;
use crate::provider::credential::CredentialStore;
use crate::provider::{ProviderSource, ProviderStores};
use crate::record::posting::draft;
use crate::record::recover::{
    Outcome, ResumeEvidence, ResumeOptions, ValidatedTree, admit, plan, scan,
};
use crate::record::tests::listening;
use crate::record::{Audience, Cause, PostingId};
use crate::record::{ModelSelection, Schedule, ScheduleOrigin, Sender, Status, Transcript};
use genai::chat::ChatRole;
use ral_core::process::SessionScope;
use std::collections::BTreeMap;
use std::io::Write as _;

pub(super) fn scan_exarchate(dir: &OwnDir) -> ValidatedTree {
    scan(dir.open_update(RECORD).unwrap(), dir).unwrap()
}

pub(super) fn options() -> ResumeOptions {
    ResumeOptions {
        now: crate::app::now_unix_ms(),
        headless: false,
        seed: None,
        resume_on_reset: false,
        shells: crate::record::recover::OldShellStatus::Here,
    }
}

pub(super) fn planned(dir: &OwnDir) -> (ValidatedTree, ResumeEvidence, ResumeOptions) {
    let mut tree = scan_exarchate(dir);
    let options = options();
    let admitted = admit(&mut tree, &options, reopenable).unwrap();
    (tree, admitted, options)
}

pub(super) fn started(dir: &OwnDir, tag: &str) -> Agent {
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
        provider_source: Arc::new(ProviderSource::scripted(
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
        Some(&scripted("new-model", Script::new())),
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
    tag: &str,
    cfg: LaunchConfig,
    tree: ValidatedTree,
    admitted: ResumeEvidence,
) -> (BTreeMap<AgentId, Outcome>, Assembled) {
    let options = options();
    let (prepared, outcomes) = preflight(
        cfg,
        "system".into(),
        identity_engine(tag),
        Some(&scripted("new-model", Script::new())),
        &tree,
    )
    .unwrap();
    let recovery = plan(tree, admitted, &options, &outcomes, None, None).unwrap();
    let recovered = recovery.commit().unwrap();
    let exarchate = crate::exarchate::Exarchate::new(recovered.log, prepared.root_scope());
    (outcomes, prepared.assemble(exarchate, recovered.contexts))
}

fn openrouter(model: &str) -> ModelSelection {
    ModelSelection {
        service: "openrouter".into(),
        account: "openrouter".into(),
        ..ModelSelection::for_test(model)
    }
}

/// Unusable grants, an account without a login and a broken cron each lose
/// their helper alone, with its descendants, and the resume succeeds.
#[test]
fn a_lost_helpers_descendants_are_closed_and_never_booted() {
    let dir = tmp("lost-helpers");
    let parent = started(&dir, "lost-helpers");
    let helpers = ["grants", "account"].map(|name| parent.fresh_child_named(name).unwrap());
    let grandchild = helpers[0].fresh_child_named("grandchild").unwrap();
    let kept = parent.fresh_child_named("kept").unwrap();
    let launched = ModelSelection::for_test("new-model");
    kept.address().set_model_for_test(launched).unwrap();
    let selected = openrouter("some-model");
    helpers[1].address().set_model_for_test(selected).unwrap();
    let ids = helpers.each_ref().map(Agent::id);
    let (under, kept_id) = (grandchild.id(), kept.id());
    drop((grandchild, helpers, kept, parent));

    let (mut tree, admitted, _) = planned(&dir);
    let malformed = RecordedGrants::decode(&ral_core::data::FOValue::Unit).unwrap();
    tree.replay.head_mut(ids[0]).started.grants = malformed;
    let cfg = LaunchConfig {
        provider_source: Arc::new(ProviderSource::Live(ProviderStores::offline_for_test(
            CredentialStore::default(),
        ))),
        ..launch_config(&dir, 3)
    };
    let (outcomes, assembled) = recover("lost-helpers", cfg, tree, admitted);
    for (id, says) in ids
        .iter()
        .zip(["recorded by another version of exarch", "openrouter"])
    {
        assert!(
            matches!(&outcomes[id], Outcome::Lost(why) if why.contains(says)),
            "{says}"
        );
    }
    assert!(!outcomes.contains_key(&under), "no outcome: never booted");
    let lost = [ids.as_slice(), &[under]].concat();
    let exarchate = &assembled.fleet().exarchate;
    assert!(lost.iter().all(|&id| exarchate.address(id).is_err()));
    assert!(exarchate.named("exarch").is_ok() && exarchate.named("kept").is_ok());
    drop(assembled);
    let tree = scan_exarchate(&dir);
    let open = |id| tree.replay.forest().get(id).unwrap().is_open();
    assert!(!lost.iter().any(|&id| open(id)));
    assert!(open(AgentId::new(0)) && open(kept_id));
}

#[test]
fn a_root_keeps_its_recorded_model_unless_the_launch_names_one() {
    let dir = tmp("root-model");
    drop(started(&dir, "root-model"));
    let resumed = |named: Option<&Arc<Provider>>| {
        let (tree, admitted, options) = planned(&dir);
        let (host, _) = crate::host::Host::resume(
            resume_config(&dir),
            "system".into(),
            identity_engine("root-model"),
            named,
            tree,
            admitted,
            &options,
        )
        .unwrap();
        assert_eq!(host.end(), [] as [String; 0]);
        let tree = scan_exarchate(&dir);
        let root = tree.replay.control(AgentId::new(0));
        let record = String::from_utf8(dir.read(RECORD).unwrap()).unwrap();
        (
            root.model().selected().model.clone(),
            record.contains("model_changed"),
        )
    };
    assert_eq!(resumed(None), ("old-model".into(), false));
    let named = scripted("new-model", Script::new());
    assert_eq!(resumed(Some(&named)), ("new-model".into(), true));
}

#[test]
fn a_resumed_agent_keeps_its_cache_key_and_knows_another_model_has_read_nothing() {
    let dir = tmp("cache-key");
    let mut root = started(&dir, "cache-key");
    close_exchange(&mut root, "read", "by the old model");
    let helper = root.fresh_child_named("helper").unwrap();
    let key = root.cache_key();
    assert_ne!(key, helper.cache_key());
    drop((helper, root));
    let (tree, admitted, _) = planned(&dir);
    let (_, assembled) = recover("cache-key", resume_config(&dir), tree, admitted);
    let agent = assembled.agent(AgentId::new(0));
    assert_eq!(agent.cache_key(), key);
    assert!(agent.body.cached_at().is_some(), "answered just now");
    assert!(agent.body.cache_lost(true, crate::app::now_unix_ms()));
}

#[test]
fn a_reopened_helper_keeps_its_recorded_model_without_a_listing() {
    let dir = tmp("kept-model");
    let parent = started(&dir, "kept-model");
    let helper = parent.fresh_child_named("helper").unwrap();
    let id = helper.id();
    let saved = openrouter("withdrawn-model");
    helper.address().set_model_for_test(saved.clone()).unwrap();
    drop((helper, parent));
    let account = crate::provider::Account::built_in("openrouter");
    let mut store = CredentialStore::default();
    store.declare(account.clone());
    account.save("sk-test".into());
    let provider_source = Arc::new(ProviderSource::Live(ProviderStores::offline_for_test(
        store,
    )));
    let (tree, admitted, _) = planned(&dir);
    let cfg = LaunchConfig {
        provider_source,
        ..launch_config(&dir, 3)
    };
    let (outcomes, assembled) = recover("kept-model", cfg, tree, admitted);
    assert!(matches!(
        &outcomes[&id],
        Outcome::Ready { selected, .. } if **selected == saved
    ));
    assert_eq!(account.listing(), None);
    drop(assembled);
    assert_eq!(
        scan_exarchate(&dir).replay.control(id).model().selected(),
        &saved
    );
}

#[test]
fn resumed_agent_keeps_completed_turns_and_adds_an_opening_note() {
    let dir = tmp("resume-agent");
    let mut root = started(&dir, "resume-agent");
    close_exchange(&mut root, "before the crash", "saved answer");
    root.emitter().certify().unwrap();
    let before = root.rendered_messages();
    let card = pin(&root, "tasks");
    let bytes = dir.read(RECORD).unwrap().len() as u64;
    drop(root);
    let host = resume(&dir, "resume-agent");
    let pins = (host.fleet().exarchate.address(AgentId::new(0)).unwrap())
        .inspect(|view| view.pins().values().cloned().collect::<Vec<_>>())
        .unwrap();
    assert_eq!(pins, [Arc::new(card)]);
    let resumed = host.resumed()[&AgentId::new(0)];
    assert_eq!(resumed.turn, 2);
    assert_eq!(resumed.bytes, bytes);
    assert_eq!(host.end(), [] as [String; 0]);
    let tree = scan_exarchate(&dir);
    let records = crate::record::read_records(&dir.path().join(RECORD)).unwrap();
    let prompts = records
        .iter()
        .filter(|record| matches!(record, Record::Transcript(Transcript::System { .. })));
    assert_eq!(prompts.count(), 1, "the same prompt is not recorded again");
    let after = tree.replay.context(AgentId::new(0)).unwrap().rendered();
    assert!(is_began(&before[0]), "{before:?}");
    assert_eq!(
        serde_json::to_vec(&after[..before.len()]).unwrap(),
        serde_json::to_vec(&before).unwrap()
    );
    let [note, passed_on] = &after[before.len()..] else {
        panic!("a note, and what it passes on: {after:?}");
    };
    assert_eq!(
        [&note.role, &passed_on.role],
        [&ChatRole::System, &ChatRole::User]
    );
    let [note, passed_on] = [note, passed_on].map(|m| m.content.first_text().unwrap());
    assert!(passed_on.contains("Pins: tasks."), "{passed_on}");
    assert!(!note.contains("tasks"), "{note}");
    for loss in ["bindings", "cwd", "scratch", "workers"] {
        assert!(
            note.to_lowercase().contains(loss),
            "resume note must name {loss}: {note}"
        );
    }
}

#[test]
fn an_ending_that_nobody_had_read_is_told_by_one_resume() {
    use ral_core::shell::runtime::{Done, DoneEvent, WorkerId};
    let dir = tmp("resume-ending");
    let root = started(&dir, "resume-ending");
    root.address().worker(0).post_ending(DoneEvent {
        id: WorkerId(3),
        title: "tests".into(),
        elapsed_ms: 1,
        outcome: Done::Ok(()),
    });
    root.emitter().certify().unwrap();
    drop(root);
    for _ in 0..2 {
        assert_eq!(resume(&dir, "resume-ending").end(), [] as [String; 0]);
        let tree = scan_exarchate(&dir);
        let told = tree.replay.context(AgentId::new(0)).unwrap().rendered();
        let told = told.iter().filter_map(|m| m.content.first_text());
        let told = told.map(|text| text.matches("errand #3 (tests) finished").count());
        assert_eq!(told.sum::<usize>(), 1);
    }
}

#[test]
fn resume_allocates_above_closed_and_open_heads() {
    let dir = tmp("resume-ids");
    let root = started(&dir, "resume-ids");
    let helper = root.fresh_child_named("old-helper").unwrap();
    let id = helper.id();
    helper.mailbox.close(Cause::Ended, None).unwrap();
    let closed = dir.read(RECORD).unwrap();
    drop((helper, root));
    assert_eq!(
        dir.read(RECORD).unwrap(),
        closed,
        "cutting the root writes no line"
    );
    let host = resume(&dir, "resume-ids");
    assert!(host.fleet().exarchate.allocate().unwrap() > id);
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn a_poisoned_rebind_cuts_without_an_epoch_and_the_tree_resumes() {
    use crate::record::Unavailable;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let dir = tmp("resume-poisoned-rebind");
    let mut parent = started(&dir, "resume-poisoned-rebind");
    let child = parent.fresh_child_named("child").unwrap();
    let grandchild = child.fresh_child_named("grandchild").unwrap();
    let ids = [parent.id(), child.id(), grandchild.id()];
    let address = parent.address().clone();
    let prefix = dir.read(RECORD).unwrap();
    let syncs = parent.emitter().sync_count();
    let poison = || {
        grandchild
            .address()
            .inspect(|_| panic!("under the exarchate's lock"))
    };
    assert!(catch_unwind(AssertUnwindSafe(poison)).is_err());
    assert!(matches!(
        parent
            .mailbox
            .rebound("must not install".into(), &mut parent.body.log),
        Err(Unavailable::Failed(_))
    ));
    assert!(!address.is_live());
    assert!(address.home().is_cancelled());
    assert_eq!(parent.emitter().sync_count(), syncs);
    drop((grandchild, child, parent));
    assert_eq!(dir.read(RECORD).unwrap(), prefix);

    let host = resume(&dir, "resume-poisoned-rebind");
    for id in ids {
        let address = host.fleet().exarchate.address(id).unwrap();
        assert!(address.is_live());
        assert_eq!(address.who().root().id, ids[0]);
    }
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn resumed_root_keeps_the_seed_reply_without_reporting_again() {
    let dir = tmp("resume-published-status");
    let mut root = started(&dir, "resume-published-status");
    root.seed("go".into());
    let _exchange = root.take_exchange().unwrap();
    let status = Status::Replied(ral_core::data::FOValue::Unit);
    root.mailbox.deliver_report(status.clone()).unwrap();
    let before = root
        .address()
        .inspect(|view| view.status_at().map(|(line, _)| line))
        .unwrap()
        .unwrap();
    drop(root);
    let host = resume(&dir, "resume-published-status");
    let addr = host.fleet().exarchate.address(AgentId::new(0)).unwrap();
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
    let parent = started(&dir, "resume-helper-grants");
    let grant = format!(
        "`restrict [allow: [read: [`absolute '{}']]]",
        ral_core::path::shown(paths[0].parent().unwrap())
    );
    let helper = marshalled_child(&parent, "narrow", &grant);
    let id = helper.id();
    let recorded = helper.body.log.grants().clone();
    assert_ne!(recorded, RecordedGrants::default());
    drop((helper, parent));
    let tree = scan_exarchate(&dir);
    let (prepared, _) = preflight(
        resume_config(&dir),
        "system".into(),
        identity_engine("resume-helper-grants"),
        Some(&scripted("new-model", Script::new())),
        &tree,
    )
    .unwrap();
    assert_eq!(prepared.probe_grants(id), recorded);
}

/// The line that holds an event is in the log whole or not at all: a resume finds the event once,
/// or the cursor before it, and so does the next.
#[test]
fn a_cut_neither_loses_nor_doubles_what_a_listener_heard() {
    let before = (None, false, Some("c0"));
    let after = (Some(Some("c1")), false, Some("c1"));
    let refused = (Some(None), false, None);
    for (n, (heard, rings, cursor)) in [before, after, refused]
        .into_iter()
        .flat_map(|cut| [cut, (cut.0, true, cut.2)])
        .enumerate()
    {
        let dir = tmp("heard");
        let tag = format!("heard-{n}");
        let parent = started(&dir, &tag);
        let ear = parent.listening_child("ear", listening("c0")).unwrap();
        let child = ear.id();
        if rings {
            let due = Schedule {
                prompt: "look".into(),
                trigger: "after 1s".into(),
                cron: None,
                next_unix_ms: 0,
                fires: 0,
                origin: ScheduleOrigin::Agent,
            };
            let scope = SessionScope::default();
            let _ = ear.mailbox.schedule("tick", due, vec![], &scope).unwrap();
        }
        if let Some(next) = heard {
            let next = next.map(Into::into);
            ear.address().hear("event".into(), next).unwrap();
        }
        ear.emitter().certify().unwrap();
        drop((ear, parent));

        for _ in 0..2 {
            let (tree, admitted, _) = planned(&dir);
            let (_, assembled) = recover(&tag, resume_config(&dir), tree, admitted);
            let ear = assembled.agent(child).address();
            let found = ear.inspect(|view| {
                let posts = view.mail().pending();
                let heard = posts.filter(|(_, post)| matches!(post.sender, Sender::Server));
                let on = view.listening().map(|on| on.cursor.clone());
                (heard.count(), on, view.schedules().is_empty())
            });
            let events = usize::from(heard.is_some());
            assert!(ear.who().listens() && ear.who().fuel == 0);
            assert_eq!(
                found.unwrap(),
                (events, cursor.map(Into::into), true),
                "cut {n}"
            );
        }
    }
}

#[test]
fn a_board_that_cannot_be_read_refuses_the_resume_and_a_lost_one_does_not() {
    let dir = tmp("resume-board");
    let root = started(&dir, "resume-board");
    let note = || said(Audience::Public, "#note".into());
    let _ = root.mailbox.post(note(), true).unwrap();
    let mut helper = root.fresh_child().unwrap();
    let id = helper.id();
    let _task = helper.take_exchange().expect("the task is taken up");
    let answer = said(Audience::Public, "@exarch found".into());
    assert!(helper.mailbox.post(answer, true).unwrap().answers.is_some());
    drop((helper, root));
    let mut board = dir.open_update(BOARD).unwrap();
    board.write_all(&[b'x'; 200]).unwrap();
    let written = dir.read(RECORD).unwrap();
    let (tree, admitted, options) = planned(&dir);
    let refused = crate::host::Host::resume(
        resume_config(&dir),
        "system".into(),
        identity_engine("resume-board"),
        None,
        tree,
        admitted,
        &options,
    );
    let why = refused.err().expect("an unreadable board").to_string();
    assert!(why.contains(BOARD), "{why}");
    assert_eq!(dir.read(RECORD).unwrap(), written);
    board.set_len(0).unwrap();
    let host = resume(&dir, "resume-board");
    let root = host.fleet().exarchate.address(AgentId::new(0)).unwrap();
    assert_eq!(root.as_owner().post(note(), true).unwrap().id, PostingId(3));
    let paid = scan_exarchate(&dir)
        .replay
        .control(id)
        .mail()
        .status()
        .cloned();
    assert!(matches!(paid, Some((_, Status::Failed(Cause::Restarted)))));
    assert_eq!(host.end(), [] as [String; 0]);
}

#[test]
fn a_public_post_cut_before_its_line_is_told_to_nobody_however_often_resumed() {
    let dir = tmp("resume-untold");
    let root = started(&dir, "resume-untold");
    let new = draft(Audience::Public, "#note");
    root.address()
        .exarchate()
        .board()
        .post(new, |_| ())
        .unwrap();
    drop(root);
    for _ in 0..2 {
        assert_eq!(resume(&dir, "resume-untold").end(), [] as [String; 0]);
    }
    assert_eq!(scan_exarchate(&dir).replay.postings(), PostingId(1));
}
