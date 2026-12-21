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
use crate::agent::gauge::{EVICT_THRESHOLD, eviction_trigger, scratch_bytes};
use crate::agent::{Body, EngineState};
use crate::bus::AgentAddress;
use crate::card::resources::{Policy, ProbeRow, rows_mark};
use crate::card::{Card, Mark};
use crate::shell_eval;
use ral_core::carrier::Disconnect;
use ral_core::protocol::probe::{RetainedCgroupRow, WorkerState};

/// Compose the agent's rows into the `/resources` card: a heading over one
/// [`rows_mark`] matrix. The frontend appends its own section at render time.
pub(crate) fn resources_card(rows: &[ProbeRow]) -> Card {
    Card(vec![Mark::heading("resources"), rows_mark(rows)])
}

/// The eviction-pressure rows, mirroring `Agent::force_eviction`'s own trigger so
/// the pressure shown is the pressure that fires: a known window evicts on
/// tokens against that window, and only the unknown-window fallback still
/// runs on serialised bytes. `measured` is `None` when the token count is
/// stale ([`super::gauge::Gauges::measured_input`]) — a stale read must report unknown,
/// never a number that could sit at or over the trigger, so the
/// `context.tokens` row is omitted rather than shown with a fabricated figure.
fn pressure_rows(measured: Option<u64>, history_bytes: u64, window: Option<u64>) -> Vec<ProbeRow> {
    match (window, measured) {
        (Some(w), Some(tokens)) if w > 0 => vec![
            ProbeRow::new(
                "context.tokens",
                tokens,
                Some(eviction_trigger(w)),
                Policy::Evict,
                Some(format!("forced-eviction trigger; window {w} tokens")),
            ),
            ProbeRow::new(
                "log.bytes",
                history_bytes,
                None,
                Policy::Evict,
                Some(
                    "context bytes (fallback eviction gauge when the context window is unknown)"
                        .to_string(),
                ),
            ),
        ],
        (Some(w), None) if w > 0 => vec![ProbeRow::new(
            "log.bytes",
            history_bytes,
            Some(EVICT_THRESHOLD as u64),
            Policy::Evict,
            Some(format!(
                "forced-eviction threshold; token measure stale (window {w} tokens)"
            )),
        )],
        _ => vec![ProbeRow::new(
            "log.bytes",
            history_bytes,
            Some(EVICT_THRESHOLD as u64),
            Policy::Evict,
            Some("forced-eviction threshold; window unknown".to_string()),
        )],
    }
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
) -> Result<Vec<ProbeRow>, Disconnect> {
    let mut rows = Vec::new();

    let entries = engine.read(|t| t.workers())?;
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

    let retained_cgroups = engine.read(|t| t.retained_cgroups())?;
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

    let context = body.log.context();
    let (events, history_bytes) = (context.event_count() as u64, context.history_bytes() as u64);
    rows.push(ProbeRow::new(
        "log.events",
        events,
        None,
        Policy::Evict,
        Some("counts the events the context still owns".to_string()),
    ));
    rows.extend(pressure_rows(
        body.gauges.measured_input(&body.log),
        history_bytes,
        address.inspect(|view| view.model().window()).ok().flatten(),
    ));

    rows.push(ProbeRow::new(
        "bindings.count",
        engine.read(|t| t.binding_count())?,
        None,
        Policy::Reap,
        Some("baseline (prelude, agent library, host seeds) never expires".to_string()),
    ));
    rows.push(ProbeRow::new(
        "bindings.leased",
        engine.read(|t| t.leased_binding_count())?,
        None,
        Policy::Reap,
        Some(format!(
            "idle {} calls prunes",
            shell_eval::BINDING_IDLE_CALLS
        )),
    ));
    rows.push(ProbeRow::new(
        "bindings.largest_bytes",
        engine.read(|t| t.largest_binding_bytes())?,
        Some(shell_eval::LARGE_BINDING_BYTES),
        Policy::Warn,
        Some("shallow estimate; a closure's captures are never chased".to_string()),
    ));

    let run_dir = fleet.launch.run_dir().path();
    rows.push(ProbeRow::new(
        "disk.run_dir",
        ral_core::path::tree::bytes(run_dir),
        None,
        Policy::Warn,
        Some(ral_core::path::shown(run_dir)),
    ));
    if let Some((scratch, bytes)) = scratch_bytes(engine)? {
        rows.push(ProbeRow::new(
            "disk.scratch",
            bytes,
            None,
            Policy::Warn,
            Some(ral_core::path::shown(scratch)),
        ));
    }

    let idle = fleet.launch.policy.helper_idle;
    let nearest = fleet
        .registry
        .live()
        .iter()
        .filter(|agent| agent.parent().is_some())
        .filter_map(|agent| {
            agent
                .inspect(|view| {
                    view.rest_since()
                        .map(|rest| idle.saturating_sub(rest.elapsed()))
                })
                .ok()
                .flatten()
        })
        .min();
    rows.push(ProbeRow::new(
        "agents.idle",
        nearest.unwrap_or(idle).as_secs(),
        Some(idle.as_secs()),
        Policy::Reap,
        Some("helpers end after resting with no admissible input".to_string()),
    ));

    Ok(rows)
}

/// Prepare the live `/resources` card, or the note explaining why it is unavailable.
pub(super) fn probe(
    body: &Body,
    state: &EngineState,
    fleet: &Fleet,
    address: &AgentAddress,
) -> Result<Card, String> {
    let engine = state.live(fleet.launch.run_dir())?;
    let rows = resource_rows(body, engine, fleet, address).map_err(|cause| {
        format!(
            "the ral engine was lost ({}): {cause}; it will be replaced on the next turn",
            cause.code()
        )
    })?;
    Ok(resources_card(&rows))
}

#[cfg(test)]
mod tests;
