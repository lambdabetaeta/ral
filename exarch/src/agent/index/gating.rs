//! Which verbs and sections each grant admits to one agent's prompt.

use super::*;
use crate::provider::Provider;
use crate::provider::scripted::Script;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const PLACEHOLDER_PREFIX: &str = "@@EXARCH_";
const TAUGHT: [&str; 5] = ["Agents", "Roles", "Message board", "Spawned", "Reply"];

static NONE: BTreeSet<Address> = BTreeSet::new();

/// `(spawned, returns, spawns)` as a [`Grants`].
fn grants(held: [bool; 3], roles: &Roles) -> Grants<'_> {
    let [spawned, returns, spawns] = held;
    Grants {
        spawned: spawned.then_some("boss"),
        posts: spawned,
        returns,
        spawns,
        roles,
        mcp: &NONE,
    }
}

fn index() -> Arc<BuiltinIndex> {
    BuiltinIndex::resolve(vec![
        "exarch-agents".into(),
        "_internal".into(),
        "explainable".into(),
    ])
}

/// The names the index section lists for `grants`.
fn listed(index: &BuiltinIndex, grants: &Grants) -> Vec<String> {
    let section = index.section(grants);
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

/// `start` needs fuel and `reply`/`await` a return: the one verb stays while
/// either holds.
#[test]
fn the_agents_verb_is_withheld_only_when_neither_spawning_nor_returning() {
    let (index, roles) = (index(), Roles::default());
    for (spawns, returns) in [(false, false), (true, false), (false, true), (true, true)] {
        let names = listed(&index, &grants([false, returns, spawns], &roles));
        assert_eq!(
            names.contains(&"exarch-agents".to_string()),
            spawns || returns,
            "spawns = {spawns}, returns = {returns}"
        );
    }
}

#[test]
fn each_section_gates_on_its_own_grant_and_the_return_contract_comes_last() {
    let provider = Arc::new(Provider::scripted("small-model", Script::default()));
    let some = Roles(BTreeMap::from([("cheap".into(), provider)]));
    let none = Roles::default();
    let index = index();
    let taught_under = |held, roles| taught(&index.apply("", &grants(held, roles), "x"));
    assert_eq!(taught_under([false; 3], &some), [] as [&str; 0]);
    assert_eq!(taught_under([false, false, true], &none), ["Agents"]);
    let spawned = ["Message board", "Spawned"];
    assert_eq!(taught_under([true, false, false], &none), spawned);
    // A leaf agent with no fuel left still holds the return contract.
    assert_eq!(taught_under([false, true, false], &none), ["Reply"]);
    // One whose answer nobody waits for is not told that a question is answered.
    let asks = |held| {
        let prompt = index.apply("", &grants(held, &none), "x");
        prompt.contains("in a private post with the question")
    };
    assert!(asks([true, true, false]) && !asks([false, true, false]));
    assert_eq!(
        taught_under([true; 3], &some),
        TAUGHT,
        "every grant held: each section once, in order"
    );
}

#[test]
fn the_agents_own_name_fills_its_slot_whatever_it_is_granted() {
    let (index, roles) = (index(), Roles::default());
    let template = format!(
        "{} then {}",
        crate::prompt::NAME_PLACEHOLDER,
        crate::prompt::BUILTIN_INDEX_PLACEHOLDER
    );
    for held in [[false; 3], [true; 3]] {
        let prompt = index.apply(&template, &grants(held, &roles), "zed");
        assert!(prompt.starts_with("zed then "), "{prompt}");
        assert!(!prompt.contains(PLACEHOLDER_PREFIX), "{prompt}");
        assert_eq!(prompt.contains("started by `boss`"), held[0], "{prompt}");
    }
}
