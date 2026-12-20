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
    Agent::for_test_with(TestLaunch {
        returns,
        tools,
        ..TestLaunch::new(&template())
    })
    .unwrap()
}

#[test]
fn a_new_agents_prompt_carries_its_own_name_grant_and_scratch() {
    let dir = tmp("startup-prompt");
    let agent = Agent::born_for_test(
        LaunchConfig {
            system: template(),
            ..launch_config(&dir, 0)
        },
        identity_engine("startup-prompt"),
        scripted("test-model", Script::new()),
    )
    .unwrap();
    let system = system_of(&agent);
    assert!(!system.contains(PLACEHOLDER_PREFIX), "{system}");
    assert!(system.contains("'main'"), "{system}");
    let scratch = agent
        .engine()
        .read(|t| t.env_var(crate::app::SCRATCH_VAR))
        .unwrap()
        .expect("an identity engine names its scratch");
    assert!(system.contains(&scratch), "{system}");
    let grants = agent.engine().read(|t| t.grants()).unwrap();
    assert!(system.contains(&prompt::with_grant(GRANT_PLACEHOLDER, &grants)));
}

#[test]
fn each_agent_resolves_the_template_under_its_own_name_and_grants() {
    let parent = launched(Toolset::offered(false), false);
    let child = parent.fresh_child_named("helper").unwrap();
    let (parent_system, child_system) = (system_of(&parent), system_of(&child));
    for system in [&parent_system, &child_system] {
        assert!(!system.contains(PLACEHOLDER_PREFIX), "{system}");
    }
    assert!(parent_system.contains("'main'") && !parent_system.contains("'helper'"));
    assert!(child_system.contains("'helper'") && !child_system.contains("'main'"));
    // The fuelled root without a return teaches spawning only; its child is
    // spawned and returns, and the return contract comes last.
    assert_eq!(taught(&parent_system), ["Agents"]);
    assert_eq!(taught(&child_system), ["Agents", "Spawned", "Reply"]);
}

/// Chat keeps the engine's grant and nothing else: no index, no family section.
#[test]
fn a_chat_prompt_resolves_the_grant_but_teaches_no_family() {
    let chat = launched(Toolset::default(), true);
    let system = system_of(&chat);
    assert!(!system.contains(GRANT_PLACEHOLDER), "{system}");
    assert!(taught(&system).is_empty(), "{system}");
    assert_eq!(
        taught(&system_of(&launched(Toolset::offered(false), true))),
        ["Agents", "Reply"],
        "the same grants teach sections once tools are offered"
    );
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
    let engine = LaunchEngine::guest(
        factory.engine().unwrap(),
        factory,
        GuestPath::from_static("/work"),
        &GuestPath::from_static("/tmp"),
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
        FakeFactory::new(guest).engine().unwrap(),
        Attach::fresh(spec, session.clone()),
    ) {
        Err(Unbooted::Disconnected { lost, .. }) => lost,
        Err(unmade) => panic!("not a disconnect cause: {unmade:?}"),
        Ok(_) => panic!("an engine that never attached"),
    };
    assert!(matches!(
        lost(spec, Guest::Closes),
        Disconnect::Lost(ral_core::fact::ConnectionFailure::Closed(_)),
    ));
    let unknown = EngineSpec::new("unknown-definition", session.cwd.clone());
    assert!(matches!(
        lost(unknown, Guest::Spawns),
        Disconnect::Refused(_)
    ));
}
