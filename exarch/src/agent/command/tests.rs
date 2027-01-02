use crate::agent::spawn::attend_test;
use crate::agent::testkit::{self, set_provider};
use crate::agent::{Agent, TestLaunch};
use crate::exarchate::UserAction;
use crate::exarchate::{Next, all_commits, commits_after};
use crate::provider::credential::CredentialStore;
use crate::provider::fixture::Peer;
use crate::provider::scripted::{Reply, Script};
use crate::provider::state;
use crate::provider::{
    Account, Choice, EXECUTOR, Login, PickByName, ProviderSource, ProviderStores, Tuning,
    UpstreamList, unrecorded,
};
use crate::record::{
    AgentCommand, Commit, Control, FolderChange, Forensic, Memory, PostId, RECORD, Record,
    Survivors, Transcript, ViewEvent,
};
use ral_core::own::OwnDir;
use ral_core::process::{RootCause, SessionScope};
use ral_core::sync::LockExt as _;
use ral_core::test_helper::eventually;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[test]
fn commands_after_a_display_first_failure_do_not_open_or_rewrite_sessions() {
    let session = Agent::for_test("system").unwrap();
    let (exarchate, id) = (session.fleet.exarchate.clone(), session.id());
    let born = testkit::seen(&exarchate, id).map(|(writes, _)| writes);
    assert!(born.is_some());
    let dir = session.dir();
    let before = dir.read(RECORD).unwrap();
    let recorder = session.emitter();
    recorder.fail_after(0);
    recorder
        .emit(crate::record::ViewEvent::Thinking {
            text: "failed display".into(),
        })
        .unwrap_err();
    let handle = session.address();
    assert!(
        handle
            .act(UserAction::Command(AgentCommand::New {
                name: Some("must-not-open".into()),
            }))
            .is_err()
    );
    assert!(
        handle
            .act(UserAction::Command(AgentCommand::Clear))
            .is_err()
    );
    assert!(!handle.is_live());
    assert_eq!(dir.read(RECORD).unwrap(), before);
    assert_eq!(
        testkit::seen(&exarchate, id).map(|(writes, _)| writes),
        born
    );
}

fn take(session: &mut Agent, action: UserAction) -> (PostId, u64, Vec<Commit>) {
    take_within(session, action, &SessionScope::default())
}

fn take_within(
    session: &mut Agent,
    action: UserAction,
    within: &SessionScope,
) -> (PostId, u64, Vec<Commit>) {
    let post = session.address().act(action).unwrap();
    let recorder = session.emitter();
    let posted = recorder.exarchate().written().unwrap();
    assert_eq!(posted.commit, post.get());
    let before = recorder.sync_count();
    let Next::Command { mut offered, .. } = session.mailbox.next() else {
        panic!("a queued command offers a hand");
    };
    assert!(
        super::take_front(
            &mut offered,
            &mut session.body,
            &session.state,
            &session.fleet,
            within
        )
        .unwrap()
        .is_none()
    );
    drop(offered);
    let synced = session.emitter().sync_count() - before;
    let tail = crate::exarchate::commits_after(session.emitter(), Some(posted));
    (post, synced, tail)
}

#[test]
fn clear_and_dismiss_commit_each_take_with_its_effect() {
    let mut first = Agent::for_test("system").unwrap();
    let session = testkit::human_child(&mut first, Memory::Amnemon, None).unwrap();
    let handle = session.address();
    let clear = handle
        .act(UserAction::Command(AgentCommand::Clear))
        .unwrap();
    let close = handle
        .act(UserAction::Command(AgentCommand::Dismiss))
        .unwrap();
    let id = handle.id();
    let fleet = session.fleet.clone();
    let recorder = session.emitter().clone();
    let before = recorder.sync_count();
    let since = testkit::here(&fleet.exarchate);
    assert_eq!(
        attend_test(session).unwrap().join(),
        [] as [std::string::String; 0]
    );
    let commits = all_commits(&fleet.exarchate, Some(since));
    let lines: Vec<_> = commits.chunk_by(|a, b| a.number() == b.number()).collect();
    let [[cleared], [closed]] = lines.as_slice() else {
        panic!("one decision per command, with no terminal line");
    };
    assert_eq!((cleared.agent(), closed.agent()), (id, id));
    assert!(
        matches!(cleared.records().first.value(), Record::Control(Control::Taken { posts })
        if posts.iter().copied().eq([clear]))
    );
    assert!(matches!(closed.values().as_slice(), [
        Record::Control(Control::Taken { posts }), Record::Control(Control::SessionClosed),
    ] if posts.iter().copied().eq([close])));
    assert!(matches!(
        &cleared.values()[1..],
        [
            Record::Control(Control::Cleared),
            Record::Transcript(Transcript::Cleared)
        ]
    ));
    let syncs = recorder.sync_targets();
    let paid = &syncs[usize::try_from(before).unwrap()..];
    assert_eq!(paid, [cleared.number(), closed.number()]);
    assert_eq!(
        recorder.exarchate().written().unwrap(),
        crate::record::Cursor {
            commit: closed.number(),
            end: closed.bytes().end,
        },
        "no terminal line"
    );
}

#[test]
fn resources_command_runs_while_quiesced_once_without_opening_a_job() {
    let mut first = Agent::for_test("system").unwrap();
    let session = testkit::human_child(&mut first, Memory::Amnemon, None).unwrap();
    let handle = session.address();
    let post = handle
        .act(UserAction::Command(AgentCommand::Resources))
        .unwrap();
    handle
        .act(UserAction::Command(AgentCommand::Dismiss))
        .unwrap();
    let recorder = session.emitter().clone();
    let before = recorder.sync_count();
    let fleet = session.fleet.clone();
    let since = testkit::here(&fleet.exarchate);
    let teardown = attend_test(session).unwrap().join();
    assert_eq!(teardown, [] as [String; 0]);
    assert_eq!(recorder.sync_count() - before, 1, "only the close syncs");
    let commits = all_commits(&fleet.exarchate, Some(since));
    let [take, close] = commits.as_slice() else {
        panic!("the command takes, then the close, with no job and no request: {commits:?}");
    };
    let [
        Record::Control(Control::Taken { posts }),
        Record::Display(ViewEvent::Readout { card }),
    ] = take.values()[..]
    else {
        panic!("the card on the take line: {take:?}");
    };
    assert!(posts.iter().copied().eq([post]));
    let [_, crate::card::Mark::Fields { rows }] = card.marks() else {
        panic!("the agent's resource matrix")
    };
    assert!(rows.iter().any(|row| row.label == "workers.running"));
    assert!(matches!(
        close.values().last(),
        Some(Record::Control(Control::SessionClosed))
    ));
}

#[test]
fn a_lost_resources_probe_is_a_note_on_the_take_line() {
    let mut session = Agent::for_test("system").unwrap();
    session.engine().transport().disconnect(testkit::dropped());
    let (post, syncs, commits) = take(&mut session, UserAction::Command(AgentCommand::Resources));
    assert_eq!(syncs, 0);
    let [commit] = commits.as_slice() else {
        panic!("one take line: {commits:?}");
    };
    assert!(matches!(commit.values().as_slice(), [
        Record::Control(Control::Taken { posts }), Record::Forensic(Forensic::SystemNote { .. }),
    ] if posts.iter().copied().eq([post])));
}

#[test]
fn the_first_agent_refuses_to_be_dismissed_behind_a_job_and_once_quiesced() {
    let mut session = Agent::for_test("system").unwrap();
    let address = session.address().clone();
    let dismiss = || UserAction::Command(AgentCommand::Dismiss);
    let during = address.clone();
    let held = Reply::text("one").meanwhile(move || {
        during.act(dismiss()).unwrap();
    });
    let script = Script::new().then(held).then(Reply::text("two"));
    set_provider(&mut session, testkit::scripted("test-model", script));
    let fleet = session.fleet.clone();
    let told = |found: fn(&Record) -> bool| {
        let commits = all_commits(&fleet.exarchate, None);
        let records = commits.into_iter().flat_map(Commit::into_records);
        records.filter(|record| found(record.value())).count()
    };
    let until = |found: fn(&Record) -> bool, count| {
        let all = || (told(found) == count).then_some(());
        eventually(Duration::from_secs(10), all).expect("the agent goes on");
    };
    let refusal: fn(&Record) -> bool = |record| {
        matches!(record, Record::Forensic(Forensic::Error { text })
            if text.contains("first agent, and stays"))
    };

    address.say("work").unwrap();
    session.launch();
    until(refusal, 1);
    until(
        |record| matches!(record, Record::Control(Control::JobSettled { .. })),
        1,
    );
    address.act(dismiss()).unwrap();
    until(refusal, 2);
    address.say("more").unwrap();
    until(|record| testkit::answers(record, "two"), 1);
    assert!(address.is_live());
    fleet.exarchate.end(RootCause::Cancelled);
    assert_eq!(fleet.join_children(), [] as [String; 0]);
}

/// Check that a folder change is refused for this agent.
fn refused_change(session: &mut Agent) {
    let change = FolderChange::Withdraw {
        folder: 0,
        survivors: Survivors::Spare,
    };
    let (post, _, commits) = take(session, UserAction::Command(AgentCommand::Folder(change)));
    let [commit] = commits.as_slice() else {
        panic!("one take line: {commits:?}");
    };
    assert!(
        matches!(commit.values().as_slice(), [
            Record::Control(Control::Taken { posts }),
            Record::Forensic(Forensic::Error { text }),
        ] if posts.iter().copied().eq([post]) && text.contains("nothing changed")),
        "{commit:?}"
    );
}

#[test]
fn a_change_of_folders_is_refused_where_there_is_no_ground() {
    let mut session = Agent::for_test("system").unwrap();
    refused_change(&mut session);
}

#[test]
fn a_change_of_folders_is_refused_a_helper() {
    let (folder_host, told) = testkit::plain_folder_host();
    let mut launch = TestLaunch::new("system");
    launch.policy.folder_host = folder_host;
    let root = Agent::for_test_with(launch).unwrap();
    let mut helper = testkit::marshalled_child(&root, "helper", "`inherit");
    testkit::take_task(&mut helper.mailbox);
    refused_change(&mut helper);
    assert!(told.try_recv().is_err(), "nothing was rebound");
}

mod rewrite;

/// A conversing root whose model commands mint from `scripts`.
fn minting(scripts: Vec<Script>, max_tokens: Option<u32>) -> Agent {
    conversing(ProviderSource::scripted(scripts), max_tokens)
}

fn conversing(source: ProviderSource, max_tokens: Option<u32>) -> Agent {
    let mut launch = TestLaunch::new("system");
    launch.policy.returns = false;
    launch.policy.provider_source = Arc::new(source);
    launch.policy.max_tokens = max_tokens;
    Agent::for_test_with(launch).unwrap()
}

fn routed_pick() -> PickByName {
    PickByName {
        account: "openrouter".into(),
        model: "switched-model".into(),
        via: Some(UpstreamList::parse("deepinfra/fp8").unwrap()),
        tuning: Tuning {
            temperature: Some(0.7),
            top_p: Some(0.9),
            effort: Some(genai::chat::ReasoningEffort::Medium),
        },
    }
}

fn is_pick(selected: &crate::provider::ModelSelection, pick: &PickByName) -> bool {
    selected.model == pick.model
        && selected.account == pick.account
        && selected.via == pick.via
        && selected.tuning == pick.tuning
}

#[test]
fn a_model_command_records_its_outcome_on_the_take_line_and_syncs_only_success() {
    let unscripted = "this scripted session has no script left to mint switched-model";
    let stopped = "stopped before this was done (cancelled)";
    for refused in [Some(unscripted), Some(stopped), None] {
        let scripted = refused != Some(unscripted);
        let mut session = minting(scripted.then(Script::new).into_iter().collect(), None);
        let within = SessionScope::default();
        if refused == Some(stopped) {
            within.cancel(RootCause::Cancelled);
        }
        let pick = routed_pick();
        let old = session.body.client.selected().clone();
        let action = UserAction::Command(AgentCommand::Model(pick.clone()));
        let (post, syncs, commits) = take_within(&mut session, action, &within);
        let [commit] = commits.as_slice() else {
            panic!("one take line: {commits:?}");
        };
        let records = commit.values();
        let [Record::Control(Control::Taken { posts }), outcome] = records.as_slice() else {
            panic!("take and outcome: {records:?}");
        };
        assert!(posts.iter().copied().eq([post]));
        let recorded = session.address().inspect(|view| view.selected().clone());
        let recorded = recorded.unwrap();
        assert_eq!(&recorded, session.body.client.selected());
        assert_eq!(syncs, u64::from(refused.is_none()));
        if let Some(why) = refused {
            assert!(matches!(outcome, Record::Forensic(Forensic::Error { text })
                if *text == format!("could not switch to switched-model: {why}")));
            assert_eq!(recorded, old);
        } else {
            assert!(
                matches!(outcome, Record::Control(Control::ModelChanged { selected }) if *selected == recorded)
            );
            assert!(is_pick(&recorded, &pick));
        }
    }
}

#[test]
fn a_stop_ends_a_switch_that_waits_for_a_silent_service() {
    let mut peer = EXECUTOR.block_on(Peer::start());
    let mut account = Account::built_in("openai");
    account.service.endpoint = format!("{}/v1/", peer.url);
    account.save("sk-test".into());
    let mut store = CredentialStore::default();
    store.declare(account);
    let source = ProviderSource::Live(ProviderStores::offline_for_test(store));
    let mut session = conversing(source, None);
    let old = session.body.client.selected().clone();
    let pick = PickByName {
        account: "openai".into(),
        via: None,
        ..routed_pick()
    };
    let action = UserAction::Command(AgentCommand::Model(pick));
    let within = SessionScope::default();
    let began = Instant::now();
    let (_, _, commits) = std::thread::scope(|threads| {
        threads.spawn(|| {
            EXECUTOR.block_on(peer.request());
            within.cancel(RootCause::Cancelled);
        });
        take_within(&mut session, action, &within)
    });
    let [commit] = commits.as_slice() else {
        panic!("one take line: {commits:?}");
    };
    assert!(
        matches!(commit.values().as_slice(), [
            Record::Control(Control::Taken { .. }),
            Record::Forensic(Forensic::Error { text }),
        ] if text == "could not switch to switched-model: stopped before this was done (cancelled)"),
        "{commit:?}"
    );
    assert_eq!(session.body.client.selected(), &old);
    // Well short of the 30 s that a request has.
    assert!(began.elapsed() < Duration::from_secs(20));
}

#[test]
fn a_switch_that_cannot_be_certified_is_not_saved_and_that_is_told() {
    let mut session = minting(vec![Script::new()], None);
    let project = OwnDir::for_test("uncertified-switch").unwrap();
    let saved = &session.fleet.launch.policy.saved_model;
    saved.lock_ignore_poison().project = Ok(project.clone());
    let action = UserAction::Command(AgentCommand::Model(routed_pick()));
    session.address().act(action).unwrap();
    let Next::Command { mut offered, .. } = session.mailbox.next() else {
        panic!("a queued command offers a hand");
    };
    let recorder = session.body.log.emitter();
    recorder.before_sync(|| Err(std::io::Error::other("the disk is full")));
    let (body, fleet) = (&mut session.body, &session.fleet);
    assert!(
        super::take_front(
            &mut offered,
            body,
            &session.state,
            fleet,
            &SessionScope::default()
        )
        .is_err()
    );
    assert_eq!(state::load(&project), None);
    let troubles = fleet.exarchate.live().look(|state| state.troubles.clone());
    assert!(
        matches!(&troubles[..], [why] if why.contains("switched-model is not saved")
            && why.contains("the disk is full")),
        "{troubles:?}"
    );
}

#[test]
fn switching_from_a_shared_plan_records_the_launch_cap_not_the_old_clients_cap() {
    let mut session = minting(vec![Script::new()], Some(731));
    let plan = Choice {
        account: Account::login(Login::Chatgpt, "plan", "plan@example.test"),
        model: "shared-plan".into(),
        via: None,
    };
    let old = ProviderSource::scripted([Script::new()])
        .build(&plan, &Tuning::default(), Some(731), &unrecorded())
        .unwrap();
    assert_eq!(old.selected().max_tokens, None);
    set_provider(&mut session, old);
    take(
        &mut session,
        UserAction::Command(AgentCommand::Model(routed_pick())),
    );
    let selected = session.address().inspect(|view| view.selected().clone());
    assert_eq!(selected.unwrap().max_tokens, Some(731));
}

/// If `steer` left the open command in the taken items, it would run again.
#[test]
fn a_drained_open_command_is_removed_with_its_post() {
    use crate::record::Memory::{Amnemon, Mnemon};
    for (memory, name) in [
        (Amnemon, None),
        (Mnemon, None),
        (Amnemon, Some("named")),
        (Mnemon, Some("named")),
    ] {
        let mut session = Agent::for_test("system").unwrap();
        let recorder = session.emitter().clone();
        let before = recorder.exarchate().written().unwrap();
        let exarchate = recorder.exarchate();
        let newborn = exarchate.allocate().unwrap().get() + 1;
        let name = name.map(str::to_owned);
        let open = match memory {
            Amnemon => AgentCommand::New { name },
            Mnemon => AgentCommand::Branch { name },
        };
        let _post = session.address().act(UserAction::Command(open)).unwrap();

        let mut offered = session.mailbox.drain().unwrap();
        let mut passes = 0;
        while offered.front().is_some() && passes < 2 {
            super::take_front(
                &mut offered,
                &mut session.body,
                &session.state,
                &session.fleet,
                &SessionScope::default(),
            )
            .unwrap();
            passes += 1;
        }
        assert_eq!(passes, 1, "{memory:?}: the hand is drained");
        drop(offered);
        assert_eq!(exarchate.allocate().unwrap().get(), newborn + 1);
        let children = session.fleet.exarchate.roots();
        assert!(children.iter().any(|child| child.id().get() == newborn));
        assert!(commits_after(&recorder, Some(before)).iter().all(|commit| {
            commit
                .values()
                .iter()
                .all(|row| !matches!(row, Record::Forensic(Forensic::Error { .. })))
        }));
        // As `Host` ends an exarchate: the hatched root is on a thread of its own.
        session.fleet.exarchate.end(RootCause::Cancelled);
        assert_eq!(session.fleet.join_children(), [] as [String; 0]);
    }
}

#[cfg(unix)]
#[test]
fn a_stop_with_no_job_ends_a_new_that_waits_for_an_engine() {
    use crate::test_helper::{FakeFactory, Guest};
    use std::sync::atomic::{AtomicBool, Ordering};
    let frozen = Arc::new(AtomicBool::new(false));
    let factory = FakeFactory::new([Guest::Freezes(Arc::clone(&frozen))]);
    let launch = TestLaunch::new("system");
    let (mut session, _scratch) = Agent::socket_for_test(launch, factory);
    let new = AgentCommand::New {
        name: Some("unopened".into()),
    };
    session.address().act(UserAction::Command(new)).unwrap();
    frozen.store(true, Ordering::SeqCst);
    let address = session.address().clone();
    let Next::Command {
        mut offered,
        within,
    } = session.mailbox.next()
    else {
        panic!("a queued command offers a hand");
    };
    address.act(UserAction::Stop(None)).unwrap();
    let (body, state) = (&mut session.body, &session.state);
    super::take_front(&mut offered, body, state, &session.fleet, &within).unwrap();
    drop(offered);
    frozen.store(false, Ordering::SeqCst);
    assert_eq!(address.queued(), [] as [String; 0]);
    assert!(session.fleet.exarchate.named("unopened").is_err());
    let told = crate::exarchate::commits(session.emitter());
    let told = told.last().expect("the command's line");
    assert!(
        told.values()
            .iter()
            .any(|row| matches!(row, Record::Forensic(Forensic::Error { .. }))),
        "{told:?}"
    );
}
