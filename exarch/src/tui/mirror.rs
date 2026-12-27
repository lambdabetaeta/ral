//! The record-to-screen half of the scrollback: a [`Mirror`] steps the view
//! fold and annotates each block as it lands with what only the stream around
//! it can tell — prose's ink, a burst's grain and per-call context floors —
//! in the block's own [`BlockState`].  Grouping and ownership are the
//! fold's; the live scrollback and the `exarch export` renderer both read the
//! fold's blocks through their faces.

use super::block::{BlockNote, BlockState, Chrome};
use super::dial::Detail;
use super::fidelity::Fidelity;
use super::palette::AgentSlot;
use crate::record::{Block, BlockKind, Blocks, Delta, Member, Record, Recorded, Refusal};
use std::collections::HashMap;

pub(super) struct Mirror {
    pub(super) fold: Blocks<BlockState>,
    /// Palette slot stamped onto every rail glyph; root is `0`.
    pub(super) agent: AgentSlot,
    /// The rung a burst's deliberation is born at — `/thinking`'s standing
    /// datum, which [`Self::set_thinking_level`] moves on every burst at once
    /// and every burst still to arrive is born at.
    pub(super) thinking: Detail,
    /// The most recent `ral` script, which an answer's echo signal is read
    /// against — a fact about the stream, accumulated as the calls land.
    last_ral_cmd: Option<String>,
    /// The first block whose display state may have changed since the screen last
    /// took this mark ([`Self::take_stale`]); `usize::MAX` for none.
    stale: usize,
    /// Changed lines summed over every change and diff card that has landed:
    /// the session's code footprint, which a rewind does not take back, since
    /// it reverts no code.
    touched: u32,
}

impl Mirror {
    pub(super) fn new(agent: AgentSlot, thinking: Detail) -> Self {
        Self {
            fold: Blocks::new(),
            agent,
            thinking,
            last_ral_cmd: None,
            stale: 0,
            touched: 0,
        }
    }

    /// Step the fold, annotate what changed, and return any blocks dropped by a clear.
    /// A record changes only the tail or one call's block.
    pub(super) fn try_step(
        &mut self,
        rec: &Recorded<Record>,
    ) -> Result<(Delta, Vec<Block<BlockState>>), Refusal> {
        let (delta, gone) = self.fold.try_step(rec)?;
        let tail = self.fold.blocks().len().saturating_sub(1);
        match delta {
            Delta::Opened(n) => {
                let first = self.fold.blocks().len().saturating_sub(n);
                self.touch(first.saturating_sub(1));
                for at in first..self.fold.blocks().len() {
                    self.opened(at);
                    self.count(at, |kind| super::block::lines_changed(kind).unwrap_or(0));
                }
            }
            // A cut burst sits just above the rewind's marker.
            Delta::Rewound => {
                self.touch(tail.saturating_sub(1));
                self.opened(tail);
            }
            Delta::Cleared => {
                self.touch(0);
                self.opened(tail);
            }
            Delta::Joined => {
                self.touch(tail);
                self.stamp(tail);
                self.count(tail, |kind| match kind {
                    BlockKind::Changes { changes, .. } => {
                        changes.last().map_or(0, crate::card::Change::lines)
                    }
                    _ => 0,
                });
            }
            Delta::Observed(at) | Delta::Patched(at) => self.touch(at),
            Delta::Quiet => {}
        }
        Ok((delta, gone))
    }

    /// Set chrome aside at the tail.
    pub(super) fn push_chrome(&mut self, chrome: Chrome) {
        self.fold.aside(BlockState::aside(chrome));
        self.touch(self.fold.blocks().len().saturating_sub(1));
    }

    /// Set the rung every burst's deliberation reads at: the bursts on
    /// screen move now, and the ones still to come are born there.
    pub(super) fn set_thinking_level(&mut self, level: Detail) {
        self.thinking = level;
        for state in self.fold.slots_mut() {
            state.set_thinking(level);
        }
        self.touch(0);
    }

    /// Mark block `at` as changed.
    pub(super) fn touch(&mut self, at: usize) {
        self.stale = self.stale.min(at);
    }

    /// The first block whose display state may have changed since the last call.
    pub(super) fn take_stale(&mut self) -> usize {
        std::mem::replace(&mut self.stale, usize::MAX)
    }

    pub(super) fn touched(&self) -> u32 {
        self.touched
    }

    /// A block no record holds yet, to draw at the tail.
    pub(super) fn fresh(&self, kind: BlockKind) -> (BlockKind, BlockState) {
        let note = match &kind {
            BlockKind::Answer { text } => BlockNote::Prose(self.fidelity(text)),
            _ => BlockNote::default(),
        };
        let state = BlockState::new(&kind, note, self.thinking);
        (kind, state)
    }

    fn count(&mut self, at: usize, lines: impl Fn(&BlockKind) -> u32) {
        if let Some(block) = self.fold.blocks().get(at) {
            self.touched = self.touched.saturating_add(lines(block.kind()));
        }
    }

    /// Annotate the block the fold just opened at `at`.
    fn opened(&mut self, at: usize) {
        let Some(block) = self.fold.blocks().get(at) else {
            return;
        };
        let note = match block.kind() {
            BlockKind::Answer { text } => BlockNote::Prose(self.fidelity(text)),
            BlockKind::Burst(_) => BlockNote::Burst {
                answer_chars: 0,
                floors: HashMap::new(),
            },
            _ => BlockNote::Bare,
        };
        let thinking = self.thinking;
        if let Some((kind, state)) = self.fold.slot_mut(at) {
            *state = BlockState::new(kind, note, thinking);
        }
        self.touch(at);
        self.stamp(at);
        self.grain(at);
    }

    /// Stamp a call that just landed at `at` with the context floor it
    /// was made under; a `ral` one is also the script later prose is read
    /// against.
    fn stamp(&mut self, at: usize) {
        let Some(BlockKind::Burst(burst)) = self.fold.blocks().get(at).map(Block::kind) else {
            return;
        };
        let Some(Member::Call(call)) = burst.members().last() else {
            return;
        };
        let (id, floor) = (call.id(), self.context_floor());
        if call.tool() == "ral" {
            self.last_ral_cmd = Some(call.cmd().to_owned());
        }
        if let Some((_, state)) = self.fold.slot_mut(at) {
            state.stamp(id, floor);
        }
    }

    /// Weigh the deliberation above prose at `at` against it: the
    /// grain's denominator is the mass of the prose that deliberation became,
    /// which the record precedes and the view therefore measures.
    fn grain(&mut self, at: usize) {
        let Some(BlockKind::Answer { text }) = self.fold.blocks().get(at).map(Block::kind) else {
            return;
        };
        let chars = u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
        let Some(above) = at.checked_sub(1) else {
            return;
        };
        if self
            .fold
            .slot_mut(above)
            .is_some_and(|(_, state)| state.set_answer_chars(chars))
        {
            self.touch(above);
        }
    }

    /// The epistemic signal prose is stamped with: the turn's context
    /// pressure, and how far this text merely restates the script it followed.
    fn fidelity(&self, text: &str) -> Fidelity {
        Fidelity {
            context: self.context_floor(),
            echo: self
                .last_ral_cmd
                .as_deref()
                .map_or(0, |cmd| super::fidelity::echo_delta(text, cmd)),
        }
    }

    /// The turn's degradation floor, graded against the last prompt's size.
    /// Both terms are the fold's own: the model in force carries its window.
    fn context_floor(&self) -> u8 {
        super::fidelity::context_floor(self.fold.last_input(), self.fold.context_window())
    }
}
