//! Fleet startup failures and per-agent prompts.

use super::*;
use crate::prompt::{self, GRANT_PLACEHOLDER};

const PLACEHOLDER_PREFIX: &str = "@@EXARCH_";

/// A baked prompt as `assemble` leaves it: every per-agent slot unresolved.
fn template() -> String {
    prompt::render(&[
        (None, "persona".into()),
        (
            Some("Builtins"),
            prompt::BUILTIN_INDEX_PLACEHOLDER.to_string(),
        ),
        (
            Some("Host"),
            prompt::host_section(ral_core::test_helper::process_cwd().as_path()),
        ),
    ])
}

fn system_of(agent: &Agent) -> String {
    agent.body.log.context().system().to_string()
}

/// The grant-taught sections `system` carries, in the order it carries them.
fn taught(system: &str) -> Vec<&'static str> {
    const TAUGHT: [&str; 5] = ["Agents", "Roles", "Message board", "Spawned", "Reply"];
    system
        .lines()
        .filter_map(|line| {
            let heading = line.strip_prefix("# ")?;
            TAUGHT.into_iter().find(|taught| *taught == heading)
        })
        .collect()
}

fn launched(tools: Toolset, returns: bool) -> Agent {
    let mut launch = TestLaunch::new(&template());
    launch.policy.returns = returns;
    launch.policy.tools = tools;
    Agent::for_test_with(launch).unwrap()
}

/// Each agent resolves the template under its own name, scratch and grants. The
/// fuelled root teaches spawning only; its child is spawned and returns, and
/// the return contract comes last. Chat, without tools, teaches no family.
#[test]
fn each_agent_resolves_the_template_under_its_own_name_and_grants() {
    let root = launched(Toolset::offered(false), false);
    let child = root.fresh_child_named("helper").unwrap();
    let chat = launched(Toolset::default(), true);
    let sections: [&[&str]; 3] = [
        &["Agents", "Message board"],
        &["Agents", "Message board", "Spawned", "Reply"],
        &[],
    ];
    for (agent, sections) in [&root, &child, &chat].into_iter().zip(sections) {
        let system = system_of(agent);
        assert_eq!(taught(&system), sections);
        let grants = agent
            .engine()
            .read(&SessionScope::default(), |t| t.grants())
            .unwrap();
        assert!(system.contains(&prompt::with_grant(GRANT_PLACEHOLDER, &grants)));
    }
    for (agent, name, other) in [
        (&root, "'exarch'", "'helper'"),
        (&child, "'helper'", "'exarch'"),
    ] {
        let system = system_of(agent);
        assert!(system.contains(name) && !system.contains(other), "{system}");
        assert!(!system.contains(PLACEHOLDER_PREFIX), "{system}");
        let scratch = agent.engine().read(&SessionScope::default(), |t| {
            t.env_var(crate::app::SCRATCH_VAR)
        });
        let scratch = scratch.unwrap().expect("the engine names its scratch");
        assert!(system.contains(&scratch), "{system}");
    }
}

/// A guest root carries its ceiling unresolved in `FreshSession::host_config`, beside no
/// grants resolved on this host: the only socket root there is.
#[cfg(unix)]
#[test]
fn a_guest_root_carries_its_ceiling_unresolved() {
    use ral_core::authority::grant::value::{Grant, Side, listed};
    use ral_core::data::datum::Datum;
    let factory = FakeFactory::new([Guest::Closes]);
    let grant = Grant {
        allow: Side {
            read: listed([]),
            run: listed([]),
            ..Side::default()
        },
        ..Grant::default()
    };
    let ceiling = vec![(("the root's".into(), grant), vec![])];
    let engine = LaunchEngine::remote(
        factory,
        RemotePath::from_static("/work"),
        ral_core::environ::EnvVars::new(),
        ceiling.clone(),
    );
    assert!(
        engine.session.ceiling.is_empty(),
        "{:?}",
        engine.session.ceiling
    );
    assert_eq!(engine.session.host_config, ceiling.encode());
}

/// EOF before attach is `Closed`; a `host_config` that is no grant is `Refused`.
#[cfg(unix)]
#[test]
fn startup_preserves_disconnect_cause() {
    let lost = |guest, session| {
        let dialled = FakeFactory::new([guest]).dial().expect("a guest");
        match dialled.attach(
            ral_core::protocol::Origin::Fresh(session),
            &ral_core::process::SessionScope::default(),
        ) {
            Err(lost) => lost,
            Ok(_) => panic!("an engine that never attached"),
        }
    };
    assert!(matches!(
        lost(Guest::Closes, crate::boot::test_session()),
        Disconnect::Lost(ral_core::fact::ConnectionFailure::Closed(_)),
    ));
    let no_grant = FreshSession {
        host_config: ral_core::data::datum::tag("no-grant", None),
        ..crate::boot::test_session()
    };
    assert!(matches!(
        lost(Guest::Spawns, no_grant),
        Disconnect::Refused(_)
    ));
}
