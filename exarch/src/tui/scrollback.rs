//! Per-session collapsible scrollback.
//!
//! A [`Scrollback`] holds a [`Mirror`] of the view fold — the fold's own
//! blocks, each drawn by the [`BlockState`] in its slot — and draws it: the visual
//! rows of the screen, the viewport, and the live tail.  The whole alt-screen frame
//! is redrawn at each draw, so scrollback is ours, not the host terminal's, and
//! every tab keeps its own scroll position.
//!
//! [`Scrollback::commit`] is the sole producer of the mirror: it steps it with
//! each slice the window hands out, in order.  [`Scrollback::push_chrome`] adds
//! what is the view's own, and the unfinished answer, which no record holds yet,
//! is given to [`Scrollback::render_window`].

use super::block::{BlockState, Chrome, Drawn, RowAbove};
use super::dial::{Detail, Part};
use super::mirror::Mirror;
use super::palette::{AgentSlot, READ_W};
use super::resources::ScrollbackFigures;
use super::row::Row;
use super::select::{Cell, plain_slice};
use crate::card::Card;
use crate::provider::Usage;
use crate::record::{
    Block, BlockKind, Burst, Commit, Control, Delta, INVALID_INPUT, Member, Record, Recorded,
    Transcript,
};
use std::borrow::Cow;
use std::collections::BTreeMap;

/// How many blocks' rows are kept: well past what one screen holds.
const KEPT: usize = 256;

/// A row of the transcript: the `row`th that block `block` puts on screen.
/// Ordered as read, and not moved by what happens to other blocks.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) struct RowPos {
    pub(super) block: usize,
    pub(super) row: usize,
}

/// A block as it stands on screen: its rows after collapse, how many of them
/// its `∴` part holds, and what it leaves below it, `None` with no rows.
#[derive(Clone)]
struct BlockRows {
    rows: Vec<Row>,
    thinking: usize,
    foot: Option<RowAbove>,
}

impl BlockRows {
    fn under(above: RowAbove, drawn: Drawn) -> Self {
        let Drawn {
            mut rows,
            thinking,
            spacing,
        } = drawn;
        let foot = RowAbove::foot(spacing, &rows);
        let trimmed = rows.len() - above.collapse(spacing, &rows).len();
        rows.drain(..trimmed);
        Self {
            foot,
            thinking: thinking.saturating_sub(trimmed),
            rows,
        }
    }
}

/// A dialable part of one block, as a hover or a click names it.  Minted by
/// [`Scrollback::block_at`] alone, so no caller can invent a row-to-part
/// correspondence of its own.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Hit {
    block: usize,
    part: Part,
}

pub(super) struct Scrollback {
    /// This session's scrollback: the blocks and the fold they mirror.
    mirror: Mirror,
    /// The line of the latest slice applied.
    last: u64,
    /// The chrome a view, and each clear of it, opens under: a root's session card.
    opening: Option<Card>,
    /// For some recorded blocks, exactly what laying out the whole transcript at
    /// `width` would give them: a cache, whose loss changes nothing on screen.
    kept: BTreeMap<usize, BlockRows>,
    cap: usize,
    width: u16,
    /// The top row on screen, per-scrollback so each tab keeps its place.
    top: RowPos,
    /// How far the text has moved up, as the row that was then on top: only the
    /// reader's own hand moves it down again.
    reached: RowPos,
    /// The unfinished answer as the last render drew it, dropped by whatever
    /// changes a block.
    tail: Tail,
    /// Follow the tail.  Cleared by a scroll either way, re-armed at the bottom.
    sticky: bool,
}

pub(super) struct RenderWindow {
    pub(super) lines: Vec<Row>,
    /// The position of each row in `lines`.
    pub(super) places: Vec<RowPos>,
    /// Progress through the blocks in `0..=100`, or `None` when it all fits.
    /// The rule line shows it in place of a right-margin scrollbar.
    pub(super) scroll_pct: Option<u16>,
}

/// The blocks from `from` on that are drawn afresh: the unfinished thought and
/// prose, the first of them redrawing the burst it joins.
#[derive(Default)]
struct Tail {
    from: usize,
    blocks: Vec<BlockRows>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Update {
    Quiet,
    /// Blocks may stand where others did.
    Rewound,
    Epoch,
    Closed,
}

impl Scrollback {
    /// `thinking` is the standing rung a view is born at — owned by the caller
    /// ([`super::tabs::Tabs`]'s own), so a new view is never told twice, nor
    /// left disagreeing.
    pub(super) fn new(agent: AgentSlot, thinking: Detail, opening: Option<Card>) -> Self {
        let mut view = Self {
            mirror: Mirror::new(agent, thinking),
            last: 0,
            opening,
            kept: BTreeMap::new(),
            cap: KEPT,
            width: 0,
            top: RowPos::default(),
            reached: RowPos::default(),
            tail: Tail::default(),
            sticky: true,
        };
        if let Some(card) = view.opening.clone() {
            view.push_chrome(Chrome::Opening(card));
        }
        view
    }

    /// The line this view reaches: what a copy or an export of it rests on.
    pub(super) fn last_line(&self) -> u64 {
        self.last
    }

    pub(super) fn agent(&self) -> AgentSlot {
        self.mirror.agent
    }

    /// This session's spend — the matrix's per-agent readout.
    pub(super) fn usage(&self) -> Usage {
        self.mirror.fold.usage()
    }

    /// The focused gauge's `(last prompt size, context window)`.
    pub(super) fn gauge(&self) -> (u64, Option<u64>) {
        (
            self.mirror.fold.last_input(),
            self.mirror.fold.context_window(),
        )
    }

    /// The last `n` turns' "had a tool call" flags, oldest first, which the
    /// matrix renders `●` or `○`.  Walked back from the tail, so it costs the
    /// turns shown, not the transcript.
    pub(super) fn turns(&self, n: usize) -> Vec<bool> {
        // `true` a turn rule, `false` a call, newest first.
        let marks = self.mirror.fold.blocks().iter().rev().flat_map(|b| {
            let (lone, burst) = match b.kind() {
                BlockKind::Turn { .. } => (Some(true), None),
                BlockKind::Tool { .. } => (Some(false), None),
                BlockKind::Burst(burst) => (None, Some(burst)),
                _ => (None, None),
            };
            let members = burst.into_iter().flat_map(|b| {
                b.members().iter().rev().filter_map(|m| match m {
                    Member::Turn(_) => Some(true),
                    Member::Call(_) => Some(false),
                    Member::Thinking(_) => None,
                })
            });
            lone.into_iter().chain(members)
        });
        let mut called = false;
        let mut turns: Vec<bool> = marks
            .filter_map(|turn| {
                if turn {
                    Some(std::mem::take(&mut called))
                } else {
                    called = true;
                    None
                }
            })
            .take(n)
            .collect();
        turns.reverse();
        turns
    }

    /// Changed lines summed over this session's changes and diff cards — the
    /// matrix's size readout.  `0` for a read-only agent; prose never
    /// inflates it.
    pub(super) fn lines_touched(&self) -> u32 {
        self.mirror.touched()
    }

    /// Whether the session's last recorded block is a failure — the matrix
    /// leads a dying row with `╳` rather than `√`.  A cancelled turn is not
    /// one: the work broke off either way, but the human stopped it.
    pub(super) fn last_is_error(&self) -> bool {
        self.mirror.fold.failing()
    }

    /// The blocks a record made, without the chrome set aside among them.
    fn recorded(&self) -> impl DoubleEndedIterator<Item = &BlockKind> {
        self.mirror
            .fold
            .blocks()
            .iter()
            .map(Block::kind)
            .filter(|kind| !matches!(kind, BlockKind::Aside))
    }

    /// For the `/resources` fold: the rows and bytes are those kept, never a
    /// re-render.
    pub(super) fn probe_figures(&self) -> ScrollbackFigures {
        let rows = self.kept.values().flat_map(|laid| &laid.rows);
        ScrollbackFigures {
            blocks: self.mirror.fold.blocks().len() as u64,
            rows: rows.clone().count() as u64,
            bytes: rows.map(Row::bytes).sum::<usize>() as u64,
        }
    }

    /// Append chrome at the tail.  A chrome block is a block like any
    /// other, so it ends whatever burst the tail held.
    pub(super) fn push_chrome(&mut self, chrome: Chrome) {
        self.mirror.push_chrome(chrome);
        self.relay();
    }

    // ── interaction ──────────────────────────────────────────────────────

    /// The block and part owning the row at `at`; `None` past the recorded
    /// blocks or their rows.
    pub(super) fn block_at(&self, at: RowPos) -> Option<Hit> {
        if at.block >= self.mirror.fold.blocks().len() {
            return None;
        }
        let laid = self.laid(at.block)?;
        (at.row < laid.rows.len()).then(|| Hit {
            block: at.block,
            part: Part::at(at.row, laid.thinking),
        })
    }

    /// The first row of `hit`'s part that has text — the one carrying its rail glyph.
    pub(super) fn block_head(&self, hit: Hit) -> Option<RowPos> {
        let laid = self.laid(hit.block)?;
        let start = hit.part.start(laid.thinking);
        let text = (laid.rows.iter().skip(start)).position(|row| !row.is_blank())?;
        Some(RowPos {
            block: hit.block,
            row: start + text,
        })
    }

    /// Rendered cell width of the row at `at` — its content's extent, not the
    /// pane's, so a gesture binds tight to the text and ignores the dead margin.
    pub(super) fn row_width(&self, at: RowPos) -> Option<usize> {
        self.laid(at.block)?.rows.get(at.row).map(Row::width)
    }

    /// Whether `hit` names a dialable part — a property of its kind, not its
    /// rung, so a click on it claims the gesture even at the ceiling.
    pub(super) fn block_dialable(&self, hit: Hit) -> bool {
        self.mirror
            .fold
            .blocks()
            .get(hit.block)
            .is_some_and(|b| b.slot().dialable(b.kind(), hit.part))
    }

    /// Cycle `hit`'s part a rung on — the click-on-rail affordance.
    pub(super) fn cycle_block(&mut self, hit: Hit) -> bool {
        let cycled = self
            .mirror
            .fold
            .slot_mut(hit.block)
            .is_some_and(|(kind, state)| state.cycle(kind, hit.part));
        if cycled {
            self.mirror.touch(hit.block);
            self.relay();
        }
        cycled
    }

    /// Set the rung every burst's deliberation reads at: the bursts on screen
    /// move now, and the ones still to come are born there.
    pub(super) fn set_thinking_level(&mut self, level: Detail) {
        self.mirror.set_thinking_level(level);
        self.relay();
        self.lay_anew();
    }

    /// Let the next screen show the last rows wherever the text had moved: a
    /// resize, `/thinking`, a rewind and a clear are the reader's own hand.
    pub(super) fn lay_anew(&mut self) {
        self.reached = RowPos::default();
    }

    pub(super) fn scroll_up(&mut self, n: usize) {
        self.sticky = false;
        self.top = self.up(self.top.min(self.end()), n);
        self.reached = self.reached.min(self.top);
    }
    /// The next render follows the tail again if this reaches the bottom.
    pub(super) fn scroll_down(&mut self, n: usize) {
        self.sticky = false;
        self.top = self.down(self.top, n);
    }
    /// Scroll by `delta` rows, negative for up.
    pub(super) fn scroll_by(&mut self, delta: isize) {
        if delta < 0 {
            self.scroll_up(delta.unsigned_abs());
        } else {
            self.scroll_down(delta.unsigned_abs());
        }
    }

    // ── rewind ───────────────────────────────────────────────────────────

    /// The turn-opening prompts on screen, oldest first, with their turns.
    pub(super) fn prompts(&self) -> Vec<(u64, String)> {
        self.mirror
            .fold
            .prompts()
            .map(|(turn, text)| (turn, text.to_owned()))
            .collect()
    }

    /// Whether the row at `at` stands above all that the last frame drew of an
    /// unfinished answer.
    pub(super) fn finished(&self, at: RowPos) -> bool {
        at.block < self.tail.from
    }

    /// Plain text a drag selection copies, `lo <= hi` in reading order; the rail
    /// glyph is stripped automatically.
    pub(super) fn selection_text(&self, lo: Cell, hi: Cell) -> String {
        let mut lines = Vec::new();
        let blocks = lo.at.block..=hi.at.block;
        for (block, laid) in blocks.map_while(|b| Some((b, self.laid(b)?))) {
            for (row, line) in laid.rows.iter().enumerate() {
                let at = RowPos { block, row };
                if (lo.at..=hi.at).contains(&at) {
                    let from = if at == lo.at { lo.col } else { 0 };
                    let to = if at == hi.at { hi.col } else { u16::MAX };
                    lines.push(plain_slice(line, from, to));
                }
            }
        }
        lines.join("\n")
    }

    /// The assistant's latest reply as raw markdown — what `/copy` copies.
    /// Events, and unparsed calls, which draw nothing, are read past; anything
    /// else after the answer leaves the reply empty.
    pub(super) fn latest_reply_md(&self) -> String {
        let last = self.recorded().rev().find(|kind| {
            !matches!(kind, BlockKind::Event(_))
                && !matches!(kind, BlockKind::Tool { cmd } if cmd == INVALID_INPUT)
        });
        match last {
            Some(BlockKind::Answer { text }) => text.trim().to_owned(),
            _ => String::new(),
        }
    }

    // ── layout ───────────────────────────────────────────────────────────

    /// The blocks on screen, the tail's counted.
    fn total(&self) -> usize {
        self.tail.from + self.tail.blocks.len()
    }

    /// Past the last row.
    fn end(&self) -> RowPos {
        RowPos {
            block: self.total(),
            row: 0,
        }
    }

    /// Recorded block `block`, drawn afresh.
    fn draw(&self, block: usize) -> Drawn {
        let b = &self.mirror.fold.blocks()[block];
        b.slot()
            .draw(b.kind(), self.width, self.mirror.agent, ("", 0))
    }

    /// The boundary after the nearest preceding nonempty block.
    fn above(&self, block: usize) -> RowAbove {
        let foot = |b| {
            let drawn = || {
                let drawn = self.draw(b);
                RowAbove::foot(drawn.spacing, &drawn.rows)
            };
            self.kept.get(&b).map_or_else(drawn, |laid| laid.foot)
        };
        (0..block).rev().find_map(foot).unwrap_or(RowAbove::Other)
    }

    /// Block `block` where it need not be drawn: the tail's, or one kept.
    fn held(&self, block: usize) -> Option<&BlockRows> {
        match block.checked_sub(self.tail.from) {
            Some(i) => self.tail.blocks.get(i),
            None => self.kept.get(&block),
        }
    }

    /// Recorded block `block`, laid out afresh.
    fn lay(&self, block: usize) -> BlockRows {
        let drawn = self.draw(block);
        // Without rows it needs no look above, which in a long stretch of such
        // blocks would be a look through all of them for each.
        let above = if drawn.rows.is_empty() {
            RowAbove::Other
        } else {
            self.above(block)
        };
        BlockRows::under(above, drawn)
    }

    /// Block `block` as on screen; `None` past the last.
    fn laid(&self, block: usize) -> Option<Cow<'_, BlockRows>> {
        self.held(block)
            .map(Cow::Borrowed)
            .or_else(|| (block < self.tail.from).then(|| Cow::Owned(self.lay(block))))
    }

    /// [`Self::laid`], kept from now on.
    fn keep(&mut self, block: usize) -> Option<&BlockRows> {
        if block < self.tail.from && !self.kept.contains_key(&block) {
            let laid = self.lay(block);
            if self.kept.len() >= self.cap {
                self.kept.clear();
            }
            let _ = self.kept.insert(block, laid);
        }
        self.held(block)
    }

    /// How many rows block `block` puts on screen.
    fn height_of(&mut self, block: usize) -> usize {
        self.keep(block).map_or(0, |laid| laid.rows.len())
    }

    /// The place `n` rows before `at`, or the first.
    fn up(&mut self, mut at: RowPos, mut n: usize) -> RowPos {
        while n > at.row {
            n -= at.row;
            let Some(block) = at.block.checked_sub(1) else {
                return RowPos::default();
            };
            at = RowPos {
                block,
                row: self.height_of(block),
            };
        }
        at.row -= n;
        at
    }

    /// The place `n` rows after `at`, or past the last.
    fn down(&mut self, at: RowPos, n: usize) -> RowPos {
        let mut row = at.row.saturating_add(n);
        for block in at.block..self.total() {
            let height = self.height_of(block);
            if row < height {
                return RowPos { block, row };
            }
            row -= height;
        }
        self.end()
    }

    /// Up to `n` rows from `top` down, and where each stands.
    fn screen(&mut self, top: RowPos, n: usize) -> (Vec<Row>, Vec<RowPos>) {
        let (mut lines, mut places) = (Vec::new(), Vec::new());
        let mut skip = top.row;
        for block in top.block..self.total() {
            if lines.len() >= n {
                break;
            }
            if let Some(laid) = self.keep(block) {
                let rows = laid.rows.iter().enumerate().skip(skip);
                for (row, line) in rows.take(n - lines.len()) {
                    lines.push(line.clone());
                    places.push(RowPos { block, row });
                }
            }
            skip = 0;
        }
        (lines, places)
    }

    /// The top row of a screen at the end: the one that shows the last rows, unless
    /// the text has [`Self::reached`] higher and any of it is left.
    fn bottom(&mut self, height: usize) -> RowPos {
        let last = self.up(self.end(), height);
        let mut at = self.reached;
        if at <= last {
            return last;
        }
        let text = |row: &Row| !row.is_blank();
        // Each call draws its run anew: a screen that opened inside one opens on its head.
        if let Some(BlockKind::Burst(_)) = self.mirror.fold.blocks().get(at.block).map(Block::kind)
            && let Some(laid) = self.laid(at.block)
            && let Some(head) = laid.rows.iter().skip(laid.thinking).position(text)
        {
            at.row = at.row.min(laid.thinking + head);
        }
        let (rows, places) = self.screen(at, height);
        let left = places.first() == Some(&at) && rows.iter().any(text);
        if left { last.max(at) } else { last }
    }

    /// Unlay every block from the first the mirror has changed since.
    fn relay(&mut self) {
        let _ = self.kept.split_off(&self.mirror.take_stale());
        self.tail = Tail {
            from: self.mirror.fold.blocks().len(),
            blocks: Vec::new(),
        };
    }

    // ── rendering ────────────────────────────────────────────────────────

    fn set_width(&mut self, width: u16) {
        if width != self.width {
            // Rewrapped, the reader's line is about as far down his block.
            let was = (!self.sticky).then(|| self.height_of(self.top.block).max(1));
            self.kept.clear();
            self.width = width;
            self.lay_anew();
            if let Some(was) = was {
                self.top.row = self.top.row * self.height_of(self.top.block) / was;
            }
        }
    }

    /// The tail while an answer streams: its thought where the record will put
    /// it, in the burst at the tail or a fresh one, then its prose as a block of
    /// its own.  The landing record changes only what it alone can tell.
    fn live_tail(&self, (answer, thought): (&str, &str)) -> Tail {
        let (said, thought) = (unless_blank(answer), unless_blank(thought));
        let all = self.mirror.fold.blocks().len();
        if said.is_empty() && thought.is_empty() {
            return Tail {
                from: all,
                blocks: Vec::new(),
            };
        }
        // Prose alone redraws a burst at the tail too, for its grain.
        let joins = self.mirror.fold.takes_thinking();
        let from = all - usize::from(joins);
        let opened = (!joins && !thought.is_empty())
            .then(|| self.mirror.fresh(BlockKind::Burst(Burst::default())));
        let prose =
            (!said.is_empty()).then(|| self.mirror.fresh(BlockKind::Answer { text: said.into() }));
        let resident = joins.then(|| {
            let tail = &self.mirror.fold.blocks()[from];
            (tail.kind(), tail.slot())
        });
        let fresh = opened
            .iter()
            .chain(&prose)
            .map(|(kind, state)| (kind, state));
        let said = u32::try_from(said.chars().count()).unwrap_or(u32::MAX);
        let mut above = self.above(from);
        let blocks = (resident.into_iter().chain(fresh))
            .map(|(kind, state): (&BlockKind, &BlockState)| {
                let drawn = state.draw(kind, self.width, self.mirror.agent, (thought, said));
                let laid = BlockRows::under(above, drawn);
                above = laid.foot.unwrap_or(above);
                laid
            })
            .collect();
        Tail { from, blocks }
    }

    /// Preview the cut one row from the top, and return its block.  The
    /// reader's own place stays as it was.
    pub(super) fn render_cut_window(
        &mut self,
        width: u16,
        height: usize,
        anchor: u64,
        open: (&str, &str),
    ) -> (RenderWindow, Option<usize>) {
        self.set_width(width.min(READ_W));
        let Some(block) = self.mirror.fold.rewind_point(anchor) else {
            return (self.render_window(width, height, open), None);
        };
        self.tail = self.live_tail(open);
        let top = self.up(RowPos { block, row: 0 }, 1);
        let scroll_pct = Some(self.progress(top));
        let (lines, places) = self.screen(top, height);
        let window = RenderWindow {
            lines,
            places,
            scroll_pct,
        };
        (window, Some(block))
    }

    /// How far through the blocks `at` stands, short of the end.
    fn progress(&mut self, at: RowPos) -> u16 {
        let rows = self.height_of(at.block).max(1);
        let pct = (at.block * 100 + at.row * 100 / rows) / self.total().max(1);
        u16::try_from(pct.min(99)).unwrap_or(99)
    }

    /// The visible slice at `width` × `height`.  While `sticky`, the window stands
    /// at [`Self::bottom`]; otherwise it holds its top row, and `sticky` re-arms
    /// once it reaches the bottom.  `open` is the unfinished prose and thought
    /// of the answer in hand.
    pub(super) fn render_window(
        &mut self,
        width: u16,
        height: usize,
        open: (&str, &str),
    ) -> RenderWindow {
        self.set_width(width.min(READ_W));
        self.tail = self.live_tail(open);
        let (mut lines, mut places) = (Vec::new(), Vec::new());
        let mut pct = 100;
        if !self.sticky {
            // A block that shrank keeps the reader inside it.
            let rows = self.height_of(self.top.block).max(1);
            self.top.row = self.top.row.min(rows - 1);
            pct = self.progress(self.top);
            (lines, places) = self.screen(self.top, height + 1);
        }
        if lines.len() <= height {
            self.sticky = true;
            pct = 100;
            self.top = self.bottom(height);
            (lines, places) = self.screen(self.top, height);
        }
        lines.truncate(height);
        places.truncate(height);
        self.reached = self.top;
        let scroll_pct = (!self.sticky || self.top != RowPos::default()).then_some(pct);
        RenderWindow {
            lines,
            places,
            scroll_pct,
        }
    }
}

/// White space alone makes no block.
fn unless_blank(text: &str) -> &str {
    if text.trim().is_empty() { "" } else { text }
}

// ── the sole producer ───────────────────────────────────────────────────────

impl Scrollback {
    pub(super) fn commit(&mut self, commit: &Commit) -> Update {
        let mut update = Update::Quiet;
        for rec in commit.records() {
            self.absorb(rec);
            match rec.value() {
                Record::Transcript(Transcript::Rewound { .. }) => {
                    update = update.max(Update::Rewound);
                }
                Record::Control(Control::Cleared | Control::Rebound) => {
                    update = update.max(Update::Epoch);
                }
                Record::Control(Control::SessionClosed) => update = Update::Closed,
                _ => {}
            }
        }
        self.last = commit.number();
        update
    }

    /// Step the mirror — and, on a clear, follow the tail again, under the
    /// opening.
    fn absorb(&mut self, rec: &Recorded<Record>) {
        let (delta, _) = self.mirror.step(rec);
        self.relay();
        if matches!(delta, Delta::Cleared | Delta::Rewound) {
            self.lay_anew();
        }
        if delta == Delta::Cleared {
            self.sticky = true;
            if let Some(card) = self.opening.clone() {
                self.push_chrome(Chrome::Opening(card));
            }
        }
    }
}

#[cfg(test)]
mod tests;
