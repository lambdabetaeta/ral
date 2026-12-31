//! One life, led over an engine in this process and over one across a socket.

use super::{begun, until_settled};
use crate::agent::testkit::{self, dropped, ral_call, scope_has, scripted, view_text};
use crate::agent::{Agent, LaunchConfig, LaunchEngine, RebindOutcome};
use crate::app::{EXARCH, ExarchateLock, Scratch};
use crate::host::Host;
use crate::policy::{Profile, for_workspace};
use crate::provider::Toolset;
use crate::provider::scripted::{Reply, Script};
use crate::record::recover::{self, OldShellStatus, ResumeOptions};
use crate::record::{AgentCommand, Cause, RECORD, Record, Survivors, Transcript};
use crate::test_helper::{FakeFactory, Guest};
use ral_core::authority::policy::GrantStack;
use ral_core::io::terminal::TerminalState;
use ral_core::own::OwnDir;
use ral_core::path::RemotePath;
use ral_core::process::SessionScope;
use std::sync::Arc;

#[test]
fn the_skills_workflow_runs_over_a_socket() {
    super::the_skills_stages_run(|launch| {
        Agent::socket_for_test(launch, FakeFactory::here([Guest::Spawns]))
    });
}

#[test]
fn an_agent_lives_alike_over_either_factory() {
    lives("home", |home| home);
    lives("socket", |home| LaunchEngine {
        factory: FakeFactory::here([Guest::Spawns]),
        ..home
    });
}

/// It claims nothing of commands left running, which the fake's reaper does not end.
fn lives(over: &str, made: impl Fn(LaunchEngine) -> LaunchEngine) {
    let scratch = Arc::new(Scratch::for_test(EXARCH, over).unwrap());
    let dir = scratch.test_sibling("exarchate").unwrap();
    let _lock = ExarchateLock::try_acquire(&dir).unwrap();
    let folder = |name: &str| {
        let dir = scratch.test_sibling(name).unwrap();
        std::fs::write(dir.path().join("note"), format!("in the {name}")).unwrap();
        let shared = [(dir.path().to_path_buf(), false)];
        let bounds = for_workspace(Profile::Reasonable, &shared, &scratch, &[]).unwrap();
        (dir.path().join("note"), bounds)
    };
    let (first, (grants, cwd)) = folder("first");
    let (second, (regrants, recwd)) = folder("second");
    let engine = |grants, cwd| {
        let home = LaunchEngine::home(scratch.clone(), cwd, grants, TerminalState::default());
        made(home.unwrap())
    };
    let config = || LaunchConfig {
        tools: Toolset::offered(false),
        ..LaunchConfig::for_test(&dir)
    };
    let binds = |agent: &mut Agent| {
        let bound = agent.ral(&SessionScope::default(), "let mark = 'made'", 10);
        assert!(!bound.failed, "{over}: {}", bound.text);
    };

    let quiet = scripted("test-model", Script::new());
    let system = || "system".to_owned();
    let mut root = Agent::born_for_test(config(), system(), engine(grants, cwd), quiet).unwrap();
    binds(&mut root);
    let mut helper = testkit::marshalled_child(&root, "helper", "`inherit");
    assert!(scope_has(&mut helper, "mark"), "{over}: from its parent");
    helper.mailbox.close(Cause::Ended, None).unwrap();
    drop(helper);
    let _ended = testkit::drain_one(&mut root.mailbox);

    root.clear().unwrap();
    assert!(!scope_has(&mut root, "mark"), "{over}: cleared");
    testkit::close_exchange(&mut root, "kept-question", "kept-answer");
    assert!(
        view_text(&mut root, &first)
            .unwrap()
            .contains("in the first")
    );

    let rebound = root.rebind(
        regrants.clone(),
        recwd.clone(),
        system(),
        Survivors::Spare,
        &SessionScope::default(),
    );
    assert_eq!(rebound, RebindOutcome::Rebound, "{over}");
    let bounded = |root: &mut Agent| {
        assert!(view_text(root, &second).unwrap().contains("in the second"));
        let denied = view_text(root, &first).unwrap_err();
        assert!(
            denied.contains("does not allow read access"),
            "{over}: {denied}"
        );
    };
    bounded(&mut root);

    binds(&mut root);
    root.engine().transport().disconnect(dropped());
    let unrun = root.ral(&SessionScope::default(), "return $mark", 10);
    assert!(
        unrun.failed && unrun.text.contains("did not run"),
        "{over}: {}",
        unrun.text
    );
    assert!(!scope_has(&mut root, "mark"), "{over}: replaced");
    bounded(&mut root);
    binds(&mut root);
    assert_eq!(testkit::host(root).end(), [""; 0], "{over}");

    let mut tree = recover::scan(dir.open_update(RECORD).unwrap(), &dir).unwrap();
    let options = ResumeOptions {
        now: crate::app::now_unix_ms(),
        headless: false,
        resume_on_reset: false,
        seed: None,
        shells: OldShellStatus::Here,
    };
    let admitted = crate::exarchates::admit_resume(&mut tree, &options).unwrap();
    let asks = Script::new()
        .then(Reply::tool_calls(vec![ral_call("mark", "return $mark")]))
        .then(Reply::text("looked"));
    let (host, _) = Host::resume(
        config(),
        system(),
        engine(regrants, recwd),
        Some(&scripted("test-model", asks)),
        tree,
        admitted,
        &options,
    )
    .unwrap();
    let root = host.children()[0];
    host.fleet()
        .exarchate
        .address(root)
        .unwrap()
        .say("look")
        .unwrap();
    let told = until_settled(&host, begun(&host));
    assert!(
        told.iter().any(
            |row| matches!(row, Record::Transcript(Transcript::ToolResult(result))
            if result.content.contains("undefined variable: $mark"))
        ),
        "{over}: {told:?}"
    );
    assert_eq!(host.end(), [""; 0], "{over}");
    let tree = recover::scan(dir.open_update(RECORD).unwrap(), &dir).unwrap();
    let kept = serde_json::to_string(&tree.replay.context(root).unwrap().rendered()).unwrap();
    assert!(
        kept.contains("kept-answer") && kept.contains("looked"),
        "{over}: {kept}"
    );
}

#[test]
fn a_root_on_another_machine_is_not_rebound() {
    let dir = OwnDir::for_test("rebind-far").unwrap();
    let factory = FakeFactory::new([Guest::Spawns]);
    let at = RemotePath::from_static("/tmp");
    let engine = LaunchEngine::remote(
        factory.clone(),
        at.clone(),
        Scratch::remote_env(&at),
        Vec::new(),
    );
    let quiet = scripted("test-model", Script::new());
    let mut root =
        Agent::born_for_test(LaunchConfig::for_test(&dir), "system".into(), engine, quiet).unwrap();
    let cwd = ral_core::host::cwd().unwrap();
    let refused = root.rebind(
        GrantStack::default(),
        cwd,
        "system".into(),
        Survivors::Spare,
        &SessionScope::default(),
    );
    assert!(
        matches!(&refused, RebindOutcome::Failed(why) if why.contains("another machine")),
        "{refused:?}"
    );
    assert_eq!(factory.dialled(), 1);
}

/// Whether the asking to take a folder back was answered, or the exarchate cut before.
#[cfg(feature = "vm")]
#[test]
fn a_machine_is_resumed_as_a_new_one_with_the_folders_that_were_not_asked_back() {
    use crate::exarchate::UserAction;
    use crate::folders::{Shares, ShellBackend, share_again};
    use crate::host::FolderHost;
    use crate::product::EXARCH_PRODUCT;
    use crate::record::{RecordedFolder, ShellLocation};
    use crate::vm::{Folder, Mounts, SharedFolder, opening_folders};
    use std::sync::Mutex;

    let shared = OwnDir::for_test("machine-folders").unwrap();
    let paths = ["asked", "a/kept", "b/kept"].map(|name| shared.path().join(name));
    for path in &paths {
        std::fs::create_dir_all(path).unwrap();
    }
    let folder_host = |folders: Vec<SharedFolder>| {
        let mounts = Mounts::for_test(|_| Ok(()), |_, _| Ok(vm_manager::WithdrawalProof::Removed));
        let place = ShellBackend::Machine(mounts);
        let shares = Shares::new(&EXARCH_PRODUCT, Profile::Reasonable, place, vec![], folders);
        Some(Mutex::new(Box::new(shares) as Box<dyn FolderHost>))
    };
    let config = |dir: &OwnDir, folders| LaunchConfig {
        tools: Toolset::offered(false),
        folder_host: folder_host(folders),
        ..LaunchConfig::for_test(dir)
    };
    let engine = || {
        let at = RemotePath::from_static("/tmp");
        let env = Scratch::remote_env(&at);
        LaunchEngine::remote(FakeFactory::new([Guest::Spawns]), at, env, Vec::new())
    };
    let system = || "system".to_owned();
    let done = || Reply::text("done");
    let model = || scripted("test-model", Script::new().then(done()).then(done()));
    let says = |host: &Host, words: &str| {
        let root = host.children()[0];
        let since = testkit::here(&host.fleet().exarchate);
        host.fleet()
            .exarchate
            .address(root)
            .unwrap()
            .say(words)
            .unwrap();
        until_settled(host, since)
    };
    let names = |folders: &[RecordedFolder]| -> Vec<(String, bool)> {
        let named = |folder: &RecordedFolder| (folder.name.clone(), folder.read_only);
        folders.iter().map(named).collect()
    };
    let kept = [("kept".to_owned(), false), ("kept 2".to_owned(), true)];

    let dir = OwnDir::for_test("machine-exarchate").unwrap();
    let chosen = [(&*paths[0], false), (&*paths[1], false), (&*paths[2], true)];
    let folders = opening_folders(chosen, Folder::admit).unwrap();
    let grants = ral_core::protocol::RecordedGrants::default();
    let (host, _) = Host::start(
        config(&dir, folders),
        system(),
        engine(),
        model(),
        grants,
        None,
    )
    .unwrap();
    let root = host.fleet().exarchate.address(host.children()[0]).unwrap();
    let open = AgentCommand::New {
        name: Some("second".into()),
    };
    root.act(UserAction::Command(open)).unwrap();
    let _ = says(&host, "hello");
    // Only the first agent changes the folders.
    let second = host.fleet().exarchate.address(host.children()[1]).unwrap();
    let _ = testkit::withdraw(&second, Survivors::Stop).unwrap();
    let _ = testkit::until_lines(&host.fleet().exarchate, begun(&host), |commits, _| {
        format!("{commits:?}").contains("Ask its first agent")
    });
    let _ = testkit::withdraw(&root, Survivors::Stop).unwrap();
    let _ = says(&host, "hello again");
    assert_eq!(host.end(), [""; 0]);

    let log = dir.read(RECORD).unwrap();
    let lines: Vec<_> = log.split_inclusive(|&byte| byte == b'\n').collect();
    let asking = lines
        .iter()
        .rposition(|line| String::from_utf8_lossy(line).contains("\"withdraw\""));
    let cut = lines[..=asking.expect("the asking is in the log")].concat();
    for (tag, log, gone) in [
        ("machine-whole", &log, false),
        ("machine-cut", &cut, false),
        ("machine-gone", &cut, true),
    ] {
        let dir = OwnDir::for_test(tag).unwrap();
        dir.write_new(RECORD, log, ral_core::path::Visibility::Private)
            .unwrap();
        let scan = || recover::scan(dir.open_update(RECORD).unwrap(), &dir).unwrap();
        let mut tree = scan();
        assert_eq!(*tree.replay.location(), ShellLocation::Machine);
        let had = tree.replay.shared();
        assert_eq!(names(&had), kept, "{tag}");
        if gone {
            std::fs::rename(&paths[2], shared.path().join("moved")).unwrap();
        }
        let (folders, left) = share_again(&EXARCH_PRODUCT, had, Profile::Reasonable, true);
        let kept = &kept[..folders.len()];
        assert_eq!((kept.len(), left.len()), if gone { (1, 1) } else { (2, 0) });
        let options = ResumeOptions {
            now: crate::app::now_unix_ms(),
            headless: false,
            resume_on_reset: false,
            seed: None,
            shells: OldShellStatus::NewMachine { left },
        };
        let admitted = crate::exarchates::admit_resume(&mut tree, &options).unwrap();
        let (host, _) = Host::resume(
            config(&dir, folders),
            system(),
            engine(),
            Some(&model()),
            tree,
            admitted,
            &options,
        )
        .unwrap();
        let told = says(&host, "again");
        let briefed = told.iter().find_map(|row| match row {
            Record::Transcript(Transcript::Briefed { text }) => Some(text),
            _ => None,
        });
        let briefed = briefed.expect("the agent is told of its folders");
        assert!(
            briefed.contains("/work/kept 2`, read-only") != gone && !briefed.contains("asked"),
            "{tag}: {briefed}"
        );
        assert_eq!(host.end(), [""; 0]);
        let tree = scan();
        assert_eq!(names(&tree.replay.shared()), kept, "{tag}");
        let log = String::from_utf8(dir.read(RECORD).unwrap()).unwrap();
        assert!(log.contains("The machine is a new one"), "{tag}");
        assert_eq!(log.contains("There is nothing at"), gone, "{tag}");
    }

    // A replacement symlink prevents the folder from being shared again.
    let tree = recover::scan(dir.open_update(RECORD).unwrap(), &dir).unwrap();
    std::os::unix::fs::symlink(shared.path().join("moved"), &paths[2]).unwrap();
    let (_, left) = share_again(
        &EXARCH_PRODUCT,
        tree.replay.shared(),
        Profile::Reasonable,
        true,
    );
    assert!(left[0].contains("now leads to"), "{left:?}");
}
