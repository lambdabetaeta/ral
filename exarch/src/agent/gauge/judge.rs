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
/// The most requests of an agent asked once quiesced: read from the cache, so many
/// cost no more than losing it would.
pub(crate) const REQUESTS_WHEN_QUIESCED: u8 = 10;
/// Forced nudges before copying begins; the model may miss one.
const MAX_FORCED_NUDGES: u8 = 2;
/// Past so many tokens a context is long in any window: to read it at every
/// request costs more than to write gists.
const LONG: u64 = 200_000;

/// The figures a judgment reads, in tokens unless said otherwise.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Reading {
    pub window: u64,
    pub used: u64,
    /// The bytes of the request that would be sent now.
    pub bytes: usize,
    /// Tokens left once any waiting gists are shown.
    pub after_fold: u64,
    /// Whether the agent holds a tool to give gists with.
    pub tools: bool,
}

impl Reading {
    pub(crate) fn assumed_window(window: Option<u64>) -> u64 {
        window.filter(|&w| w > 0).unwrap_or(UNKNOWN_WINDOW)
    }

    /// So low that the next nudge is long off.
    pub(crate) fn target(&self) -> u64 {
        (self.window / 5).min(LONG / 4)
    }

    /// Where a context is long.
    pub(crate) fn mark(&self) -> u64 {
        (self.window / 2).min(LONG)
    }

    /// Leave at least a twentieth of the window or [`FORCED_ROOM`],
    /// but never force compaction before four fifths.
    pub(crate) fn forced_at(&self) -> u64 {
        let room = (self.window / 20).max(FORCED_ROOM);
        self.window.saturating_sub(room).max(self.window / 5 * 4)
    }

    /// Whether to ask a quiesced agent for gists: its next request would be half
    /// as long again as the target.
    pub(crate) fn worth_asking(&self) -> bool {
        self.after_fold >= self.target() / 2 * 3
    }

    /// Whether the gists bring the context down to the target.
    pub(crate) fn suffices(&self) -> bool {
        self.after_fold <= self.target()
    }

    pub(crate) fn past_forced_threshold(&self) -> bool {
        self.used > self.forced_at()
    }
}

/// Nudges issued since crossing the mark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct NudgeHistory {
    /// What [`Reading::after_fold`] was at the last nudge.
    last: Option<u64>,
    forced_nudges: u8,
}

impl NudgeHistory {
    /// Whether the agent was told that one gist over everything is enough.
    pub(crate) fn one_is_enough(&self) -> bool {
        self.forced_nudges > 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContextAction {
    Rest,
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

/// Choose a step and update nudge history.
pub(crate) fn judge(reading: Reading, history: NudgeHistory) -> (ContextAction, NudgeHistory) {
    let forced = reading.past_forced_threshold();
    let left = reading.after_fold;
    if left <= reading.mark() && !forced {
        return (ContextAction::Rest, NudgeHistory::default());
    }
    // A fold since then lowers the count.
    let last = history.last.map(|last| last.min(left));
    let due = reading.tools
        && if forced {
            history.forced_nudges < MAX_FORCED_NUDGES
        } else {
            // Rarer the longer it is in vain, and never while nothing is added.
            last.is_none_or(|last| left >= last + last / 10)
        };
    if due {
        let nudge = Nudge {
            forced,
            first: last.is_none(),
        };
        let history = NudgeHistory {
            last: Some(left),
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
            NudgeHistory { last, ..history },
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

/// How long after `now` to ask a quiesced agent for gists: once five twelfths
/// have gone of what the cache, last read at `read`, had left of its `life` when
/// the agent quiesced, at `since`. A person who is quick then finds every word, and
/// there is time left to answer. `None` if nothing was left.
pub(crate) fn asks_in(read: u64, since: u64, now: u64, life: Duration) -> Option<Duration> {
    let age = Duration::from_millis(since.checked_sub(read)?);
    let left = life.checked_sub(age).filter(|left| !left.is_zero())?;
    let quiesced = Duration::from_millis(now.checked_sub(since)?);
    Some((left * 5 / 12).saturating_sub(quiesced))
}

/// `812K`, or the number itself under a thousand.
pub(crate) fn thousands(tokens: u64) -> String {
    if tokens < 1000 {
        tokens.to_string()
    } else {
        format!("{}K", tokens / 1000)
    }
}
