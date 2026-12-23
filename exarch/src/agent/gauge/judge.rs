//! What is to be done about the context before a request: one judgment, from
//! numbers alone.

use crate::provider::Selected;
use genai::chat::ReasoningEffort;

/// The window assumed of a model whose own is unknown, until a refusal teaches
/// it: the smallest that is common.
const UNKNOWN_WINDOW: u64 = 128_000;
/// The least room past the brink: a command's output, some 12K tokens, and a
/// short answer.
const BRINK_ROOM: u64 = 16_384;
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
    /// Whether the provider will have to read the whole request anew.
    pub lost: bool,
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

    /// A twentieth before the end, and never less than [`BRINK_ROOM`].
    pub(crate) fn brink(&self) -> u64 {
        self.window
            .saturating_sub((self.window / 20).max(BRINK_ROOM))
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

/// What to do, and what will then have been told.
pub(crate) fn judge(reading: Reading, told: Told) -> (Step, Told) {
    let Reading {
        window,
        used,
        folded,
        lost,
        turn,
        tools,
    } = reading;
    if lost && folded.is_some() {
        return (Step::Fold, told);
    }
    let brink = reading.past_brink();
    // In a small window the brink comes first, and then it is the only line.
    if !brink && used <= reading.mark() {
        return (Step::Rest, Told::default());
    }
    let enough = if brink { window / 2 } else { window / 10 * 3 };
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

/// Whether the provider's cache of the request last answered is lost to one
/// sent under `next`. With none answered there is nothing to tell by.
pub(crate) fn cache_lost(answered: Option<&Selected>, next: &Selected) -> bool {
    fn cache(of: &Selected) -> impl PartialEq + '_ {
        let effort = of.tuning.effort.as_ref();
        let effort = effort.map(ReasoningEffort::variant_name);
        (&of.service, &of.account, &of.model, &of.via, effort)
    }
    answered.is_some_and(|last| cache(last) != cache(next))
}

/// `812K`, or the number itself under a thousand.
pub(crate) fn thousands(tokens: u64) -> String {
    if tokens < 1000 {
        tokens.to_string()
    } else {
        format!("{}K", tokens / 1000)
    }
}
