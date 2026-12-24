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
    const TAUGHT: [&str; 4] = ["Agents", "Roles", "Spawned", "Reply"];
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
    let sections: [&[&str]; 3] = [&["Agents"], &["Agents", "Spawned", "Reply"], &[]];
    for (agent, sections) in [&root, &child, &chat].into_iter().zip(sections) {
        let system = system_of(agent);
        assert_eq!(taught(&system), sections);
        let grants = agent.engine().read(None, |t| t.grants()).unwrap();
        assert!(system.contains(&prompt::with_grant(GRANT_PLACEHOLDER, &grants)));
    }
    for (agent, name, other) in [
        (&root, "'main'", "'helper'"),
        (&child, "'helper'", "'main'"),
    ] {
        let system = system_of(agent);
        assert!(system.contains(name) && !system.contains(other), "{system}");
        assert!(!system.contains(PLACEHOLDER_PREFIX), "{system}");
        let scratch = agent
            .engine()
            .read(None, |t| t.env_var(crate::app::SCRATCH_VAR));
        let scratch = scratch.unwrap().expect("the engine names its scratch");
        assert!(system.contains(&scratch), "{system}");
    }
}

/// A guest root carries its ceiling unresolved in `FreshSession::host_config`, beside no
/// grants resolved on this host: the only wire root there is.
#[cfg(unix)]
#[test]
fn a_guest_root_carries_its_ceiling_unresolved() {
    use ral_core::authority::grant::value::Grant;
    use ral_core::data::datum::Datum;
    let factory = FakeFactory::new(Guest::Closes);
    let ceiling = Grant::deny_all();
    let engine = LaunchEngine::far(
        factory.engine(None).unwrap(),
        factory,
        FarPath::from_static("/work"),
        &FarPath::from_static("/tmp"),
        ceiling.clone(),
    );
    let LaunchEngine::Wire(wire) = engine else {
        panic!("a guest engine is a wire engine");
    };
    assert!(
        wire.session.ceiling.is_empty(),
        "{:?}",
        wire.session.ceiling
    );
    assert_eq!(wire.session.host_config, ceiling.encode());
}

/// EOF before attach is `Closed`; an unknown definition is `Refused`.
#[cfg(unix)]
#[test]
fn startup_preserves_disconnect_cause() {
    let (spec, session) = crate::boot::test_attach();
    let lost = |spec, guest| match location::attach(
        FakeFactory::new(guest).engine(None).unwrap(),
        Attach::fresh(spec, session.clone()),
        None,
    ) {
        Err(Unbooted::Disconnected { lost, .. }) => lost,
        Err(unmade) => panic!("not a disconnect cause: {unmade:?}"),
        Ok(_) => panic!("an engine that never attached"),
    };
    assert!(matches!(
        lost(spec, Guest::Closes),
        Disconnect::Lost(ral_core::fact::ConnectionFailure::Closed(_)),
    ));
    let unknown = EngineSpec::new("unknown-definition");
    assert!(matches!(
        lost(unknown, Guest::Spawns),
        Disconnect::Refused(_)
    ));
}
