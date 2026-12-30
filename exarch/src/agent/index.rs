//! Per-agent resolution of the launch's prompt: the builtin index filtered by
//! the agent's own grants, its name, and the sections those grants teach.

use crate::mcp::Address;
use crate::prompt::{BUILTIN_INDEX_PLACEHOLDER, NAME_PLACEHOLDER};
use crate::provider::roles::Roles;
use std::borrow::Cow;
use std::collections::BTreeSet;

/// One agent's construction-fixed authorities — the same facts the enquiries reads
/// when refusing, so prompt and refusal cannot disagree.
pub(crate) struct Grants<'a> {
    /// The parent of an agent that was given a task.
    pub spawned: Option<&'a str>,
    pub posts: bool,
    pub returns: bool,
    pub spawns: bool,
    pub roles: &'a Roles,
    /// The MCP servers that the config files and `--extend` name.
    pub mcp: &'a BTreeSet<Address>,
}

/// Each grant admits a family of verbs to the index and, where the family has
/// one, a prompt section teaching it: `(held, verbs, section)`. In section
/// order — the return contract last, where recency carries. Both filters are
/// prompt-only; the enquiries remains the runtime authority, this spares the model
/// a step finding out.
///
/// `exarch-agents` is one builtin covering two grants that do not coincide: `start`
/// needs spawn fuel, but `reply`/`await` need only a returning role — a leaf
/// agent with no fuel left still holds `reply`. So the verb name is withheld
/// only when *neither* grant holds, while the sections that teach it each
/// gate on their own grant alone.
type Section = Option<(&'static str, Cow<'static, str>)>;
fn families(g: &Grants) -> [(bool, &'static [&'static str], Section); 7] {
    let returns = g.returns;
    [
        (g.spawns || returns, &["exarch-agents"], None),
        (
            g.spawns,
            &[],
            Some((
                "Agents",
                Cow::Borrowed(include_str!("../../data/agents.md")),
            )),
        ),
        (
            g.spawns && !g.roles.is_empty(),
            &[],
            Some(("Roles", Cow::Owned(g.roles.prompt()))),
        ),
        (
            !g.mcp.is_empty(),
            &[],
            Some(("MCP servers", Cow::Owned(servers(g.mcp)))),
        ),
        (
            g.posts,
            &["exarch-board"],
            Some((
                "Message board",
                Cow::Borrowed(include_str!("../../data/board.md")),
            )),
        ),
        (
            g.spawned.is_some(),
            &[],
            g.spawned.map(|parent| {
                let taught = include_str!("../../data/spawned.md").replace("{PARENT}", parent);
                ("Spawned", Cow::Owned(taught))
            }),
        ),
        (
            returns,
            &[],
            Some(("Reply", Cow::Borrowed(include_str!("../../data/reply.md")))),
        ),
    ]
}

fn servers(mcp: &BTreeSet<Address>) -> String {
    let listed: Vec<_> = mcp.iter().map(|address| format!("\n- {address}")).collect();
    let about = "You may call these MCP servers, which `mcp-list` and `mcp-call` take by address; \
                 a token saved for one goes with each call to it:\n";
    format!("{about}{}", listed.concat())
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
    /// `explain`s any one for its docs on demand, minus every family whose
    /// grant is absent.
    fn section(&self, grants: &Grants) -> String {
        let families = families(grants);
        let withheld = |name: &str| {
            families
                .iter()
                .any(|(held, verbs, _)| !held && verbs.contains(&name))
        };
        let names: Vec<&str> = self
            .names
            .iter()
            .map(String::as_str)
            .filter(|n| !withheld(n))
            .collect();
        format!(
            "Every builtin and prelude function, by name: call `explain <name>` for any one's signature and docs:\n\n{}",
            names.join(", ")
        )
    }

    /// Resolve `template` for one agent: fill both placeholders — the
    /// grant-filtered index and the agent's own name — then append each held
    /// family's section. A fresh model therefore sees neither a verb nor a
    /// prompt section it is certain to be refused.
    ///
    /// The name is unconditional where the family sections are not: an agent
    /// with no fuel and no return still appears in every roster and can still
    /// be messaged, so it still needs to know which row is its own.
    pub(crate) fn apply(&self, template: &str, grants: &Grants, name: &str) -> String {
        let mut resolved = template
            .replace(BUILTIN_INDEX_PLACEHOLDER, &self.section(grants))
            .replace(NAME_PLACEHOLDER, name);
        for (held, _, section) in families(grants) {
            if let (true, Some((heading, body))) = (held, section) {
                append_section(&mut resolved, heading, &body);
            }
        }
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
