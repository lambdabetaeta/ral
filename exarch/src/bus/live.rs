//! How far the run is, and what its agents do that no line says. It is a state and not a
//! history: a reader that falls behind sees only the latest.

use super::signal::LogCursors;
use crate::app::now_unix_ms;
use crate::provider::Usage;
use crate::record::{AgentId, AgentState, Cause, Commit, Cursor, Transient};
use ral_core::sync::{CondvarExt as _, LockExt as _};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Condvar, Mutex};
use std::time::Instant;

/// Written where the run publishes, not always under its lock. A leaf: no writer locks under it.
pub(crate) struct Live {
    state: Mutex<State>,
    changed: Condvar,
}

pub(crate) struct State {
    pub(crate) reach: LogCursors,
    pub(crate) usage: Usage,
    pub(crate) agents: LiveStates,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the hub tells these from the next step")
    )]
    pub(crate) troubles: Vec<String>,
}

impl Default for Live {
    fn default() -> Self {
        let start = Cursor::start();
        let state = State {
            reach: LogCursors {
                written: start,
                certified: start,
            },
            usage: Usage::default(),
            agents: LiveStates::default(),
            troubles: Vec::new(),
        };
        Self {
            state: Mutex::new(state),
            changed: Condvar::new(),
        }
    }
}

impl Live {
    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state.lock_ignore_poison());
        self.changed.notify_all();
    }

    pub(super) fn born(&self, agent: AgentId, root: bool) {
        self.change(|state| state.agents.born(agent, root, now_unix_ms()));
    }

    pub(super) fn hear(&self, agent: AgentId, transient: Transient) {
        self.change(|state| state.agents.hear(agent, transient, now_unix_ms()));
    }

    /// The log stands at `reach`, with `commits` new in it. One change, so that no reader
    /// sees a line and its unfinished copy apart.
    pub(super) fn advance(&self, commits: &[Commit], reach: LogCursors) {
        self.change(|state| {
            for commit in commits {
                state.agents.record(commit);
            }
            state.reach = reach;
        });
    }

    pub(super) fn add_usage(&self, usage: Usage) {
        self.change(|state| state.usage += usage);
    }

    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "a model's saver tells these from the next step")
    )]
    pub(crate) fn trouble(&self, why: String) {
        self.change(|state| state.troubles.push(why));
    }

    /// Have every waiter look again, after a change to what it reads beside this state. The
    /// lock is taken first, so a waiter has either not looked yet or is waiting.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the hub calls this from the next step")
    )]
    pub(crate) fn wake(&self) {
        self.change(|_| {});
    }

    pub(crate) fn look<T>(&self, look: impl FnOnce(&State) -> T) -> T {
        look(&self.state.lock_ignore_poison())
    }

    /// What `look` first finds, asked now and after every change; `None` at `deadline`.
    /// `look` runs under the lock, so it must not block.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the hub and headless wait here from the next step"
        )
    )]
    pub(crate) fn wait<T>(
        &self,
        deadline: Option<Instant>,
        mut look: impl FnMut(&State) -> Option<T>,
    ) -> Option<T> {
        let mut state = self.state.lock_ignore_poison();
        loop {
            if let Some(found) = look(&state) {
                return Some(found);
            }
            state = match deadline {
                None => self.changed.wait_ignore_poison(state),
                Some(deadline) => {
                    let left = deadline.checked_duration_since(Instant::now())?;
                    self.changed.wait_timeout_ignore_poison(state, left).0
                }
            };
        }
    }
}

#[derive(Default)]
pub(crate) struct LiveStates(BTreeMap<AgentId, Activity>);

/// Per-agent revision and text positions already sent to one reader.
#[derive(Default)]
pub(crate) struct SentStates(BTreeMap<AgentId, (u64, [(u64, usize); 2])>);

struct Activity {
    /// Counts the changes.
    rev: u64,
    root: bool,
    answer: StreamingText,
    thought: StreamingText,
    /// Its `gone` stays `None`: [`Activity::vitals`] words it from `death`.
    vitals: Vitals,
    /// Why its life ended, and what went wrong in that.
    death: Option<(Cause, Vec<String>)>,
}

impl Activity {
    fn cut(&mut self) {
        self.answer.clear();
        self.thought.clear();
    }

    fn vitals(&self) -> Vitals {
        let gone = self.death.as_ref().map(|(reason, failures)| {
            let mut failures = failures.clone();
            // A root's death is a failure by its reason alone; a helper's is
            // its parent's affair.
            if self.root
                && failures.is_empty()
                && !matches!(reason, Cause::Ended | Cause::Cancelled)
            {
                failures.push(reason.explain());
            }
            failures
        });
        Vitals {
            gone,
            ..self.vitals.clone()
        }
    }
}

/// A stream that is in no line of the log yet, and how often it has been cut.
#[derive(Default)]
struct StreamingText {
    text: String,
    cuts: u64,
}

impl StreamingText {
    fn clear(&mut self) {
        if !self.text.is_empty() {
            self.text.clear();
            self.cuts += 1;
        }
    }

    /// Advance a reader's `(cuts, length)` to this text and return the delta.
    fn grown(&self, sent: &mut (u64, usize)) -> TextUpdate {
        let keep = if sent.0 == self.cuts { sent.1 } else { 0 };
        *sent = (self.cuts, self.text.len());
        TextUpdate {
            keep,
            add: self.text[keep..].into(),
        }
    }
}

impl LiveStates {
    /// Look up `agent`'s live state and advance its revision.
    fn touch(&mut self, agent: AgentId, now: u64) -> &mut Activity {
        let live = self.0.entry(agent).or_insert_with(|| Activity {
            rev: 0,
            root: false,
            answer: StreamingText::default(),
            thought: StreamingText::default(),
            vitals: Vitals {
                state: AgentState::Ready,
                since: now,
                streamed: 0,
                silent: None,
                fault: None,
                gone: None,
            },
            death: None,
        });
        live.rev += 1;
        live
    }

    /// Apply a transient event to the live state. The match is exhaustive, so a new
    /// kind of event must say what it does here.
    pub(crate) fn hear(&mut self, agent: AgentId, transient: Transient, now: u64) {
        match transient {
            Transient::Token(text) => {
                let live = self.touch(agent, now);
                live.answer.text.push_str(&text);
                live.vitals.streamed += text.chars().count() as u64;
            }
            Transient::Thinking(text) => {
                let live = self.touch(agent, now);
                live.thought.text.push_str(&text);
                live.vitals.streamed += text.chars().count() as u64;
            }
            Transient::State(next) => {
                let vitals = &mut self.touch(agent, now).vitals;
                if vitals.state != next {
                    (vitals.state, vitals.since, vitals.streamed) = (next, now, 0);
                }
            }
            Transient::ShellSilent(silent) => {
                self.touch(agent, now).vitals.silent = silent.then_some(now);
            }
            Transient::Boundary => self.touch(agent, now).cut(),
            Transient::Died { reason, failures } => {
                let live = self.touch(agent, now);
                live.cut();
                live.death = Some((reason, failures));
            }
            Transient::Fault { text } => self.touch(agent, now).vitals.fault = Some(text),
            Transient::Elided { .. } => {}
        }
    }

    /// The log has `commit`: an answer in it is unfinished no more.
    pub(crate) fn record(&mut self, commit: &Commit) {
        if commit.answers()
            && let Some(live) = self.0.get_mut(&commit.agent())
        {
            live.cut();
            live.rev += 1;
        }
    }

    /// `agent` is there.
    pub(crate) fn born(&mut self, agent: AgentId, root: bool, now: u64) {
        self.touch(agent, now).root = root;
    }

    /// The first root at work, or else the first: what it is doing, and since when.
    pub(crate) fn foremost(&self) -> Option<(AgentId, AgentState, u64)> {
        let live = (self.0.iter()).filter(|(_, live)| live.root && live.death.is_none());
        live.min_by_key(|(_, live)| !live.vitals.state.pending())
            .map(|(&agent, live)| (agent, live.vitals.state, live.vitals.since))
    }

    /// Whether there were roots, and all have gone.
    pub(crate) fn ended(&self) -> bool {
        let mut roots = self.0.values().filter(|live| live.root).peekable();
        roots.peek().is_some() && roots.all(|live| live.death.is_some())
    }

    /// Who has gone, and nothing unfinished: all that a window may be told
    /// before it has the history, a line of which might else hide it.
    pub(crate) fn gone(&self) -> Vec<LiveUpdate> {
        (self.0.iter())
            .filter(|(_, live)| live.death.is_some())
            .map(|(&agent, live)| LiveUpdate {
                agent,
                answer: TextUpdate::default(),
                thought: TextUpdate::default(),
                vitals: live.vitals(),
            })
            .collect()
    }

    /// Why `agent`'s life ended, if it has, with what went wrong in that.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "headless reads it from the next step")
    )]
    pub(crate) fn death(&self, agent: AgentId) -> Option<&(Cause, Vec<String>)> {
        self.0.get(&agent)?.death.as_ref()
    }

    /// Return changes since `sent` and advance it.
    pub(crate) fn changed(&self, sent: &mut SentStates) -> Vec<LiveUpdate> {
        let mut states = Vec::new();
        for (&agent, live) in &self.0 {
            let (rev, [answer, thought]) = sent.0.entry(agent).or_default();
            if *rev != live.rev {
                *rev = live.rev;
                states.push(LiveUpdate {
                    agent,
                    answer: live.answer.grown(answer),
                    thought: live.thought.grown(thought),
                    vitals: live.vitals(),
                });
            }
        }
        states
    }

    /// The bytes of unfinished text held.
    #[cfg(test)]
    pub(crate) fn kept(&self) -> usize {
        self.0
            .values()
            .map(|live| live.answer.text.len() + live.thought.text.len())
            .sum()
    }
}

/// One agent's current state that the log does not record.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LiveUpdate {
    pub(crate) agent: AgentId,
    pub(crate) answer: TextUpdate,
    pub(crate) thought: TextUpdate,
    pub(crate) vitals: Vitals,
}

/// The unfinished text: keep so many bytes of it, then add these.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TextUpdate {
    pub(crate) keep: usize,
    pub(crate) add: String,
}

/// `since` and `silent` are stamps by the run's clock.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Vitals {
    pub state: AgentState,
    pub since: u64,
    pub streamed: u64,
    pub silent: Option<u64>,
    /// Why it could not record.
    pub fault: Option<String>,
    /// Its life has ended, with what went wrong in that.
    pub gone: Option<Vec<String>>,
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
