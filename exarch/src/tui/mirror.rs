//! The record-to-screen half of the scrollback: a [`Mirror`] steps the view
//! fold and glosses each block as it lands with what only the stream around
//! it can tell — prose's ink, a burst's grain and per-call context floors —
//! in the block's own [`Face`].  Grouping, ownership and the window are the
//! fold's; the live scrollback and the `exarch export` renderer both read the
//! fold's blocks through their faces.

use super::block::{Chrome, Face, Gloss};
use super::dial::Detail;
use super::fidelity::Fidelity;
use super::palette::AgentSlot;
use crate::record::{Block, BlockKind, Blocks, Burst, Delta, Member, Record, Recorded, Refusal};
use std::collections::HashMap;

pub(super) struct Mirror {
    pub(super) fold: Blocks<Face>,
    /// Palette slot stamped onto every rail glyph; root is `0`.
    pub(super) agent: AgentSlot,
    /// The rung a burst's deliberation is born at — `/thinking`'s standing
    /// datum, which [`Self::set_thinking_level`] moves on every burst at once
    /// and every burst still to arrive is born at.
    pub(super) thinking: Detail,
    /// The most recent `ral` script, which an answer's echo signal is read
    /// against — a fact about the stream, accumulated as the calls land.
    last_ral_cmd: Option<String>,
    /// The first block whose face may have changed since the screen last
    /// took this mark ([`Self::take_stale`]); `usize::MAX` for none.
    stale: usize,
    /// Changed lines summed over every change and diff card that has landed:
    /// the session's code footprint, which neither a rewind nor the window
    /// takes back, since neither reverts the code.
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

    /// Step the fold and gloss what the step changed, returning the blocks
    /// that left the window.  A record moves the tail, or one call's block,
    /// so the work here is that block's and not the window's around it.
    pub(super) fn try_step(
        &mut self,
        rec: &Recorded<Record>,
    ) -> Result<(Delta, Vec<Block<Face>>), Refusal> {
        let (delta, gone) = self.fold.try_step(rec)?;
        self.stale = self.stale.saturating_sub(gone.len());
        let tail = self.fold.blocks().len().saturating_sub(1);
        match delta {
            Delta::Opened => {
                self.opened();
                self.count(|kind| super::block::lines_changed(kind).unwrap_or(0));
            }
            // A cut burst sits just above the rewind's marker.
            Delta::Rewound => {
                self.touch(tail.saturating_sub(1));
                self.opened();
            }
            Delta::Cleared => {
                self.touch(0);
                self.opened();
            }
            Delta::Joined => {
                self.touch(tail);
                self.stamp();
                self.count(|kind| match kind {
                    BlockKind::Changes { changes, .. } => {
                        changes.last().map_or(0, crate::card::Change::lines)
                    }
                    _ => 0,
                });
            }
            Delta::Grew => self.grew(),
            Delta::Observed(at) | Delta::Patched(at) => self.touch(at),
            Delta::Quiet => {}
        }
        Ok((delta, gone))
    }

    /// Set chrome aside at the tail, returning the blocks it pushed out of
    /// the window.
    pub(super) fn push_chrome(&mut self, chrome: Chrome) -> Vec<Block<Face>> {
        let gone = self.fold.aside(Face::aside(chrome));
        self.stale = self.stale.saturating_sub(gone.len());
        self.touch(self.fold.blocks().len().saturating_sub(1));
        gone
    }

    /// Set the rung every burst's deliberation reads at: the bursts on
    /// screen move now, and the ones still to come are born there.
    pub(super) fn set_thinking_level(&mut self, level: Detail) {
        self.thinking = level;
        for (_, _, face) in self.fold.slots_mut(0) {
            face.set_thinking(level);
        }
        self.touch(0);
    }

    /// Mark block `at` as changed.
    pub(super) fn touch(&mut self, at: usize) {
        self.stale = self.stale.min(at);
    }

    /// The first block whose face may have changed since the last call.
    pub(super) fn take_stale(&mut self) -> usize {
        std::mem::replace(&mut self.stale, usize::MAX)
    }

    pub(super) fn touched(&self) -> u32 {
        self.touched
    }

    /// The block an open line would land in were its record to open one —
    /// drawn at the tail until it does.
    pub(super) fn fresh(&self, answering: bool) -> (BlockKind, Face) {
        let (kind, gloss) = if answering {
            let fidelity = self
                .fold
                .blocks()
                .back()
                .map_or_else(Fidelity::default, |b| b.slot().fidelity());
            (
                BlockKind::Answer {
                    text: String::new(),
                },
                Gloss::Prose {
                    fidelity,
                    continues: self.continues_prose(self.fold.blocks().len()),
                },
            )
        } else {
            (BlockKind::Burst(Burst::default()), Gloss::default())
        };
        let face = Face::new(&kind, gloss, self.thinking);
        (kind, face)
    }

    fn count(&mut self, lines: impl Fn(&BlockKind) -> u32) {
        if let Some(last) = self.fold.blocks().back() {
            self.touched = self.touched.saturating_add(lines(last.kind()));
        }
    }

    /// Gloss the block the fold just opened at the tail.
    fn opened(&mut self) {
        let Some(at) = self.fold.blocks().len().checked_sub(1) else {
            return;
        };
        let gloss = match self.fold.blocks()[at].kind() {
            BlockKind::Answer { text } => Gloss::Prose {
                fidelity: self.fidelity(text),
                continues: self.continues_prose(at),
            },
            BlockKind::Burst(_) => Gloss::Burst {
                answer_chars: 0,
                floors: HashMap::new(),
            },
            _ => Gloss::Bare,
        };
        let thinking = self.thinking;
        if let Some((kind, face)) = self.fold.slot_mut(at) {
            *face = Face::new(kind, gloss, thinking);
        }
        self.touch(at);
        self.stamp();
        self.grain();
    }

    /// Restamp the prose the fold just grew at the tail.
    fn grew(&mut self) {
        let Some(at) = self.fold.blocks().len().checked_sub(1) else {
            return;
        };
        self.touch(at);
        let BlockKind::Answer { text } = self.fold.blocks()[at].kind() else {
            return;
        };
        let ink = self.fidelity(text);
        if let Some((_, face)) = self.fold.slot_mut(at) {
            face.set_fidelity(ink);
        }
        self.grain();
    }

    /// Stamp a call that just landed at the tail with the context floor it
    /// was made under; a `ral` one is also the script later prose is read
    /// against.
    fn stamp(&mut self) {
        let Some(BlockKind::Burst(burst)) = self.fold.blocks().back().map(Block::kind) else {
            return;
        };
        let Some(Member::Call(call)) = burst.members().last() else {
            return;
        };
        let (id, floor) = (call.id(), self.context_floor());
        if call.tool() == "ral" {
            self.last_ral_cmd = Some(call.cmd().to_owned());
        }
        let at = self.fold.blocks().len() - 1;
        if let Some((_, face)) = self.fold.slot_mut(at) {
            face.stamp(id, floor);
        }
    }

    /// Weigh the deliberation above prose at the tail against it: the
    /// grain's denominator is the mass of the prose that deliberation became,
    /// which the record precedes and the view therefore measures.
    fn grain(&mut self) {
        let blocks = self.fold.blocks();
        let Some(BlockKind::Answer { text }) = blocks.back().map(Block::kind) else {
            return;
        };
        let chars = u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
        let Some(above) = blocks.len().checked_sub(2) else {
            return;
        };
        if self
            .fold
            .slot_mut(above)
            .is_some_and(|(_, face)| face.set_answer_chars(chars))
        {
            self.touch(above);
        }
    }

    /// Whether prose landing at `at` continues a paragraph run: a block that
    /// renders nothing does not break one.
    fn continues_prose(&self, at: usize) -> bool {
        self.fold
            .blocks()
            .range(..at)
            .rev()
            .find(|b| super::block::renders(b.kind()))
            .is_some_and(|b| matches!(b.kind(), BlockKind::Answer { .. }))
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
