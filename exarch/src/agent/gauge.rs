//! Every measurement an agent takes of itself, and the standing conditions
//! they climb: a rung is told once per excursion, and a fall below re-arms it.
//! The context's own marks are [`judge`]'s; the words are
//! [`nudge`](crate::agent::nudge)'s.

pub(crate) mod judge;
pub(crate) mod ration;

use crate::agent::engine::Engine;
use crate::agent::gauge::judge::{Reading, UNSAID_LIFE, outlived, same_cache};
use crate::agent::{Agent, Body};
use crate::latch::Latch;
use crate::provider::{ModelSelection, Served, Usage};
use crate::record::{Forensic, NonEmpty, RecordedGist, Unavailable};
use ral_core::carrier::WaitError;
use ral_core::process::Scope;
use std::time::{Duration, Instant};

/// A climbed rung, told to the one audience its ladder names.
pub(crate) enum Warning {
    User(String),
    Model(Reminder),
}

/// A standing condition newly crossed, for the model: the figures, not the
/// sentence, which is [`nudge`](crate::agent::nudge)'s to word.
pub(crate) enum Reminder {
    /// An allowance window on `service` has climbed past a rung.
    Allowance {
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

/// Tokens for a request's bytes, both above nought, and those counted beside
/// them: for the tools, and for what the service adds of its own.
#[derive(Clone, Copy)]
pub(crate) struct TokenEstimator {
    tokens: u64,
    bytes: u64,
    beside: u64,
}

impl Default for TokenEstimator {
    /// A guess, until a request is counted.
    fn default() -> Self {
        Self {
            tokens: 1,
            bytes: 4,
            beside: 0,
        }
    }
}

impl TokenEstimator {
    /// Of a request of `bytes` counted as `tokens`. Text hardly takes more than a
    /// token to two bytes, so what is over does not grow with it.
    fn counted(tokens: u64, bytes: u64) -> Self {
        let text = tokens.min(bytes.div_ceil(2));
        Self {
            tokens: text,
            bytes,
            beside: tokens - text,
        }
    }

    /// The tokens of a part of a request.
    pub(crate) fn tokens(self, bytes: usize) -> u64 {
        (bytes as u64).saturating_mul(self.tokens) / self.bytes
    }

    /// The tokens of a whole request.
    pub(crate) fn request_tokens(self, bytes: usize) -> u64 {
        self.tokens(bytes).saturating_add(self.beside)
    }

    /// The bytes of a whole request of `tokens`.
    pub(crate) fn request_bytes(self, tokens: u64) -> usize {
        let text = tokens.saturating_sub(self.beside);
        let bytes = text.saturating_mul(self.bytes) / self.tokens;
        usize::try_from(bytes).unwrap_or(usize::MAX)
    }
}

/// Every ladder an agent climbs, at its latch, and what it last measured.
#[derive(Default)]
pub(crate) struct Gauges {
    disk: Latch,
    /// When the disk ceiling was last walked; `None` before the first walk.
    disk_walked: Option<Instant>,
    model_reminders: ration::ModelReminders,
    /// That of the last request its provider counted.
    rate: TokenEstimator,
    /// The selection under which the last request was heard; after a resume, the
    /// one last chosen before it.
    heard_by: Option<ModelSelection>,
    /// When that request was sent, in Unix milliseconds: a cache entry's life is
    /// counted from there. `None` once the context has been edited, since the
    /// next request then has another beginning.
    heard_at: Option<u64>,
}

impl Gauges {
    /// Those of an agent that last asked under `heard_by`, if it ever did.
    pub(super) fn after(heard_by: Option<ModelSelection>) -> Self {
        Self {
            heard_by,
            ..Self::default()
        }
    }

    /// A request of `bytes` was counted as `tokens`.
    pub(crate) fn record_measure(&mut self, tokens: u64, bytes: usize) {
        if tokens > 0 && bytes > 0 {
            self.rate = TokenEstimator::counted(tokens, bytes as u64);
        }
    }

    /// A request sent at `at` under `selection` was heard: answered, or cut after
    /// output came. One cut before proves nothing of the cache.
    pub(super) fn request_answered(&mut self, selection: &ModelSelection, at: u64) {
        self.heard_by = Some(selection.clone());
        self.heard_at = Some(at);
    }

    /// The context was edited, so what was heard is no beginning of it.
    pub(super) fn context_edited(&mut self) {
        self.heard_at = None;
    }

    pub(crate) fn rate(&self) -> TokenEstimator {
        self.rate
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

impl Body {
    /// The figures the context is judged by, under a model's `window`.
    pub(super) fn reading(&self, window: Option<u64>) -> Reading {
        let context = self.log.context();
        let rate = self.gauges.rate();
        let folded = context
            .any_waiting()
            .then(|| rate.request_tokens(context.bytes_folded(&self.client)));
        Reading {
            window: Reading::assumed_window(window),
            used: rate.request_tokens(self.sent()),
            folded,
            turn: context.current_turn().unwrap_or_default(),
            tools: self.nudges.steers,
        }
    }

    /// The bytes of the request that would be sent now.
    pub(super) fn sent(&self) -> usize {
        self.log.context().bytes_now(&self.client)
    }

    /// Fold, with `copied` lines if any.
    pub(super) fn fold(
        &mut self,
        copied: Option<NonEmpty<RecordedGist>>,
    ) -> Result<(), Unavailable> {
        self.gauges.context_edited();
        self.log.fold(copied)
    }

    /// When the provider last read the beginning of the next request: known in
    /// this process, else taken from the record, which is late by the length of
    /// an answer.
    pub(super) fn cached_at(&self) -> Option<u64> {
        (self.gauges.heard_at).or_else(|| self.log.context().answered_at())
    }

    /// Whether the provider will have to read the whole request anew at `now`.
    pub(super) fn cache_lost(&self, lasting: bool, now: u64) -> bool {
        let next = self.client.selected();
        let elsewhere = (self.gauges.heard_by.as_ref()).is_some_and(|last| !same_cache(last, next));
        let life = self.client.cache_life(lasting).unwrap_or(UNSAID_LIFE);
        elsewhere || (self.cached_at()).is_some_and(|at| outlived(at, now, life))
    }
}

/// The engine's scratch and its size, both read where the scratch is.
pub(super) fn scratch_bytes(
    engine: &Engine,
    within: Option<&Scope>,
) -> Result<Option<(String, u64)>, WaitError> {
    let Some(scratch) = engine.read(within, |t| t.env_var(crate::app::SCRATCH_VAR))? else {
        return Ok(None);
    };
    let bytes = engine.read(within, |t| t.path_bytes(&scratch))?;
    Ok(Some((scratch, bytes)))
}

impl Agent {
    /// Record a completion's usage; its input count, where reported, gives the
    /// rate for the `sent` bytes it was of.
    pub(super) fn measure(
        &mut self,
        usage: Usage,
        served: Served,
        sent: usize,
    ) -> Result<(), Unavailable> {
        self.emitter()
            .emit(Forensic::UsageDelta {
                usage,
                generation: served.generation,
                provider: served.provider,
            })
            .map(drop)?;
        if let Some(tokens) = usage.measured_input() {
            self.body.gauges.record_measure(tokens, sent);
        }
        Ok(())
    }

    /// Every standing condition newly climbed, for the tool boundary to tell.
    pub(super) fn climbed(&mut self, exchange: &Scope) -> Vec<Warning> {
        let mut climbed = Vec::new();
        // A disconnected probe latches its transport, for the boundary to replace.
        climbed.extend(self.disk_warning(exchange).ok().flatten());
        let provider = &self.body.client;
        let account = provider.account();
        climbed.extend(ration::told(
            account,
            &provider.climb_allowances(ration::USER_HEARS),
        ));
        let resumes = self.resumes_at_reset();
        climbed.extend(self.body.gauges.model_reminders.climb(
            account,
            &provider.allowances(),
            resumes,
        ));
        climbed
    }

    /// The disk-warn ceiling's verdict, once per excursion — nothing is ever
    /// rotated or deleted.  Unconfigured it walks nothing at all; otherwise
    /// it walks at most once per [`DISK_WALK_INTERVAL`].
    ///
    /// # Errors
    /// Why the engine did not answer the probes of its scratch.
    fn disk_warning(&mut self, exchange: &Scope) -> Result<Option<Warning>, WaitError> {
        let Some(ceiling) = self.fleet.launch.policy.disk_warn_bytes else {
            return Ok(None);
        };
        if !self.body.gauges.disk_due() {
            return Ok(None);
        }
        let mut total = ral_core::path::tree::bytes(self.run_dir().path());
        if let Some(engine) = self.live_engine()
            && let Some((_, bytes)) = scratch_bytes(engine, Some(exchange))?
        {
            // The engine's figure is its own.
            total = total.saturating_add(bytes);
        }
        Ok(self.body.gauges.disk(total, ceiling))
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
