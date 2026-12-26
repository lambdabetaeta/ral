//! One life, led over an engine in this process and over one across a wire.

use super::until_settled;
use crate::agent::testkit::{self, dropped, ral_call, scope_has, scripted, view_text};
use crate::agent::{Agent, LaunchConfig, LaunchEngine, RebindOutcome};
use crate::app::{EXARCH, RunLock, Scratch};
use crate::host::Host;
use crate::policy::{Profile, for_workspace};
use crate::provider::Toolset;
use crate::provider::scripted::{Reply, Script};
use crate::record::recover::{self, ResumeOptions, Shells};
use crate::record::{Cause, RECORD, Record, Survivors, Transcript};
use crate::test_helper::{FakeFactory, Guest};
use ral_core::authority::grant::value::Grant;
use ral_core::authority::policy::GrantStack;
use ral_core::io::terminal::TerminalState;
use ral_core::own::OwnDir;
use ral_core::path::FarPath;
use ral_core::process::SessionScope;
use std::sync::Arc;

#[test]
fn an_agent_lives_alike_over_either_factory() {
    lives("home", |home| home);
    lives("wire", |home| LaunchEngine {
        factory: FakeFactory::here([Guest::Spawns]),
        ..home
    });
}

/// It claims nothing of commands left running, which the fake's reaper does not end.
fn lives(over: &str, made: impl Fn(LaunchEngine) -> LaunchEngine) {
    let scratch = Arc::new(Scratch::for_test(EXARCH, over).unwrap());
    let run = scratch.test_sibling("run").unwrap();
    let _lock = RunLock::try_acquire(&run).unwrap();
    let folder = |name: &str| {
        let dir = scratch.test_sibling(name).unwrap();
        std::fs::write(dir.path().join("note"), format!("in the {name}")).unwrap();
        let shared = [(dir.path().to_path_buf(), false)];
        let bounds = for_workspace(Profile::Reasonable, &shared, &scratch).unwrap();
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
        ..LaunchConfig::for_test(&run)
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

    let rebound = root.rebind(regrants.clone(), recwd.clone(), system(), Survivors::Spare);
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

    let mut tree = recover::scan(run.open_update(RECORD).unwrap(), &run).unwrap();
    let options = ResumeOptions {
        now: crate::app::now_unix_ms(),
        headless: false,
        resume_on_reset: false,
        seed: None,
        shells: Shells::Here,
    };
    let admitted = crate::runs::admit_resume(&mut tree, &options).unwrap();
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
    host.fleet().log.address(root).unwrap().say("look").unwrap();
    let told = until_settled(&host);
    assert!(
        told.iter().any(
            |row| matches!(row, Record::Transcript(Transcript::ToolResult(result))
            if result.content.contains("undefined variable: $mark"))
        ),
        "{over}: {told:?}"
    );
    assert_eq!(host.end(), [""; 0], "{over}");
    let tree = recover::scan(run.open_update(RECORD).unwrap(), &run).unwrap();
    let kept = serde_json::to_string(&tree.replay.context(root).unwrap().rendered()).unwrap();
    assert!(
        kept.contains("kept-answer") && kept.contains("looked"),
        "{over}: {kept}"
    );
}

#[test]
fn a_root_on_another_machine_is_not_rebound() {
    let run = OwnDir::for_test("rebind-far").unwrap();
    let factory = FakeFactory::new([Guest::Spawns]);
    let at = FarPath::from_static("/tmp");
    let engine = LaunchEngine::far(
        factory.clone(),
        at.clone(),
        Scratch::far_env(&at),
        Grant::default(),
    );
    let quiet = scripted("test-model", Script::new());
    let mut root =
        Agent::born_for_test(LaunchConfig::for_test(&run), "system".into(), engine, quiet).unwrap();
    let cwd = ral_core::host::cwd().unwrap();
    let refused = root.rebind(
        GrantStack::default(),
        cwd,
        "system".into(),
        Survivors::Spare,
    );
    assert!(
        matches!(&refused, RebindOutcome::Failed(why) if why.contains("another machine")),
        "{refused:?}"
    );
    assert_eq!(factory.dialled(), 1);
}
