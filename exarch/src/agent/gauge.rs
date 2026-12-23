//! Standing conditions: a reading climbs a ladder of rungs, each told once
//! per excursion; a fall below a rung re-arms it.  The thresholds every
//! reading is weighed against live here too, and every measurement an agent
//! takes of itself; the words a crossing is told in are
//! [`nudge`](crate::agent::nudge)'s.

pub(crate) mod ration;

use crate::agent::engine::Engine;
use crate::agent::{Agent, Body};
use crate::bus::AgentLog;
use crate::latch::Latch;
use crate::provider::{Served, Usage};
use crate::record::{Forensic, NonEmpty, Span, Stretch, Unavailable};
use ral_core::carrier::Disconnect;
use std::time::{Duration, Instant};

/// A climbed rung, told to the one audience its ladder names.
pub(crate) enum Warning {
    User(String),
    Model(Reminder),
}

/// A standing condition newly crossed, for the model: the figures, not the
/// sentence, which is [`nudge`](crate::agent::nudge)'s to word.
pub(crate) enum Reminder {
    /// The context has crossed the soft line.
    Pressure(Load),
    /// An allowance window on `service` has climbed past a rung.
    Ration {
        service: String,
        label: String,
        pct: u32,
        /// Whether the allowance resets on its own — a window — or must be
        /// topped up.
        windowed: bool,
        /// Whether this agent resumes at the reset, or merely waits it out.
        resumes: bool,
    },
}

/// Input tokens as the provider last counted them, the bytes that request
/// rendered, and the log position the count stood at: stale once the context is
/// edited past it.
#[derive(Clone, Copy)]
struct Measure {
    tokens: u64,
    bytes: usize,
    at: usize,
}

/// Tokens for bytes.
#[derive(Clone, Copy)]
pub(crate) struct Rate {
    tokens: u64,
    bytes: u64,
}

impl Rate {
    pub(crate) fn tokens(self, bytes: usize) -> u64 {
        (bytes as u64).saturating_mul(self.tokens) / self.bytes
    }
}

/// One stateless reading of the context-pressure gauge, taken by the caller.
/// `Unknown` (a stale token measure under a known window) must neither warn
/// nor re-arm: a stale measure relieves nothing.
#[derive(Clone, Copy)]
pub(crate) enum Pressure {
    Over(Load),
    Under,
    Unknown,
}

/// What the context weighs against where a forced fold falls, and what
/// that fold would copy: the figures alone, every one in `unit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Load {
    pub used: u64,
    /// The whole window, where it is known.
    pub total: Option<u64>,
    /// Where a forced fold falls.
    pub trigger: u64,
    pub unit: Unit,
    /// The stretch a forced fold would copy lines over as things stand; `None`
    /// when a gist waits or nothing is old enough.
    pub planned: Option<Span>,
}

/// What a [`Load`]'s figures count: the provider's tokens, or serialised
/// bytes where the window is unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unit {
    Tokens,
    Bytes,
}

/// Every ladder an agent climbs, at its latch.
#[derive(Default)]
pub(crate) struct Gauges {
    pressure: Latch,
    disk: Latch,
    /// When the disk ceiling was last walked; `None` before the first walk.
    disk_walked: Option<Instant>,
    ration: ration::Ration,
    measure: Option<Measure>,
}

impl Gauges {
    pub(crate) fn record_measure(&mut self, tokens: u64, bytes: usize, at: usize) {
        self.measure = Some(Measure { tokens, bytes, at });
    }

    /// The rate of the last request measured, which no edit makes stale; a
    /// quarter of the bytes while there is none.
    pub(crate) fn rate(&self) -> Rate {
        match self.measure {
            Some(Measure { tokens, bytes, .. }) if tokens > 0 && bytes > 0 => Rate {
                tokens,
                bytes: bytes as u64,
            },
            _ => Rate {
                tokens: 1,
                bytes: 4,
            },
        }
    }

    /// The provider's last input-token count, if still current.
    pub(crate) fn measured_input(&self, log: &AgentLog) -> Option<u64> {
        let Measure { tokens, at, .. } = self.measure?;
        (!log.context().token_measure_is_stale(at)).then_some(tokens)
    }

    pub(crate) fn pressure(&mut self, reading: Pressure) -> Option<Warning> {
        match reading {
            Pressure::Unknown => None,
            Pressure::Under => {
                self.pressure.cross(false);
                None
            }
            Pressure::Over(load) => self
                .pressure
                .cross(true)
                .then_some(Warning::Model(Reminder::Pressure(load))),
        }
    }

    /// Whether the disk ceiling is due a walk, stamping it walked if so.
    fn disk_due(&mut self) -> bool {
        if self
            .disk_walked
            .is_some_and(|at| at.elapsed() < DISK_WALK_INTERVAL)
        {
            return false;
        }
        self.disk_walked = Some(Instant::now());
        true
    }

    pub(crate) fn reset_engine_local(&mut self) {
        self.disk = Latch::default();
        self.disk_walked = None;
    }

    pub(crate) fn disk(&mut self, total: u64, ceiling: u64) -> Option<Warning> {
        self.disk.cross(total > ceiling).then(|| {
            Warning::User(format!(
                "disk: session log + scratch is {} KiB, over the {} KiB warn ceiling \
                 — forensic records are never rotated or deleted automatically; \
                 clean up by hand",
                total / 1024,
                ceiling / 1024
            ))
        })
    }
}

// ── Thresholds ───────────────────────────────────────────────────────

/// Between disk-ceiling walks: a full scan of the session log dir and
/// scratch, too costly to pay at every tool boundary.
const DISK_WALK_INTERVAL: Duration = Duration::from_secs(60);

/// Fallback fold trigger, in serialised model-view bytes, for
/// [`Agent::must_fold`] — used only when the model's context window is unknown
/// (no source reports it).  A known window goes
/// through [`forced_fold_due`] instead.
pub(crate) const FOLD_THRESHOLD: usize = 500 * 1024;

/// Fallback soft line when the window is unknown: three-quarters of
/// [`FOLD_THRESHOLD`].
pub(crate) const PRESSURE_THRESHOLD_FALLBACK: usize = FOLD_THRESHOLD / 4 * 3;

/// Tokens held back from the window for the next prompt: 15% of the window,
/// with a floor so a small window still keeps a usable margin.
fn reserve_tokens(window: u64) -> u64 {
    const RESERVE_FLOOR_TOKENS: u64 = 16_384;
    (window * 15 / 100).max(RESERVE_FLOOR_TOKENS)
}

/// Whether the live context (`used` input tokens) has grown into the
/// reserve — i.e. crossed `window − reserve`.
pub(crate) fn forced_fold_due(used: u64, window: u64) -> bool {
    used + reserve_tokens(window) > window
}

/// The token count past which [`forced_fold_due`] fires, spelled as a gauge
/// cap for `/resources`.
pub(crate) fn fold_trigger(window: u64) -> u64 {
    window.saturating_sub(reserve_tokens(window))
}

/// The soft line one full reserve ahead of [`forced_fold_due`]: room enough for
/// the model to give gists before lines are copied over the older half of its
/// context.
pub(crate) fn pressure_due(used: u64, window: u64) -> bool {
    used + 2 * reserve_tokens(window) > window
}

/// Byte budget for the verbatim suffix kept beside copied lines: half the
/// model-view bytes, the older half being what they stand for.
/// Window-agnostic — it splits whatever is in context, which the trigger
/// bounds.
pub(crate) fn suffix_keep_budget(history_bytes: usize) -> usize {
    history_bytes / 2
}

impl Body {
    /// The copied lines a forced fold would give now, `None` when it would give
    /// none: a gist waits, a batch is in flight or nothing is old enough.
    pub(super) fn planned_copy(&self) -> Option<NonEmpty<Stretch>> {
        let context = self.log.context();
        if !context.is_ready() || context.any_waiting() {
            return None;
        }
        context.copied(suffix_keep_budget(context.history_bytes()))
    }
}

/// The engine's scratch and its size, both read where the scratch is.
pub(super) fn scratch_bytes(engine: &Engine) -> Result<Option<(String, u64)>, Disconnect> {
    let Some(scratch) = engine.read(|t| t.env_var(crate::app::SCRATCH_VAR))? else {
        return Ok(None);
    };
    let bytes = engine.read(|t| t.path_bytes(&scratch))?;
    Ok(Some((scratch, bytes)))
}

impl Agent {
    /// Record a completion's usage; its input count, where reported, becomes
    /// the measure the gauges weigh, against the `sent` bytes it was for.
    pub(super) fn measure(
        &mut self,
        usage: Usage,
        served: Served,
        sent: usize,
    ) -> Result<(), Unavailable> {
        let at = {
            let log = &self.body.log;
            log.seam()
                .emit(Forensic::UsageDelta {
                    usage,
                    generation: served.generation,
                    provider: served.provider,
                })
                .map(drop)?;
            log.context().log_len()
        };
        if let Some(tokens) = usage.measured_input() {
            self.body.gauges.record_measure(tokens, sent, at);
        }
        Ok(())
    }

    /// A forced fold tracks real context pressure: the tokens the model last
    /// saw against its window, firing once they grow into the reserve.  An
    /// unknown window falls back to the byte heuristic.
    pub(super) fn must_fold(&self) -> Result<bool, Unavailable> {
        Ok(
            match self.address().inspect(|view| view.model().window())? {
                Some(window) => self
                    .body
                    .gauges
                    .measured_input(&self.body.log)
                    .is_some_and(|tokens| forced_fold_due(tokens, window)),
                None => self.body.log.context().history_bytes() >= FOLD_THRESHOLD,
            },
        )
    }

    /// Every standing condition newly climbed, for the tool boundary to tell.
    ///
    /// # Errors
    /// Recording failed.
    pub(super) fn climbed(&mut self) -> Result<Vec<Warning>, Unavailable> {
        let pressure = self.pressure()?;
        let mut climbed: Vec<Warning> = self.body.gauges.pressure(pressure).into_iter().collect();
        // A disconnected probe latches its transport, for the boundary to replace.
        climbed.extend(self.disk_warning().ok().flatten());
        let provider = &self.body.client;
        let account = provider.account();
        climbed.extend(ration::told(
            account,
            &provider.climb_allowances(ration::USER_HEARS),
        ));
        let resumes = self.resumes_at_reset();
        climbed.extend(
            self.body
                .gauges
                .ration
                .climb(account, &provider.allowances(), resumes),
        );
        Ok(climbed)
    }

    /// One reading of the pressure gauge, no state.  The soft line is
    /// [`pressure_due`], one reserve ahead of a forced fold; an unknown window
    /// falls back to the byte heuristic against
    /// [`PRESSURE_THRESHOLD_FALLBACK`].  Either way the reading carries the
    /// stretch [`Body::planned_copy`] would take, so the reminder can name it.
    fn pressure(&self) -> Result<Pressure, Unavailable> {
        let (used, total, trigger, unit) =
            match self.address().inspect(|view| view.model().window())? {
                Some(window) if window > 0 => {
                    let Some(tokens) = self.body.gauges.measured_input(&self.body.log) else {
                        return Ok(Pressure::Unknown);
                    };
                    if !pressure_due(tokens, window) {
                        return Ok(Pressure::Under);
                    }
                    (tokens, Some(window), fold_trigger(window), Unit::Tokens)
                }
                _ => {
                    let bytes = self.body.log.context().history_bytes();
                    if bytes < PRESSURE_THRESHOLD_FALLBACK {
                        return Ok(Pressure::Under);
                    }
                    (bytes as u64, None, FOLD_THRESHOLD as u64, Unit::Bytes)
                }
            };
        Ok(Pressure::Over(Load {
            used,
            total,
            trigger,
            unit,
            planned: self.body.planned_copy().map(|gists| {
                gists
                    .iter()
                    .fold(gists.first.span, |all, gist| all.hull(gist.span))
            }),
        }))
    }

    /// The disk-warn ceiling's verdict, once per excursion — nothing is ever
    /// rotated or deleted.  Unconfigured it walks nothing at all; otherwise
    /// it walks at most once per [`DISK_WALK_INTERVAL`].
    ///
    /// # Errors
    /// The engine's disconnect cause, from the `EXARCH_SCRATCH` probe.
    fn disk_warning(&mut self) -> Result<Option<Warning>, Disconnect> {
        let Some(ceiling) = self.fleet.launch.policy.disk_warn_bytes else {
            return Ok(None);
        };
        if !self.body.gauges.disk_due() {
            return Ok(None);
        }
        let mut total = ral_core::path::tree::bytes(self.run_dir().path());
        if let Some(engine) = self.live_engine()
            && let Some((_, bytes)) = scratch_bytes(engine)?
        {
            total += bytes;
        }
        Ok(self.body.gauges.disk(total, ceiling))
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
