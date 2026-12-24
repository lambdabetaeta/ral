//! Render one agent's transcript from a bounded run prefix.

use super::block::Face;
use super::dial::Detail;
use super::mirror::Mirror;
use super::palette::AgentSlot;
use super::text::is_blank;
use crate::app::ManagedRun;
use crate::record::{AgentId, Block, Lineage, RECORD, Snapshot, recover};
use crate::site::{Silent, site};
use ral_core::own::create_named;
use std::io::{self, Write};
use std::path::Path;

struct Plain<'a> {
    out: &'a mut Vec<u8>,
    prev_blank: bool,
}

impl Plain<'_> {
    fn block(&mut self, block: &Block<Face>, agent: AgentSlot) -> io::Result<()> {
        for row in block.slot().log_rows(block.kind(), agent) {
            let line = row.into_line();
            let blank = is_blank(&line);
            if blank && self.prev_blank {
                continue;
            }
            self.prev_blank = blank;
            for span in &line.spans {
                self.out.write_all(span.content.as_bytes())?;
            }
            self.out.write_all(b"\n")?;
        }
        Ok(())
    }
}

/// Whole before it is written: a refused view must not leave a destination behind.
fn rendered(snapshot: &Snapshot) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut render = Plain {
        out: &mut out,
        prev_blank: true,
    };
    let mut mirror = Mirror::new(AgentSlot::default(), Detail::Summary);
    for record in snapshot.records()? {
        let (_, gone) = mirror.try_step(&record?).map_err(io::Error::other)?;
        for block in &gone {
            render.block(block, mirror.agent)?;
        }
    }
    for block in mirror.fold.blocks() {
        render.block(block, mirror.agent)?;
    }
    Ok(out)
}

pub(super) fn export_to(snapshot: &Snapshot, dest: &Path) -> io::Result<()> {
    write_new(dest, &rendered(snapshot)?)
}

fn write_new(dest: &Path, text: &[u8]) -> io::Result<()> {
    site!(Silent::ExportDestination, create_named(dest))?.write_all(text)
}

/// Export a run, living or not, up to its last whole line. It needs no lock: a
/// published record only grows, but for a torn tail that a resume cuts off.
pub(crate) fn export_run(
    managed: &ManagedRun,
    agent: Option<&str>,
    dest: Option<&Path>,
) -> Result<(), String> {
    export_standing(managed, agent, dest)
        .map_err(|error| format!("could not export {}: {error}", managed.run))
}

fn export_standing(
    managed: &ManagedRun,
    agent: Option<&str>,
    dest: Option<&Path>,
) -> io::Result<()> {
    if managed.run.try_stat(RECORD)?.is_none() {
        return Err(io::Error::other("the run has not published a record"));
    }
    // Opened for writing: Windows syncs no other handle.
    let file = managed.run.open_update(RECORD)?;
    let tree = recover::scan(file, &managed.run).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("could not validate {}/{RECORD}: {error}", managed.run),
        )
    })?;
    let heads = tree.replay.forest().iter().map(|(id, node)| {
        let name = tree.replay.head(id).started.name.as_str();
        (id, node.lineage, name)
    });
    let id = select_agent(agent, heads)?;
    let rendered = rendered(&tree.snapshot(id)?)?;
    #[cfg(test)]
    BEFORE_EXPORT_SYNC.with(|before| before.take().map_or(Ok(()), |before| before()))?;
    tree.file.sync_all().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("could not sync {}/{RECORD}: {error}", managed.run),
        )
    })?;
    managed.run.sync()?;
    managed.project.sync()?;
    managed.state.sync()?;
    drop(tree);
    match dest {
        Some(path) => write_new(path, &rendered),
        None => io::stdout().lock().write_all(&rendered),
    }
}

fn select_agent<'a>(
    selector: Option<&str>,
    heads: impl Iterator<Item = (AgentId, Lineage, &'a str)> + Clone,
) -> io::Result<AgentId> {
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
        (None, _) => "this run does not have exactly one human root; use --agent".to_owned(),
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
