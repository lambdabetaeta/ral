//! Each agent's live state, which the log does not record. It is a state and not a
//! history: a window that falls behind is sent only the latest.

use super::messages::{LiveUpdate, TextUpdate, Vitals};
use crate::record::{AgentId, AgentState, Cause, Commit, Transient};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct LiveStates(BTreeMap<AgentId, Live>);

/// Per-agent revision and text positions already sent to one window.
#[derive(Default)]
pub(super) struct SentStates(BTreeMap<AgentId, (u64, [(u64, usize); 2])>);

struct Live {
    /// Counts the changes.
    rev: u64,
    root: bool,
    answer: StreamingText,
    thought: StreamingText,
    vitals: Vitals,
}

impl Live {
    fn cut(&mut self) {
        self.answer.clear();
        self.thought.clear();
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

    /// Advance the window's `(cuts, length)` to this text and return the delta.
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
    fn touch(&mut self, agent: AgentId, now: u64) -> &mut Live {
        let live = self.0.entry(agent).or_insert_with(|| Live {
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
        });
        live.rev += 1;
        live
    }

    /// Apply a transient event to the live state. The match is exhaustive, so a new
    /// kind of event must say what it does here.
    pub(super) fn hear(&mut self, agent: AgentId, transient: Transient, now: u64) {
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
            Transient::Died {
                reason,
                mut failures,
            } => {
                let live = self.touch(agent, now);
                live.cut();
                // A root's death is a failure by its reason alone; a helper's is
                // its parent's affair.
                if live.root
                    && failures.is_empty()
                    && !matches!(reason, Cause::Ended | Cause::Cancelled)
                {
                    failures.push(reason.explain());
                }
                live.vitals.gone = Some(failures);
            }
            Transient::Fault { text } => self.touch(agent, now).vitals.fault = Some(text),
            Transient::Elided { .. } => {}
        }
    }

    /// The log has `commit`: an answer in it is unfinished no more.
    pub(super) fn record(&mut self, commit: &Commit) {
        if commit.answers()
            && let Some(live) = self.0.get_mut(&commit.agent())
        {
            live.cut();
            live.rev += 1;
        }
    }

    /// `agent` is there.
    pub(super) fn born(&mut self, agent: AgentId, root: bool, now: u64) {
        self.touch(agent, now).root = root;
    }

    /// The first root at work, or else the first: what it is doing, and since when.
    pub(super) fn foremost(&self) -> Option<(AgentId, AgentState, u64)> {
        let live = (self.0.iter()).filter(|(_, live)| live.root && live.vitals.gone.is_none());
        live.min_by_key(|(_, live)| !live.vitals.state.pending())
            .map(|(&agent, live)| (agent, live.vitals.state, live.vitals.since))
    }

    /// Whether there were roots, and all have gone.
    pub(super) fn ended(&self) -> bool {
        let mut roots = self.0.values().filter(|live| live.root).peekable();
        roots.peek().is_some() && roots.all(|live| live.vitals.gone.is_some())
    }

    /// Who has gone, and nothing unfinished: all that a window may be told
    /// before it has the history, a line of which might else hide it.
    pub(super) fn gone(&self) -> Vec<LiveUpdate> {
        (self.0.iter())
            .filter(|(_, live)| live.vitals.gone.is_some())
            .map(|(&agent, live)| LiveUpdate {
                agent,
                answer: TextUpdate::default(),
                thought: TextUpdate::default(),
                vitals: live.vitals.clone(),
            })
            .collect()
    }

    /// Return changes since `sent` and advance it.
    pub(super) fn changed(&self, sent: &mut SentStates) -> Vec<LiveUpdate> {
        let mut states = Vec::new();
        for (&agent, live) in &self.0 {
            let (rev, [answer, thought]) = sent.0.entry(agent).or_default();
            if *rev != live.rev {
                *rev = live.rev;
                states.push(LiveUpdate {
                    agent,
                    answer: live.answer.grown(answer),
                    thought: live.thought.grown(thought),
                    vitals: live.vitals.clone(),
                });
            }
        }
        states
    }

    /// The bytes of unfinished text held.
    #[cfg(test)]
    pub(super) fn kept(&self) -> usize {
        self.0
            .values()
            .map(|live| live.answer.text.len() + live.thought.text.len())
            .sum()
    }
}
