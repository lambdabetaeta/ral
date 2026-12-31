//! Per-agent resolution of the launch's prompt: the builtin index filtered by
//! the agent's own grants, its name, and the sections those grants teach.

use crate::agent::enquiry::refusal;
use crate::bus::AgentIdentity;
use crate::enquiry::Ask;
use crate::mcp::Address;
use crate::prompt::{BUILTIN_INDEX_PLACEHOLDER, NAME_PLACEHOLDER};
use crate::provider::roles::Roles;
use std::collections::BTreeSet;
use strum::VariantArray as _;

fn servers(mcp: &BTreeSet<Address>) -> String {
    let listed: Vec<_> = mcp.iter().map(|address| format!("\n- {address}")).collect();
    let about = "You may call these MCP servers, which `mcp-list` and `mcp-call` take by address; \
                 a token saved for one goes with each call to it:\n";
    format!("{about}{}", listed.concat())
}

/// The verbs that ask `asked`.
fn verbs(asked: Ask) -> Vec<String> {
    match asked {
        Ask::McpList | Ask::McpCall => vec![asked.to_string()],
        // The library's tasks and goal are pins.
        Ask::Pins => ["exarch-pins", "exarch-tasks", "exarch-goal"]
            .map(String::from)
            .into(),
        _ => vec![format!("exarch-{asked}")],
    }
}

/// Every verb the product installs, resolved once from a booted engine's
/// builtin names — the set is fixed per product, so no later prompt
/// resolution asks an engine again. Shared by a whole fleet: a fork or enquiries
/// spawn applies its own grants against its parent's resolution.
pub(crate) struct BuiltinIndex {
    /// Sorted and deduped: the shell's installed builtins, the documented
    /// prelude, and the agent library — ral closures sourced from `agent.ral`,
    /// not registered builtins, hence
    /// [`agent_library_docs`](crate::library::agent_library_docs).
    /// The engine's names keep the `_`-prefixed internals, so the filter
    /// lives here and covers all three.
    names: Vec<String>,
}

impl BuiltinIndex {
    /// `builtins` is the engine's own table, as `Transport::builtin_names`
    /// reads it.
    pub(crate) fn resolve(builtins: Vec<String>) -> std::sync::Arc<Self> {
        let prelude = ral_core::shell::builtins::help::prelude_names()
            .into_iter()
            .map(str::to_string);
        let library = crate::library::agent_library_docs()
            .into_iter()
            .map(|(name, _doc)| name);
        let mut names: Vec<String> = builtins
            .into_iter()
            .chain(prelude)
            .chain(library)
            .filter(|n| !n.starts_with('_'))
            .collect();
        names.sort_unstable();
        names.dedup();
        std::sync::Arc::new(Self { names })
    }

    /// The index section for one agent: names only, since the agent
    /// `explain`s any one for its docs on demand, minus those it is refused.
    fn section(&self, who: &AgentIdentity) -> String {
        let withheld: BTreeSet<String> = (Ask::VARIANTS.iter())
            .filter(|&&ask| refusal(who, ask).is_some())
            .flat_map(|&ask| verbs(ask))
            .collect();
        let names: Vec<&str> = (self.names.iter())
            .filter(|&name| !withheld.contains(name))
            .map(String::as_str)
            .collect();
        format!(
            "Every builtin and prelude function, by name: call `explain <name>` for any one's signature and docs:\n\n{}",
            names.join(", ")
        )
    }

    /// Resolve `template` for one agent: fill both placeholders, the index and
    /// the agent's own name, then append what its authorities teach, the return
    /// contract last, where recency carries. A fresh model therefore sees
    /// neither a verb nor a section it is certain to be refused.
    ///
    /// The name is unconditional: an agent with no fuel and no return still
    /// appears in every roster and can still be messaged.
    pub(crate) fn apply(
        &self,
        template: &str,
        who: &AgentIdentity,
        roles: &Roles,
        mcp: &BTreeSet<Address>,
    ) -> String {
        let mut resolved = template
            .replace(BUILTIN_INDEX_PLACEHOLDER, &self.section(who))
            .replace(NAME_PLACEHOLDER, &who.name);
        let mut teach = |held: bool, heading: &str, body: &str| {
            if held {
                append_section(&mut resolved, heading, body);
            }
        };
        let may = |ask| refusal(who, ask).is_none();
        let spawns = who.fuel > 0;
        // A listener's shell is no snapshot.
        let spawned = who.parent().filter(|_| !who.listens());
        teach(may(Ask::Pins), "Tasks", include_str!("../../data/tasks.md"));
        teach(
            may(Ask::Give) && may(Ask::Config),
            "The person",
            include_str!("../../data/person.md"),
        );
        teach(spawns, "Agents", include_str!("../../data/agents.md"));
        teach(spawns && !roles.is_empty(), "Roles", &roles.prompt());
        teach(!mcp.is_empty(), "MCP servers", &servers(mcp));
        teach(
            may(Ask::Board),
            "Message board",
            include_str!("../../data/board.md"),
        );
        if let Some(parent) = spawned {
            let taught = include_str!("../../data/spawned.md").replace("{PARENT}", &parent.name);
            teach(true, "Spawned", &taught);
        }
        teach(who.returns(), "Reply", include_str!("../../data/reply.md"));
        resolved
    }
}

/// Append a late-bound prompt section while keeping the renderer's one-blank-
/// line spacing and final newline, even for a custom base supplied by a host.
fn append_section(prompt: &mut String, heading: &str, body: &str) {
    prompt.truncate(prompt.trim_end().len());
    prompt.push_str("\n\n# ");
    prompt.push_str(heading);
    prompt.push_str("\n\n");
    prompt.push_str(body.trim_end());
    prompt.push('\n');
}

#[cfg(test)]
mod gating;
