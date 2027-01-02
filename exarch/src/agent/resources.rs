//! The `/resources` probe fold: one [`ProbeRow`] per session-lived
//! accumulator — name, size, cap, pressure policy — rendered as one card.
//!
//! The fold has two halves, split by who may legally read what: the agent
//! assembles its own rows on its attend thread ([`resource_rows`]),
//! and the TUI appends the rows for the accumulators *it* owns
//! (`tui::resources`).  Neither half reaches across a thread for the other's
//! figures. Probing mutates nothing and never delays a helper's idle end.

use crate::agent::engine::Engine;
use crate::agent::fleet::Fleet;
use crate::agent::gauge::judge::Reading;
use crate::agent::{Body, EngineState};
use crate::card::resources::{Policy, ProbeRow, rows_mark};
use crate::card::{Card, Mark};
use crate::clock::hms;
use crate::exarchate::AgentAddress;
use crate::exarchate::IdleLimit;
use crate::record::Schedule;
use crate::schedule::unix_ms;
use crate::shell_eval;
use jiff::Timestamp;
use ral_core::carrier::WaitError;
use ral_core::process::Scope;
use ral_core::protocol::probe::{RetainedCgroupRow, WorkerState};

/// Compose the agent's rows into the `/resources` card: a heading over one
/// [`rows_mark`] matrix. A frontend draws its own figures apart.
pub(crate) fn resources_card(rows: &[ProbeRow]) -> Card {
    Card(vec![Mark::heading("resources"), rows_mark(rows)])
}

/// The context rows: the very figures the judgment before a request reads, and
/// the first line past which it acts.
fn pressure_rows(reading: Reading) -> Vec<ProbeRow> {
    let Reading {
        window,
        used,
        bytes,
        ..
    } = reading;
    let (mark, forced_at) = (reading.mark(), reading.forced_at());
    vec![
        ProbeRow::new(
            "context.tokens",
            used,
            Some(mark),
            Policy::Fold,
            Some(format!(
                "nudged past {mark}, forced past {forced_at}; window {window} tokens"
            )),
        ),
        ProbeRow::new(
            "log.bytes",
            bytes as u64,
            None,
            Policy::Fold,
            Some("bytes of the next request, without its tools".to_string()),
        ),
    ]
}

/// `pids.current` includes threads.
fn retained_cgroups_note(rows: &[RetainedCgroupRow]) -> String {
    if rows.is_empty() {
        return "processes a guest command left running; the session kills them when it ends"
            .into();
    }
    let listed: Vec<String> = rows
        .iter()
        .map(|row| {
            let noun = if row.tasks == 1 { "task" } else { "tasks" };
            let unkilled = if row.unkilled {
                ", survived ral's kill"
            } else {
                ""
            };
            format!("`{}`: {} {noun}{unkilled}", row.command, row.tasks)
        })
        .collect();
    format!("{}; killed when the session ends", listed.join("; "))
}

/// Read the accumulators without draining the queue or renewing the idle clock.
fn resource_rows(
    body: &Body,
    engine: &Engine,
    fleet: &Fleet,
    address: &AgentAddress,
    within: &Scope,
) -> Result<Vec<ProbeRow>, WaitError> {
    let mut rows = Vec::new();

    let entries = engine.read(within, |t| t.workers())?;
    let mut running = 0u64;
    let mut settled = 0u64;
    let mut nearest_expiry: Option<u64> = None;
    for entry in &entries {
        match entry.state {
            WorkerState::Running | WorkerState::Stopping => {
                running += 1;
            }
            WorkerState::Ready(_) => {
                settled += 1;
                // The engine's own figure, on its own clock.
                if let Some(left) = entry.retention_left {
                    nearest_expiry = Some(nearest_expiry.map_or(left, |m| m.min(left)));
                }
            }
        }
    }
    rows.push(ProbeRow::new(
        "workers.running",
        running,
        Some(shell_eval::LIVE_WORKER_CAP as u64),
        Policy::Reject,
        None,
    ));
    rows.push(ProbeRow::new(
        "workers.settled",
        settled,
        None,
        Policy::Reap,
        nearest_expiry.map(|n| format!("nearest expiry in {n} ral calls")),
    ));

    let retained_cgroups = engine.read(within, |t| t.retained_cgroups())?;
    rows.push(ProbeRow::new(
        "remnants",
        retained_cgroups.len() as u64,
        None,
        Policy::Unbounded,
        Some(retained_cgroups_note(&retained_cgroups)),
    ));

    for (source, depth) in address.source_depths() {
        let (policy, note) = if source.coalesces() {
            (Policy::Coalesce, "merges/dedupes")
        } else {
            (Policy::Queue, "one per child, worker, or keystroke")
        };
        rows.push(ProbeRow::new(
            format!("inbox[{source}]"),
            depth,
            None,
            policy,
            Some(note.to_string()),
        ));
    }

    let now = unix_ms(Timestamp::now());
    let timer = |(label, schedule): (&str, &Schedule)| {
        let next = hms(schedule.next_unix_ms.saturating_sub(now) / 1000);
        format!("`{label}`: {}, next in {next}", schedule.trigger)
    };
    let timers = address
        .inspect(|view| view.schedules().iter().map(timer).collect::<Vec<_>>())
        .unwrap_or_default();
    if !timers.is_empty() {
        let (count, listed) = (timers.len() as u64, timers.join("; "));
        rows.push(ProbeRow::new(
            "timers",
            count,
            None,
            Policy::Unbounded,
            Some(listed),
        ));
    }

    let context = body.log.context();
    rows.push(ProbeRow::new(
        "log.events",
        context.event_count() as u64,
        None,
        Policy::Fold,
        Some("counts the events the context still owns".to_string()),
    ));
    let window = address.inspect(|view| view.model().window()).ok().flatten();
    let search = fleet.may_search(Some(engine));
    let reader = body.client.reader(fleet.launch.policy.tools, search);
    rows.extend(pressure_rows(body.reading(&reader, window)));

    rows.push(ProbeRow::new(
        "bindings.count",
        engine.read(within, |t| t.binding_count())?,
        None,
        Policy::Reap,
        Some("baseline (prelude, agent library, host seeds) never expires".to_string()),
    ));
    rows.push(ProbeRow::new(
        "bindings.leased",
        engine.read(within, |t| t.leased_binding_count())?,
        None,
        Policy::Reap,
        Some(format!(
            "idle {} calls prunes",
            shell_eval::BINDING_IDLE_CALLS
        )),
    ));
    rows.push(ProbeRow::new(
        "bindings.largest_bytes",
        engine.read(within, |t| t.largest_binding_bytes())?,
        Some(shell_eval::LARGE_BINDING_BYTES),
        Policy::Warn,
        Some("shallow estimate; a closure's captures are never chased".to_string()),
    ));

    let dir = fleet.launch.dir().path();
    rows.push(ProbeRow::new(
        "disk.exarchate",
        ral_core::path::tree::bytes(dir),
        None,
        Policy::Warn,
        Some(ral_core::path::shown(dir)),
    ));
    let scratch = &*fleet.launch.scratch;
    rows.push(ProbeRow::new(
        "disk.scratch",
        engine.read(within, |t| t.path_bytes(scratch))?,
        None,
        Policy::Warn,
        Some(ral_core::path::shown(scratch)),
    ));

    if let IdleLimit::After(idle) = fleet.launch.policy.agent_idle {
        let left = (fleet.exarchate.unused_longest())
            .map_or(idle, |since| idle.saturating_sub(since.elapsed()));
        rows.push(ProbeRow::new(
            "agents.idle",
            left.as_secs(),
            Some(idle.as_secs()),
            Policy::Reap,
            Some(
                "agents that another started end after staying quiesced with no admissible input"
                    .to_string(),
            ),
        ));
    }

    Ok(rows)
}

/// Prepare the live `/resources` card, or the note explaining why it is unavailable.
pub(super) fn probe(
    body: &Body,
    state: &EngineState,
    fleet: &Fleet,
    address: &AgentAddress,
    within: &Scope,
) -> Result<Card, String> {
    let engine = state.live(fleet.launch.dir())?;
    let rows = resource_rows(body, engine, fleet, address, within).map_err(|why| match why {
        WaitError::Disconnected(cause) => format!(
            "the ral engine was lost ({}): {cause}; it will be replaced on the next turn",
            cause.code()
        ),
        WaitError::GivenUp(_) => format!("{why}; ask again in a while"),
    })?;
    Ok(resources_card(&rows))
}

#[cfg(test)]
mod tests;
