//! Render one agent's transcript from a bounded log prefix.

use super::block::{BlockState, Drawn, RowAbove};
use super::dial::Detail;
use super::mirror::Mirror;
use super::palette::AgentSlot;
use crate::app::ExarchateDir;
use crate::record::{AgentId, Block, Lineage, RECORD, Record, Recorded, recover};
use crate::site::{Silent, site};
use crate::window::{Dial, transcript};
use ral_core::own::{sync_file, write_named};
use std::io::{self, Write};
use std::path::Path;

struct Plain {
    text: String,
    above: RowAbove,
}

impl Plain {
    fn block(&mut self, block: &Block<BlockState>, agent: AgentSlot) {
        let Drawn { rows, spacing, .. } = block.slot().log_rows(block.kind(), agent);
        for row in self.above.collapse(spacing, &rows) {
            let line = row.clone().into_line().to_string();
            if !line.trim().is_empty() {
                self.text.push_str(&line);
            }
            self.text.push('\n');
        }
        self.above = RowAbove::foot(spacing, &rows).unwrap_or(self.above);
    }
}

/// One agent's records, drawn as they come.
struct Rendering {
    mirror: Mirror,
    plain: Plain,
}

impl Rendering {
    fn new() -> Self {
        Self {
            mirror: Mirror::new(AgentSlot::default(), Detail::Summary),
            plain: Plain {
                text: String::new(),
                above: RowAbove::Blank,
            },
        }
    }

    fn step(&mut self, record: &Recorded<Record>) {
        let (_, gone) = self.mirror.step(record);
        for block in &gone {
            self.plain.block(block, self.mirror.agent);
        }
    }

    fn finish(self) -> String {
        let Self { mirror, mut plain } = self;
        for block in mirror.fold.blocks() {
            plain.block(block, mirror.agent);
        }
        plain.text
    }
}

/// Whole before it is written: a log that cannot be read leaves no destination behind.
fn rendered(records: impl Iterator<Item = io::Result<Recorded<Record>>>) -> io::Result<String> {
    let mut rendering = Rendering::new();
    for record in records {
        rendering.step(&record?);
    }
    Ok(rendering.finish())
}

/// Write `agent`'s transcript through line `line` to `dest`, over a stream of
/// its own.
pub(super) fn export_to(dial: &Dial<'_>, agent: AgentId, line: u64, dest: &Path) -> io::Result<()> {
    let mut rendering = Rendering::new();
    transcript(dial, agent, line, |commit| {
        commit
            .records()
            .iter()
            .for_each(|record| rendering.step(record));
        Ok(())
    })?;
    write_new(dest, &rendering.finish())
}

fn write_new(dest: &Path, text: &str) -> io::Result<()> {
    Ok(site!(
        Silent::ExportDestination,
        write_named(dest, text.as_bytes())
    )?)
}

/// Export an exarchate, living or not, up to its last whole line. It needs no lock: a
/// published record only grows, but for a torn tail that a resume cuts off.
pub(crate) fn export_exarchate(
    managed: &ExarchateDir,
    agent: Option<&str>,
    dest: Option<&Path>,
) -> Result<(), String> {
    export_standing(managed, agent, dest)
        .map_err(|error| format!("could not export {}: {error}", managed.dir))
}

fn export_standing(
    managed: &ExarchateDir,
    agent: Option<&str>,
    dest: Option<&Path>,
) -> io::Result<()> {
    if managed.dir.try_stat(RECORD)?.is_none() {
        return Err(io::Error::other("it has not published a record yet"));
    }
    // Opened for writing: Windows syncs no other handle.
    let file = managed.dir.open_update(RECORD)?;
    let tree = recover::scan(file, &managed.dir).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("could not validate {}/{RECORD}: {error}", managed.dir),
        )
    })?;
    let heads = tree.replay.forest().iter().map(|(id, node)| {
        let name = tree.replay.head(id).started.name.as_str();
        (id, node.lineage, name)
    });
    let id = select_agent(agent, tree.replay.forest().open_roots(), heads)?;
    let rendered = rendered(tree.records(id)?)?;
    #[cfg(test)]
    BEFORE_EXPORT_SYNC.with(|before| before.take().map_or(Ok(()), |before| before()))?;
    sync_file(&tree.file).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("could not sync {}/{RECORD}: {error}", managed.dir),
        )
    })?;
    managed.dir.sync()?;
    managed.project.sync()?;
    managed.state.sync()?;
    drop(tree);
    match dest {
        Some(path) => write_new(path, &rendered),
        None => io::stdout().lock().write_all(rendered.as_bytes()),
    }
}

fn select_agent<'a>(
    selector: Option<&str>,
    mut open_roots: impl Iterator<Item = AgentId>,
    heads: impl Iterator<Item = (AgentId, Lineage, &'a str)> + Clone,
) -> io::Result<AgentId> {
    if selector.is_none()
        && let (Some(id), None) = (open_roots.next(), open_roots.next())
    {
        return Ok(id);
    }
    let explicit_id = selector.and_then(|s| s.strip_prefix("id:"));
    let number = explicit_id.or(selector).and_then(|s| s.parse::<u64>().ok());
    if explicit_id.is_some() && number.is_none() {
        return Err(io::Error::other(
            "--agent id: requires a nonnegative integer, e.g. id:3",
        ));
    }
    let mut matching = heads.clone().filter(|&(id, lineage, name)| match selector {
        None => lineage.parent().is_none(),
        Some(query) => number == Some(id.get()) || explicit_id.is_none() && query == name,
    });
    let first = matching.next();
    if let Some((id, ..)) = first
        && matching.next().is_none()
    {
        return Ok(id);
    }
    let choices = heads
        .map(|(id, _, name)| format!("id:{id} ({name})"))
        .collect::<Vec<_>>()
        .join(", ");
    let why = match (selector, first.is_some()) {
        (None, _) => "this exarchate does not have exactly one agent that answers to you; choose one with --agent".to_owned(),
        (Some(query), true) => format!("ambiguous agent {query:?}; select an explicit id:<N>"),
        (Some(query), false) => format!("no agent matches {query:?}"),
    };
    Err(io::Error::other(format!("{why}; agents: {choices}")))
}

#[cfg(test)]
type BeforeExportSync = fn() -> io::Result<()>;

#[cfg(test)]
thread_local! {
    static BEFORE_EXPORT_SYNC: std::cell::Cell<Option<BeforeExportSync>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
