//! The view fold: folds the [`Transcript`] facts a scrollback draws, the
//! [`Display`] records and the [`Forensic`] rows into [`Blocks`] — the memo
//! `tui` and `headless` each keep their own of, stepped by the record and read
//! through [`BlockKind`].
//!
//! The fold decides, in one place, everything a printer would otherwise
//! re-derive: what a block is (a [`Burst`] of deliberation and the calls it
//! ordered, a run of changes, a barrier), what each call owns (its effects and
//! its verdict), and how long a block lives ([`BLOCKS_WINDOW`]).  A printer
//! keeps what it derives for a block in that block's slot, so its cache lives
//! and dies with the block.
//!
//! [`Block`]'s constructor is private to this module: a printer draws a
//! block, it cannot mint one.  [`Blocks::step`] is one exhaustive match over
//! the outer `Record`, matching by reference: an arm that moves no block
//! clones nothing.

use super::{
    BlockId, Control, Display, EditAuthority, Eviction, Forensic, ItemKind, Model, Record,
    Recorded, Refusal, Role, Seq, Settlement, SpanRow, Transcript, Voice,
};
use crate::card::{Card, Change, Effect, Field, FieldVal, Landed, Mark, Role as Ink, Span};
use crate::provider::{ProviderError, Usage};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum as _;
use ral_core::shell::runtime::Observation;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};

/// What a [`Block`] is: the [`Display`] records grouped as a reader takes
/// them in, plus the [`Forensic`] rows this fold draws — errors, notes.
#[derive(Debug)]
pub enum BlockKind {
    Burst(Burst),
    Prompt {
        text: String,
        turn: Option<u64>,
    },
    Answer {
        text: String,
    },
    /// A call that stated no intent, its input unparsed: a bare barrier that
    /// owns nothing.
    Tool {
        tool: String,
        cmd: String,
    },
    HarnessCall {
        verb: String,
        subject: Option<String>,
        payload: String,
        failed: bool,
    },
    SubagentDone {
        name: String,
        outcome: Settlement,
        elapsed_ms: u64,
    },
    /// An observation read on its own: a denial, a worker's birth, or an
    /// effect no call owns.
    Observation {
        landed: Landed,
    },
    /// A run of file changes, read as one patch: whatever the work between
    /// two calls wrote.
    Changes {
        changes: Vec<Change>,
    },
    Card {
        card: Card,
    },
    Done {
        id: Option<u64>,
        title: String,
        elapsed_ms: Option<u64>,
        outcome: ral_core::fact::Done,
    },
    Context {
        rows: Vec<SpanRow>,
    },
    Cancelled,
    Error {
        text: String,
    },
    ProviderError {
        error: ProviderError,
    },
    Stalled {
        error: ProviderError,
    },
    SystemNote {
        text: String,
    },
    /// A turn rule outside any burst.
    Turn {
        id: u64,
    },
    Evicted {
        eviction: Eviction,
    },
    Rewound {
        anchor: u64,
    },
    Cleared,
    /// Drawn by a printer between records ([`Blocks::aside`]), its content
    /// carried in the slot.  It closes the tail as any block does.
    Aside,
}

/// One burst of deliberation and the work it ordered, in arrival order.
#[derive(Debug, Default)]
pub struct Burst {
    members: Vec<Member>,
}

#[derive(Debug)]
pub enum Member {
    Thinking(String),
    Call(Call),
    /// A turn boundary interior to the burst: each call is its own provider
    /// round-trip.  Drawn as nothing, but a rewind may cut here.
    Turn(u64),
}

impl Burst {
    pub fn members(&self) -> &[Member] {
        &self.members
    }

    pub fn thinking(&self) -> impl Iterator<Item = &str> {
        self.members.iter().filter_map(|m| {
            let Member::Thinking(text) = m else {
                return None;
            };
            Some(text.as_str())
        })
    }

    pub fn calls(&self) -> impl DoubleEndedIterator<Item = &Call> {
        self.members.iter().filter_map(|m| {
            let Member::Call(call) = m else {
                return None;
            };
            Some(call)
        })
    }

    /// Whether the next line of thinking grows the last stretch rather than
    /// opening one: the fold's own rule, for a printer's open line to share.
    pub fn grows_thinking(&self) -> bool {
        matches!(self.members.last(), Some(Member::Thinking(_)))
    }

    fn call_mut(&mut self, seq: Seq) -> Option<&mut Call> {
        self.members.iter_mut().rev().find_map(|m| {
            let Member::Call(call) = m else {
                return None;
            };
            (call.seq == seq).then_some(call)
        })
    }

    fn last_call_mut(&mut self) -> Option<&mut Call> {
        self.members.iter_mut().rev().find_map(|m| {
            let Member::Call(call) = m else {
                return None;
            };
            Some(call)
        })
    }
}

/// One call with a stated intent, and everything it was seen to do.
#[derive(Debug)]
pub struct Call {
    seq: Seq,
    tool: String,
    cmd: String,
    intent: String,
    verdict: Option<Verdict>,
    /// Deduped on arrival: a call that read one file twice did one thing.
    effects: Vec<Effect>,
    seen: HashSet<Fact>,
}

impl Call {
    pub fn id(&self) -> BlockId {
        BlockId::new(self.seq)
    }

    pub fn tool(&self) -> &str {
        &self.tool
    }

    pub fn cmd(&self) -> &str {
        &self.cmd
    }

    pub fn intent(&self) -> &str {
        &self.intent
    }

    pub fn verdict(&self) -> Option<Verdict> {
        self.verdict
    }

    pub(crate) fn effects(&self) -> &[Effect] {
        &self.effects
    }

    /// Take `effect` in unless it repeats one already held; reports whether
    /// it was new.
    fn absorb(&mut self, effect: Effect) -> bool {
        let new = self.seen.insert(Fact::of(&effect));
        if new {
            self.effects.push(effect);
        }
        new
    }
}

/// What makes two effects the one fact: a path read again, an argv run
/// again to the same exit status, a pattern searched again in the same scope.
#[derive(Debug, PartialEq, Eq, Hash)]
enum Fact {
    Read(String),
    Command(Vec<String>, u8),
    Grep(String, String),
}

impl Fact {
    fn of(effect: &Effect) -> Self {
        match effect {
            Effect::Read(r) => Self::Read(r.path.clone()),
            Effect::Command(c) => Self::Command(c.argv.clone(), c.status),
            Effect::Grep(g) => Self::Grep(g.scope.clone(), g.pattern.clone()),
        }
    }
}

/// What a result told the call it answers: how much it moved, and whether
/// the run failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    pub lines: u32,
    pub failed: bool,
}

impl Verdict {
    pub fn of(text: &str, failed: bool) -> Self {
        Self {
            lines: u32::try_from(text.lines().count()).unwrap_or(u32::MAX),
            failed,
        }
    }
}

/// One committed block of scrollback, with the slot its printer keeps
/// beside it.
#[derive(Debug)]
pub struct Block<S = ()> {
    kind: BlockKind,
    /// Bumped by every change the fold makes to `kind` in place.
    rev: u64,
    slot: S,
}

impl<S> Block<S> {
    pub fn kind(&self) -> &BlockKind {
        &self.kind
    }

    pub fn slot(&self) -> &S {
        &self.slot
    }

    pub fn slot_mut(&mut self) -> (&BlockKind, &mut S) {
        (&self.kind, &mut self.slot)
    }
}

/// What one [`Blocks::step`] did to the memo — the whole of what a printer
/// needs in order to draw the change rather than the window around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delta {
    /// A block opened at the tail.
    Opened,
    /// The tail's lane grew: its prose, or its burst's last stretch of
    /// thinking.
    Grew,
    /// A member joined the tail as its last: a stretch, a call or a turn
    /// rule its burst, a change its run.
    Joined,
    /// An effect joined the last call of the burst at this index, as its
    /// last effect.  The step opened nothing, so evicted nothing: the index
    /// stands after it.
    Observed(usize),
    /// A verdict settled a call of the burst at this index, which stands as
    /// [`Self::Observed`]'s does.
    Patched(usize),
    /// The tail was cut back to before a turn, and a block opened there.
    Rewound,
    /// Every earlier block was dropped; the memo holds only the clear's own
    /// marker, [`BlockKind::Cleared`].
    Cleared,
    /// The record moved no block: ambient totals, or a record that draws nothing.
    Quiet,
}

/// Past this many resident blocks, the oldest are dropped.
///
/// The one window, for every printer: what leaves the fold leaves the screen,
/// and no printer keeps a second trim of its own.  It counts blocks, never
/// their members, so no burst crowds itself out.  Sized for memory alone —
/// map/exarch/frontend has the measured bound — since no printer's step or
/// frame may cost in proportion to it.
pub const BLOCKS_WINDOW: usize = 10_000;

/// The view fold's memo: the last [`BLOCKS_WINDOW`] blocks this session has
/// recorded or a printer has set aside, in order, each with its slot `S`.
#[allow(
    clippy::struct_field_names,
    reason = "the memo is the blocks; the field can only be called that"
)]
pub struct Blocks<S = ()> {
    blocks: VecDeque<Block<S>>,
    /// What left the head during the step in hand, handed back as it ends.
    retired: Vec<Block<S>>,
    /// Cumulative usage this session has billed, per the forensic usage trail
    /// — one of the fidelity inputs this fold admits Forensic for.
    usage: Usage,
    /// The last turn's prompt size — the context gauge's numerator.
    last_input: u64,
    model: Option<Model>,
    /// High-water [`Seq`]: a record at or below it has been folded already,
    /// which is what makes a step idempotent.
    seen: Option<Seq>,
}

impl Default for Blocks {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: Default> Blocks<S> {
    pub fn blocks(&self) -> &VecDeque<Block<S>> {
        &self.blocks
    }

    pub fn slot_mut(&mut self, at: usize) -> Option<(&BlockKind, &mut S)> {
        self.blocks.get_mut(at).map(Block::slot_mut)
    }

    /// Each block's kind from the `from`th on, its revision — bumped by
    /// every change the fold makes to it in place, which is what a printer's
    /// cache of it is keyed by — and its slot.
    pub fn slots_mut(&mut self, from: usize) -> impl Iterator<Item = (&BlockKind, u64, &mut S)> {
        let from = from.min(self.blocks.len());
        self.blocks
            .range_mut(from..)
            .map(|b| (&b.kind, b.rev, &mut b.slot))
    }

    /// Cumulative usage billed so far, per the forensic usage trail — the
    /// context-floor numerator a printer grades committed prose against.
    pub fn usage(&self) -> Usage {
        self.usage
    }

    /// The last turn's prompt size, overwritten (not summed) by each measured usage delta.
    pub fn last_input(&self) -> u64 {
        self.last_input
    }

    /// The context window the model in force was minted with, if known.
    pub fn context_window(&self) -> Option<u64> {
        self.model.as_ref().and_then(Model::window)
    }

    /// The effect a [`Delta::Observed`] naming block `at` added.
    pub(crate) fn observed(&self, at: usize) -> Option<&Effect> {
        let BlockKind::Burst(burst) = &self.blocks.get(at)?.kind else {
            return None;
        };
        burst.calls().next_back()?.effects.last()
    }

    /// Whether the next answer record grows the tail rather than opening a
    /// block — the rule a printer's open prose line is drawn by.
    pub fn takes_answer(&self) -> bool {
        matches!(
            self.blocks.back().map(Block::kind),
            Some(BlockKind::Answer { .. })
        )
    }

    /// Whether the next thinking record lands in the tail's burst.
    pub fn takes_thinking(&self) -> bool {
        matches!(
            self.blocks.back().map(Block::kind),
            Some(BlockKind::Burst(_))
        )
    }

    /// Fold one witnessed fact in, reporting what it moved and handing back
    /// the blocks that left the window.  A record the memo has already folded
    /// moves nothing, so the same log stepped twice and stepped once are the
    /// same memo.
    /// # Panics
    /// A live-authored record contradicts the model in force.
    pub fn step(&mut self, record: &Recorded<Record>) -> (Delta, Vec<Block<S>>) {
        self.try_step(record)
            .unwrap_or_else(|why| panic!("live view refused a record: {why}"))
    }

    /// Fold a record read from disk, refusing invalid control data.
    /// # Errors
    /// The record contradicts the model in force.
    pub fn try_step(
        &mut self,
        record: &Recorded<Record>,
    ) -> Result<(Delta, Vec<Block<S>>), Refusal> {
        let seq = record.locus().seq();
        if self.seen.is_some_and(|folded| seq <= folded) {
            return Ok((Delta::Quiet, Vec::new()));
        }
        let delta = match record.value() {
            Record::Transcript(p) => self.step_transcript(p),
            Record::Control(control) => {
                self.step_control(&record.with_value(control))
                    .map_err(|reason| Refusal::Foreign {
                        record: Box::new(record.value().clone()),
                        reason,
                    })?
            }
            Record::Display(d) => self.step_display(seq, d.clone()),
            Record::Forensic(f) => self.step_forensic(f),
        };
        self.seen = Some(seq);
        Ok((delta, self.evict()))
    }

    /// Set a printer's own block at the tail — chrome drawn between records —
    /// handing back what it pushed out of the window.  It is a block like any
    /// other: it closes the tail and leaves with the window.
    pub fn aside(&mut self, slot: S) -> Vec<Block<S>> {
        self.blocks.push_back(Block {
            kind: BlockKind::Aside,
            rev: 0,
            slot,
        });
        self.evict()
    }

    /// Drop the oldest resident blocks past [`BLOCKS_WINDOW`] and hand back
    /// everything that left during the step.
    fn evict(&mut self) -> Vec<Block<S>> {
        let excess = self.blocks.len().saturating_sub(BLOCKS_WINDOW);
        self.retired.extend(self.blocks.drain(..excess));
        std::mem::take(&mut self.retired)
    }

    fn open(&mut self, kind: BlockKind) -> Delta {
        self.blocks.push_back(Block {
            kind,
            rev: 0,
            slot: S::default(),
        });
        Delta::Opened
    }

    /// Grow the tail's prose, or open it.  The model's prose arrives one
    /// record per line, so a block is the run of records that meet: a record
    /// of any other kind ends the run.
    fn say(&mut self, more: String) -> Delta {
        if let Some(Block {
            kind: BlockKind::Answer { text },
            rev,
            ..
        }) = self.blocks.back_mut()
        {
            text.push_str(&more);
            *rev += 1;
            return Delta::Grew;
        }
        self.open(BlockKind::Answer { text: more })
    }

    /// Grow the tail burst's last stretch of thinking, or add one.
    fn think(&mut self, more: String) -> Delta {
        if let Some(Block {
            kind: BlockKind::Burst(burst),
            rev,
            ..
        }) = self.blocks.back_mut()
            && let Some(Member::Thinking(text)) = burst.members.last_mut()
        {
            text.push_str(&more);
            *rev += 1;
            return Delta::Grew;
        }
        self.join(Member::Thinking(more))
    }

    /// Add `member` to the burst at the tail.  With none there, deliberation
    /// and work open one, and a turn rule is the boundary it draws.
    fn join(&mut self, member: Member) -> Delta {
        if let Some(Block {
            kind: BlockKind::Burst(burst),
            rev,
            ..
        }) = self.blocks.back_mut()
        {
            burst.members.push(member);
            *rev += 1;
            return Delta::Joined;
        }
        match member {
            Member::Turn(id) => self.open(BlockKind::Turn { id }),
            member @ (Member::Thinking(_) | Member::Call(_)) => {
                self.open(BlockKind::Burst(Burst {
                    members: vec![member],
                }))
            }
        }
    }

    /// Add `change` to the run of changes at the tail, or open one.
    fn change(&mut self, change: Change) -> Delta {
        if let Some(Block {
            kind: BlockKind::Changes { changes },
            rev,
            ..
        }) = self.blocks.back_mut()
        {
            changes.push(change);
            *rev += 1;
            return Delta::Joined;
        }
        self.open(BlockKind::Changes {
            changes: vec![change],
        })
    }

    /// Attach a verdict to the call it names.  A target this fold cannot
    /// find — evicted, or never resident — is [`Delta::Quiet`].
    fn settle(&mut self, call: BlockId, verdict: Verdict) -> Delta {
        for (at, block) in self.blocks.iter_mut().enumerate().rev() {
            if let BlockKind::Burst(burst) = &mut block.kind
                && let Some(c) = burst.call_mut(call.seq())
            {
                c.verdict = Some(verdict);
                block.rev += 1;
                return Delta::Patched(at);
            }
        }
        Delta::Quiet
    }

    /// Attach an effect to the call it was made under: the last one made,
    /// past whatever landed since (a redirect writes at the seam mid-call, so
    /// `read a · write b · read c` is one call's), until its verdict.  A
    /// call's effects all land before its verdict; one after is a worker's,
    /// replayed as it settles, and no observation names the call that spawned
    /// it.  Such an effect stands alone, as does one after a bare
    /// [`BlockKind::Tool`], which owns nothing, or with no call resident, and
    /// any observation that is not an effect.
    fn observe(&mut self, value: &FOValue) -> Delta {
        let Some(landed) = Observation::decode(value)
            .ok()
            .and_then(|obs| Landed::of(&obs.what))
        else {
            return Delta::Quiet;
        };
        let Landed::Effect(effect) = landed else {
            return self.open(BlockKind::Observation { landed });
        };
        let owner = self
            .blocks
            .iter_mut()
            .enumerate()
            .rev()
            .find_map(|(at, b)| {
                if matches!(b.kind, BlockKind::Tool { .. }) {
                    return Some(None);
                }
                let BlockKind::Burst(burst) = &mut b.kind else {
                    return None;
                };
                burst
                    .last_call_mut()
                    .map(|c| c.verdict.is_none().then_some((at, c, &mut b.rev)))
            });
        match owner.flatten() {
            Some((at, call, rev)) => {
                if call.absorb(effect) {
                    *rev += 1;
                    Delta::Observed(at)
                } else {
                    Delta::Quiet
                }
            }
            None => self.open(BlockKind::Observation {
                landed: Landed::Effect(effect),
            }),
        }
    }

    fn step_transcript(&mut self, p: &Transcript) -> Delta {
        match p {
            Transcript::UserPrompt {
                turn, text, voice, ..
            } if *voice != Voice::Harness => self.open(BlockKind::Prompt {
                text: text.clone(),
                turn: Some(*turn),
            }),
            Transcript::Steering { text, voice, .. } if *voice != Voice::Harness => {
                self.open(BlockKind::Prompt {
                    text: text.clone(),
                    turn: None,
                })
            }
            Transcript::Evicted(
                eviction @ Eviction {
                    by: EditAuthority::Harness,
                    ..
                },
            ) => self.open(BlockKind::Evicted {
                eviction: eviction.clone(),
            }),
            Transcript::Rewound { anchor } => {
                if let Some((at, keep)) = self.rewind_at(*anchor) {
                    self.blocks.truncate(at + usize::from(keep > 0));
                    if let Some(Block {
                        kind: BlockKind::Burst(burst),
                        rev,
                        ..
                    }) = self.blocks.get_mut(at)
                    {
                        burst.members.truncate(keep);
                        *rev += 1;
                    }
                }
                let _ = self.open(BlockKind::Rewound { anchor: *anchor });
                Delta::Rewound
            }
            Transcript::Cleared => {
                self.retired.extend(self.blocks.drain(..));
                self.last_input = 0;
                let _ = self.open(BlockKind::Cleared);
                Delta::Cleared
            }
            Transcript::Evicted(Eviction {
                by: EditAuthority::Model,
                ..
            })
            | Transcript::UserPrompt { .. }
            | Transcript::Steering { .. }
            | Transcript::System { .. }
            | Transcript::Import { .. }
            | Transcript::Inherited { .. }
            | Transcript::AssistantMessage { .. }
            | Transcript::ToolDispatched { .. }
            | Transcript::ToolResult(_) => Delta::Quiet,
        }
    }

    fn step_display(&mut self, seq: Seq, d: Display) -> Delta {
        match d {
            Display::Thinking { text } => self.think(text),
            Display::Answer { text } => self.say(text),
            Display::ToolCall { tool, cmd, summary } => match summary {
                Some(intent) => self.join(Member::Call(Call {
                    seq,
                    tool,
                    cmd,
                    intent,
                    verdict: None,
                    effects: Vec::new(),
                    seen: HashSet::new(),
                })),
                None => self.open(BlockKind::Tool { tool, cmd }),
            },
            Display::HarnessCall {
                verb,
                subject,
                payload,
                failed,
            } => self.open(BlockKind::HarnessCall {
                verb,
                subject,
                payload,
                failed,
            }),
            Display::Verdict { call, verdict } => self.settle(call, verdict),
            Display::SubagentDone {
                name,
                outcome,
                elapsed_ms,
            } => self.open(BlockKind::SubagentDone {
                name,
                outcome,
                elapsed_ms,
            }),
            Display::Observation { value } => self.observe(&value),
            Display::Change { change } => self.change(change),
            Display::Card { card } => self.open(BlockKind::Card { card }),
            Display::Done {
                id,
                title,
                elapsed_ms,
                outcome,
            } => self.open(BlockKind::Done {
                id,
                title,
                elapsed_ms,
                outcome,
            }),
            Display::Context { rows } => self.open(BlockKind::Context { rows }),
        }
    }

    fn step_control(&mut self, record: &Recorded<&Control>) -> Result<Delta, String> {
        if let Control::SessionStarted(started) = record.value() {
            self.model = Some(Model::new(started.selected.clone()));
        } else if let Some(model) = &mut self.model {
            model.step(record)?;
        }
        Ok(Delta::Quiet)
    }

    fn step_forensic(&mut self, f: &Forensic) -> Delta {
        match f {
            Forensic::UsageDelta { usage, .. } => {
                if let Some(input) = usage.measured_input() {
                    self.last_input = input;
                }
                self.usage += *usage;
                Delta::Quiet
            }
            Forensic::Cancelled => self.open(BlockKind::Cancelled),
            Forensic::Error { text } => self.open(BlockKind::Error { text: text.clone() }),
            // One record, two blocks: a stall wears the chrome that says the
            // exchange survived it, and draws its cause rather than the
            // truncation wrapping it.
            Forensic::ProviderError { error } => match error.stall_cause() {
                Some(cause) => self.open(BlockKind::Stalled {
                    error: cause.clone(),
                }),
                None => self.open(BlockKind::ProviderError {
                    error: error.clone(),
                }),
            },
            Forensic::EngineDisconnected { cause } => self.open(BlockKind::SystemNote {
                text: format!("the ral engine was lost ({}): {cause}", cause.code()),
            }),
            Forensic::EngineReplacing { cause } => self.open(BlockKind::SystemNote {
                text: format!(
                    "the ral engine was lost ({}): {cause} — replacing",
                    cause.code()
                ),
            }),
            Forensic::TeardownFailed { failure } => self.open(BlockKind::Error {
                text: failure.clone(),
            }),
            Forensic::SystemNote { text } => {
                self.open(BlockKind::SystemNote { text: text.clone() })
            }
            Forensic::TurnStarted { turn, .. } => self.join(Member::Turn(*turn)),
            // Drawn by nothing: a harness result is already said by its act
            // row, and a nudge is the agent steering itself.
            Forensic::Nudge { .. }
            | Forensic::HarnessResult { .. }
            | Forensic::Pin { .. }
            | Forensic::Reap { .. }
            | Forensic::Prune { .. }
            | Forensic::Unpin { .. }
            | Forensic::SessionEnded
            | Forensic::SessionClosed
            | Forensic::Retried { .. } => Delta::Quiet,
        }
    }
}

impl<S> Blocks<S> {
    pub fn new() -> Self {
        Self {
            blocks: VecDeque::new(),
            retired: Vec::new(),
            usage: Usage::default(),
            last_input: 0,
            model: None,
            seen: None,
        }
    }

    /// The prompts resident in the window that opened a turn, oldest first,
    /// each with the turn it opened — what `/rewind` offers.
    pub fn prompts(&self) -> impl Iterator<Item = (u64, &str)> {
        self.blocks.iter().filter_map(|b| {
            let BlockKind::Prompt {
                text,
                turn: Some(turn),
            } = &b.kind
            else {
                return None;
            };
            Some((*turn, text.as_str()))
        })
    }

    /// The index of the block `/rewind anchor` cuts in.  The one cut rule,
    /// so a preview of the cut and the cut agree.
    pub fn rewind_point(&self, anchor: u64) -> Option<usize> {
        self.rewind_at(anchor).map(|(at, _)| at)
    }

    /// Where `/rewind anchor` cuts: at the first turn at or past the anchor —
    /// a prompt opening one, or a request's breadcrumb, alone or inside a
    /// burst — as the block it lands in and how many of that block's members
    /// survive.  Only a burst keeps any.
    fn rewind_at(&self, anchor: u64) -> Option<(usize, usize)> {
        self.blocks.iter().enumerate().find_map(|(at, b)| {
            if let BlockKind::Burst(burst) = &b.kind {
                return burst
                    .members
                    .iter()
                    .position(|m| matches!(m, Member::Turn(t) if *t >= anchor))
                    .map(|keep| (at, keep));
            }
            matches!(
                b.kind,
                BlockKind::Prompt { turn: Some(t), .. } | BlockKind::Turn { id: t } if t >= anchor
            )
            .then_some((at, 0))
        })
    }
}

/// The view fold as a [`super::Fold`], to replay a log through.
#[cfg(test)]
pub struct View;

#[cfg(test)]
impl super::Fold for View {
    type Memo = Blocks;

    fn step(memo: &mut Blocks, record: Recorded<Record>) -> Result<(), Refusal> {
        let _ = memo.try_step(&record)?;
        Ok(())
    }
}

impl Eviction {
    /// The line an eviction leaves in scrollback, `tui` and `headless` alike.
    #[must_use]
    pub fn evicted_line(&self) -> String {
        format!("[{} left the context ({})]", self.span, self.by.name())
    }
}

/// A `/context` survey's rows as one [`Mark::Fields`] matrix under a
/// "context" header: the one rendering `tui`, `headless` and synod all draw from.
///
/// The survey is one row per item, a turn or an eviction; the card groups them
/// at draw time into a prompt and the turns answering it, since two hundred
/// tool turns under one prompt are one thing the human is reading about. The
/// newest turn is not flagged as un-evictable: no eviction can name it, so
/// flagging it would say nothing.
pub fn context_rows_card(rows: &[SpanRow]) -> Card {
    let fields = context_groups(rows)
        .into_iter()
        .map(|group| {
            let reach = group
                .reach
                .map_or_else(String::new, |reach| format!("{reach} · "));
            Field {
                label: group.head.to_string(),
                value: FieldVal::Inline(vec![
                    Span::plain(group.label),
                    Span::new(Ink::Muted, format!("  {reach}{} KB", group.bytes / 1024)),
                ]),
            }
        })
        .collect();
    let mut marks = vec![Mark::Text {
        spans: vec![Span::new(Ink::Strong, "context")],
    }];
    marks.push(Mark::Fields { rows: fields });
    Card(marks)
}

/// One drawn group: the item it opens on, its opening line, the span of the
/// context it reaches over, and what its rows weigh together.
struct ContextGroup {
    head: super::Span,
    label: String,
    /// `None` for a lone eviction, whose head already names all it reaches.
    reach: Option<super::Span>,
    bytes: usize,
}

/// The survey's items grouped as a prompt and the turns answering it: a group
/// opens at every user-role row, so an eviction opens its own, labelled by its
/// note. The label is the opening line of whichever row opens the group.
fn context_groups(rows: &[SpanRow]) -> Vec<ContextGroup> {
    let mut drawn: Vec<(&SpanRow, super::Span, usize)> = Vec::new();
    for row in rows {
        match drawn.last_mut() {
            Some((_, reach, bytes)) if !matches!(row.role, Role::User) => {
                *reach = reach.hull(row.span);
                *bytes += row.bytes;
            }
            _ => drawn.push((row, row.span, row.bytes)),
        }
    }
    drawn
        .into_iter()
        .map(|(first, reach, bytes)| ContextGroup {
            head: first.span,
            label: first.label.clone(),
            reach: (first.kind != ItemKind::Eviction || reach != first.span).then_some(reach),
            bytes,
        })
        .collect()
}

#[cfg(test)]
mod tests;
