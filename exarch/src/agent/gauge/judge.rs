//! What is to be done about the context before a request: one judgment, from
//! numbers alone.

use crate::provider::Selected;
use genai::chat::ReasoningEffort;
use std::time::Duration;

/// The window assumed of a model whose own is unknown, until a refusal teaches
/// it: the smallest that is common.
const UNKNOWN_WINDOW: u64 = 128_000;
/// The least room past the brink, where the window has it: a command's output,
/// some 12K tokens, and a short answer.
const BRINK_ROOM: u64 = 16_384;
/// How long a cache is taken to live where its service does not say.
pub(crate) const UNSAID_LIFE: Duration = Duration::from_mins(30);
/// The most requests of an agent asked at rest: read from the cache, so many
/// cost no more than losing it would.
pub(crate) const REQUESTS_AT_REST: u8 = 10;
/// Turns between reminders, so one is seen and does not nag.
const REMIND_EVERY: u64 = 5;
/// Nudges at the brink before lines are copied: one may be missed.
const BRINK_NUDGES: u8 = 2;

/// The figures a judgment reads, in tokens.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Reading {
    pub window: u64,
    pub used: u64,
    /// What a fold of the waiting gists would leave; `None` if none waits.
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
    pub(crate) fn aim(&self) -> u64 {
        self.window / 5
    }

    /// Four fifths: room to write gists while a fold can still wait.
    pub(crate) fn mark(&self) -> u64 {
        self.window / 5 * 4
    }

    /// A twentieth before the end, and never less than [`BRINK_ROOM`]; but in a
    /// small window the mark itself.
    pub(crate) fn brink(&self) -> u64 {
        let room = (self.window / 20).max(BRINK_ROOM);
        self.window.saturating_sub(room).max(self.mark())
    }

    /// Three tenths: a context under it is short enough.
    fn enough(&self) -> u64 {
        self.window / 10 * 3
    }

    /// What the context holds once the waiting gists are shown.
    pub(crate) fn after_fold(&self) -> u64 {
        self.folded.unwrap_or(self.used)
    }

    /// Whether to ask an agent at rest for gists: its next request would not be
    /// short enough.
    pub(crate) fn worth_asking(&self) -> bool {
        self.after_fold() >= self.enough()
    }

    /// Whether the gists given bring the context down to the aim.
    pub(crate) fn suffices(&self) -> bool {
        self.after_fold() <= self.aim()
    }

    pub(crate) fn past_brink(&self) -> bool {
        self.used > self.brink()
    }
}

/// What has been nudged in this excursion past the mark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Told {
    /// The turn of the last nudge.
    last: Option<u64>,
    brink: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Rest,
    /// Show the waiting gists.
    Fold,
    Nudge(Nudge),
    /// Copy lines over old turns.
    Copy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Nudge {
    pub brink: bool,
    /// The excursion's first, which says all; a later one is a line.
    pub first: bool,
}

/// What to do, and what will then have been told. `lost` says that the provider
/// has to read the whole request anew.
pub(crate) fn judge(reading: Reading, lost: bool, told: Told) -> (Step, Told) {
    let Reading {
        window,
        used,
        folded,
        turn,
        tools,
    } = reading;
    if lost && folded.is_some() {
        return (Step::Fold, told);
    }
    if used <= reading.mark() {
        return (Step::Rest, Told::default());
    }
    let brink = reading.past_brink();
    let enough = if brink { window / 2 } else { reading.enough() };
    if folded.is_some_and(|left| left < enough) {
        return (Step::Fold, told);
    }
    let due = tools
        && if brink {
            told.brink < BRINK_NUDGES
        } else {
            told.last.is_none_or(|last| turn >= last + REMIND_EVERY)
        };
    if due {
        let nudge = Nudge {
            brink,
            first: told.last.is_none(),
        };
        let told = Told {
            last: Some(turn),
            brink: told.brink + u8::from(brink),
        };
        (Step::Nudge(nudge), told)
    } else {
        (if brink { Step::Copy } else { Step::Rest }, told)
    }
}

/// Whether a provider keeps one cache for requests under either selection.
pub(crate) fn same_cache(one: &Selected, other: &Selected) -> bool {
    fn key(of: &Selected) -> impl PartialEq + '_ {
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
