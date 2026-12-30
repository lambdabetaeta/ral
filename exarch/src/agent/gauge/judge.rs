//! Context decisions before a request, based on token counts.

use crate::provider::ModelSelection;
use genai::chat::ReasoningEffort;
use std::time::Duration;

/// The window assumed of a model whose own is unknown, until a refusal teaches
/// it: the smallest that is common.
const UNKNOWN_WINDOW: u64 = 128_000;
/// Leave room for up to 12K tokens of tool output and a short answer.
const FORCED_ROOM: u64 = 16_384;
/// How long a cache is taken to live where its service does not say.
pub(crate) const UNSAID_LIFE: Duration = Duration::from_mins(30);
/// The most requests of an agent asked at rest: read from the cache, so many
/// cost no more than losing it would.
pub(crate) const REQUESTS_AT_REST: u8 = 10;
/// Turns between reminders, so one is seen and does not nag.
const REMIND_EVERY: u64 = 5;
/// Forced nudges before copying begins; the model may miss one.
const MAX_FORCED_NUDGES: u8 = 2;

/// The figures a judgment reads, in tokens unless said otherwise.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Reading {
    pub window: u64,
    pub used: u64,
    /// The bytes of the request that would be sent now.
    pub bytes: usize,
    /// Tokens left after folding pending gists; `None` if there are none.
    pub folded: Option<u64>,
    /// The newest turn.
    pub turn: u64,
    /// Whether the agent holds a tool to give gists with.
    pub tools: bool,
}

impl Reading {
    pub(crate) fn assumed_window(window: Option<u64>) -> u64 {
        window.filter(|&w| w > 0).unwrap_or(UNKNOWN_WINDOW)
    }

    /// A fifth of the window, so that the next fold is long off.
    pub(crate) fn target(&self) -> u64 {
        self.window / 5
    }

    /// Four fifths: room to write gists while a fold can still wait.
    pub(crate) fn mark(&self) -> u64 {
        self.window / 5 * 4
    }

    /// Leave at least a twentieth of the window or [`FORCED_ROOM`],
    /// but never force compaction before the mark.
    pub(crate) fn forced_at(&self) -> u64 {
        let room = (self.window / 20).max(FORCED_ROOM);
        self.window.saturating_sub(room).max(self.mark())
    }

    /// Three tenths: a context under it is short enough.
    fn enough(&self) -> u64 {
        self.window / 10 * 3
    }

    /// Tokens after showing any pending gists.
    pub(crate) fn after_fold(&self) -> u64 {
        self.folded.unwrap_or(self.used)
    }

    /// Whether to ask an agent at rest for gists: its next request would not be
    /// short enough.
    pub(crate) fn worth_asking(&self) -> bool {
        self.after_fold() >= self.enough()
    }

    /// Whether the gists bring the context down to the target.
    pub(crate) fn suffices(&self) -> bool {
        self.after_fold() <= self.target()
    }

    pub(crate) fn past_forced_threshold(&self) -> bool {
        self.used > self.forced_at()
    }
}

/// Nudges issued since crossing the mark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct NudgeHistory {
    /// The turn of the last nudge.
    last: Option<u64>,
    forced_nudges: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContextAction {
    Rest,
    /// Show the waiting gists.
    Fold,
    Nudge(Nudge),
    /// Copy lines over old turns.
    Copy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Nudge {
    pub forced: bool,
    /// The excursion's first, which says all; a later one is a line.
    pub first: bool,
}

/// Choose a step and update nudge history. If `lost`, the cache must be rebuilt.
pub(crate) fn judge(
    reading: Reading,
    lost: bool,
    history: NudgeHistory,
) -> (ContextAction, NudgeHistory) {
    let Reading {
        window,
        used,
        folded,
        turn,
        tools,
        ..
    } = reading;
    if lost && folded.is_some() {
        return (ContextAction::Fold, history);
    }
    if used <= reading.mark() {
        return (ContextAction::Rest, NudgeHistory::default());
    }
    let forced = reading.past_forced_threshold();
    let enough = if forced { window / 2 } else { reading.enough() };
    if folded.is_some_and(|left| left < enough) {
        return (ContextAction::Fold, history);
    }
    let due = tools
        && if forced {
            history.forced_nudges < MAX_FORCED_NUDGES
        } else {
            history.last.is_none_or(|last| turn >= last + REMIND_EVERY)
        };
    if due {
        let nudge = Nudge {
            forced,
            first: history.last.is_none(),
        };
        let history = NudgeHistory {
            last: Some(turn),
            forced_nudges: history.forced_nudges + u8::from(forced),
        };
        (ContextAction::Nudge(nudge), history)
    } else {
        (
            if forced {
                ContextAction::Copy
            } else {
                ContextAction::Rest
            },
            history,
        )
    }
}

/// Whether a provider keeps one cache for requests under either selection.
pub(crate) fn same_cache(one: &ModelSelection, other: &ModelSelection) -> bool {
    fn key(of: &ModelSelection) -> impl PartialEq + '_ {
        let effort = of.tuning.effort.as_ref();
        let effort = effort.map(ReasoningEffort::variant_name);
        (&of.service, &of.account, &of.model, &of.via, effort)
    }
    key(one) == key(other)
}

/// Whether what was cached at `at` is gone at `now`, both in Unix milliseconds.
/// A clock that went back tells nothing, so it is taken for gone.
pub(crate) fn outlived(at: u64, now: u64, life: Duration) -> bool {
    now.checked_sub(at)
        .is_none_or(|elapsed| Duration::from_millis(elapsed) > life)
}

/// How long after `now` to ask an agent at rest for gists: once five twelfths
/// have gone of what the cache, last read at `read`, had left of its `life` when
/// the rest began, at `since`. A person who is quick then finds every word, and
/// there is time left to answer. `None` if nothing was left.
pub(crate) fn asks_in(read: u64, since: u64, now: u64, life: Duration) -> Option<Duration> {
    let age = Duration::from_millis(since.checked_sub(read)?);
    let left = life.checked_sub(age).filter(|left| !left.is_zero())?;
    let rested = Duration::from_millis(now.checked_sub(since)?);
    Some((left * 5 / 12).saturating_sub(rested))
}

/// `812K`, or the number itself under a thousand.
pub(crate) fn thousands(tokens: u64) -> String {
    if tokens < 1000 {
        tokens.to_string()
    } else {
        format!("{}K", tokens / 1000)
    }
}
