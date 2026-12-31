//! What one agent's prompt names: its builtins and its sections.

use super::*;
use crate::exarchate::{IdleLimit, ReportsTo};
use crate::provider::Provider;
use crate::provider::scripted::Script;
use crate::record::AgentId;
use ral_core::process::SessionScope;
use std::collections::BTreeMap;
use std::sync::Arc;

const PLACEHOLDER_PREFIX: &str = "@@EXARCH_";
const TAUGHT: [&str; 8] = [
    "Tasks",
    "The person",
    "Agents",
    "Roles",
    "MCP servers",
    "Message board",
    "Spawned",
    "Reply",
];

fn who(id: u64, name: &str, fuel: u32, reports_to: ReportsTo) -> Arc<AgentIdentity> {
    let home = SessionScope::default();
    AgentIdentity::new(AgentId::new(id), name.into(), fuel, &home, reports_to)
}

/// The person's agent, a helper with and without fuel, a listener, and one that
/// converses without fuel.
fn agents() -> [Arc<AgentIdentity>; 5] {
    let root = who(0, "root", 1, ReportsTo::Human { returns: false });
    let under = || ReportsTo::Parent {
        parent: Arc::clone(&root),
        idle: IdleLimit::Never,
    };
    let listener = ReportsTo::Listener(Arc::clone(&root));
    [
        who(1, "helper", 1, under()),
        who(2, "leaf", 0, under()),
        who(3, "ear", 0, listener),
        who(4, "spent", 0, ReportsTo::Human { returns: false }),
        root,
    ]
}

fn index() -> Arc<BuiltinIndex> {
    let asked = Ask::VARIANTS.iter().flat_map(|&ask| verbs(ask));
    let others = ["_internal", "explainable"].map(String::from);
    BuiltinIndex::resolve(asked.chain(others).collect())
}

/// The names the index section lists for `who`.
fn listed(index: &BuiltinIndex, who: &AgentIdentity) -> Vec<String> {
    let section = index.section(who);
    let (_, names) = section.rsplit_once("\n\n").expect("a heading, then names");
    names.split(", ").map(str::to_string).collect()
}

/// The taught sections `prompt` carries, in order.
fn taught(prompt: &str) -> Vec<&'static str> {
    prompt
        .lines()
        .filter_map(|line| {
            let heading = line.strip_prefix("# ")?;
            TAUGHT.into_iter().find(|taught| *taught == heading)
        })
        .collect()
}

#[test]
fn a_builtin_is_named_where_it_is_not_refused() {
    let index = index();
    for who in agents() {
        let names = listed(&index, &who);
        for &ask in Ask::VARIANTS {
            for verb in verbs(ask) {
                assert_eq!(
                    names.contains(&verb),
                    refusal(&who, ask).is_none(),
                    "{} and {verb}",
                    who.name
                );
            }
        }
    }
}

#[test]
fn each_agent_is_taught_what_it_may_do_and_the_return_contract_comes_last() {
    let provider = Arc::new(Provider::scripted("small-model", Script::default()));
    let roles = Roles(BTreeMap::from([("cheap".into(), provider)]));
    let server = BTreeSet::from(["https://one.example/mcp".parse().unwrap()]);
    let index = index();
    let [helper, leaf, ear, spent, root] =
        agents().map(|who| taught(&index.apply("", &who, &roles, &server)));
    let board = "Message board";
    let mcp = "MCP servers";
    assert_eq!(root, ["Tasks", "The person", "Agents", "Roles", mcp, board]);
    assert_eq!(spent, ["Tasks", "The person", mcp, board]);
    assert_eq!(
        helper,
        ["Tasks", "Agents", "Roles", mcp, board, "Spawned", "Reply"]
    );
    assert_eq!(leaf, ["Tasks", mcp, board, "Spawned", "Reply"]);
    assert_eq!(ear, [mcp]);
}

#[test]
fn the_agents_own_name_fills_its_slot_and_its_parents_the_spawned_section() {
    let index = index();
    let template = format!(
        "{} then {}",
        crate::prompt::NAME_PLACEHOLDER,
        crate::prompt::BUILTIN_INDEX_PLACEHOLDER
    );
    for who in agents() {
        let prompt = index.apply(&template, &who, &Roles::default(), &BTreeSet::new());
        let name = format!("{} then ", who.name);
        assert!(prompt.starts_with(&name), "{prompt}");
        assert!(!prompt.contains(PLACEHOLDER_PREFIX), "{prompt}");
        assert_eq!(
            prompt.contains("started by `root`"),
            who.parent().is_some() && !who.listens(),
            "{prompt}"
        );
    }
}
