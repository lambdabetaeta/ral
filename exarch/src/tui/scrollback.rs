//! Per-session collapsible scrollback.
//!
//! A [`Scrollback`] holds a [`Mirror`] of the view fold — the fold's own
//! blocks, each drawn by the [`Face`](super::block::Face) in its slot — and draws it: the visual
//! rows of the screen, the viewport, and the live tail.  The whole alt-screen frame
//! is redrawn each tick, so scrollback is ours, not the host terminal's, and
//! every tab keeps its own scroll position.
//!
//! [`Scrollback::commit`] is the sole producer: it steps the mirror and acts on
//! what the step reports, and `App::transient` draws whatever is live-only —
//! [`Scrollback::push_chrome`], for chrome, and [`Scrollback::push_token`]
//! and [`Scrollback::push_thinking`], which carry the open lines the live tail
//! draws.
//!
//! The mirror is a cursor over one log, and the channel only its fast path:
//! what the channel cannot vouch for — the log as it stood at birth, a gap —
//! it reads from the log itself ([`Scrollback::catch_up`]), and a commit heard
//! twice folds once.

use super::block::{Chrome, seam};
use super::dial::{Detail, Part};
use super::mirror::Mirror;
use super::palette::{AgentSlot, READ_W};
use super::row::Row;
use super::select::{Cell, plain_slice};
use crate::card::Card;
use crate::port::Reader;
use crate::provider::Usage;
use crate::record::{
    self, Block, BlockKind, Commit, Control, Cursor, Delta, JobId, Member, Record, Recorded,
};
use std::collections::VecDeque;

/// Carry a lane's open line across one delta: the text after the last newline
/// is exactly what no record holds yet, since the worker cuts its records at
/// that same newline.  Committed text and open line are complementary by that
/// one rule, so neither side has anything to count.
fn carry(open: &mut String, delta: &str) {
    match delta.rfind('\n') {
        Some(nl) => {
            open.clear();
            open.push_str(&delta[nl + 1..]);
        }
        None => open.push_str(delta),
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
    /// The answer's open line: assistant text past the last newline, which is
    /// past the last [`Display::Answer`](crate::record::Display::Answer)
    /// record the worker has cut.  It is drawn inside the block it will join
    /// ([`Self::live_tail`]).
    answer: String,
    /// The thinking lane's open line — `answer`'s twin on the `∴` lane, drawn
    /// by [`Self::live_tail`] and grown by [`Self::push_thinking`].
    thinking_line: String,
    /// The log this mirrors, read back whenever the channel cannot vouch for
    /// the next record.
    log: Reader,
    /// Physical position and last slice applied are different across sibling lines.
    cursor: Cursor,
    last_agent: u64,
    synced: u64,
    job: Option<JobId>,
    /// The chrome a clear, and the first read, open under: a root's session card.
    opening: Option<Card>,
    /// Top visible absolute row, per-scrollback so each tab keeps its place.
    offset: usize,
    /// The screen as laid out at `laid_width`: for each of the fold's first
    /// `laid.len()` blocks, the absolute row its rows end at and whether the
    /// last of them is blank.  A block stays laid until it, or one before it,
    /// changes ([`Self::relay`]), so a frame lays out only what changed.
    laid: VecDeque<(usize, bool)>,
    laid_width: u16,
    /// Blocks retired from the head since this mirror began; every block
    /// index the API hands out counts from the mirror's origin, not from the
    /// fold's head.
    head: usize,
    /// The absolute row the head block's rows start at, and whether the row
    /// above it was blank: what retired blocks leave behind.
    head_rows: usize,
    head_blank: bool,
    /// The open line's rows as the last render drew them, which every row
    /// lookup reads ahead of the laid block they redraw.
    tail: Tail,
    /// Follow the tail.  Cleared by a scroll either way, re-armed at the bottom.
    sticky: bool,
}

/// A window's place in the buffer, saved and restored around a preview.
#[derive(Clone, Copy)]
pub(super) struct Viewport {
    offset: usize,
    sticky: bool,
}

pub(super) struct RenderWindow {
    pub(super) lines: Vec<Row>,
    pub(super) offset: usize,
    /// Progress through the buffer in `0..=100`, or `None` when it all fits.
    /// The rule line shows it in place of a right-margin scrollbar.
    pub(super) scroll_pct: Option<u16>,
}

/// The open line's rows, from absolute row `from`, beneath the blocks drawn
/// whole.  `redraws` names the resident block they redraw with the line
/// spliced in, counted from the mirror's origin, and how many of them its `∴`
/// part holds; a line whose block is yet to open redraws none.
#[derive(Default)]
struct Tail {
    from: usize,
    live: Vec<Row>,
    redraws: Option<(usize, usize)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Update {
    Quiet,
    Epoch,
    Closed,
}

impl Scrollback {
    /// `thinking` is the standing rung a view is born at — owned by the caller
    /// ([`super::tabs::Tabs`]'s own), so a new view is never told twice, nor
    /// left disagreeing.  The mirror holds nothing until it reads `log`.
    pub(super) fn new(
        agent: AgentSlot,
        thinking: Detail,
        log: Reader,
        opening: Option<Card>,
    ) -> Self {
        let mut view = Self {
            mirror: Mirror::new(agent, thinking),
            answer: String::new(),
            thinking_line: String::new(),
            log,
            cursor: Cursor::start(),
            last_agent: 0,
            synced: 0,
            job: None,
            opening,
            offset: 0,
            laid: VecDeque::new(),
            laid_width: 0,
            head: 0,
            head_rows: 0,
            head_blank: false,
            tail: Tail::default(),
            sticky: true,
        };
        if let Some(card) = view.opening.clone() {
            view.push_chrome(Chrome::Opening(card));
        }
        view
    }

    /// Mirror history up to its physical cutoff, including sibling-only tails.
    pub(super) fn recall(&mut self, bytes: u64) {
        self.read_log(None, bytes);
    }

    /// Catch up only to the attachment or triggering slice.
    pub(super) fn catch_up(&mut self, until: Cursor) -> Update {
        self.read_log(Some(until.commit), until.end)
    }

    fn read_log(&mut self, until: Option<u64>, end: u64) -> Update {
        if self.cursor.end >= end {
            return Update::Quiet;
        }
        let mut update = Update::Quiet;
        let read = self
            .log
            .since(Some(self.cursor), self.last_agent, until)
            .and_then(|(_, mut lines)| {
                while self.cursor.end < end {
                    let (cursor, slice) = lines.next().ok_or_else(|| {
                        std::io::Error::other("the record ended before the view's cutoff")
                    })??;
                    if cursor.end > end {
                        return Err(std::io::Error::other(
                            "the view's cutoff is not a record line boundary",
                        ));
                    }
                    if let Some(commit) = slice {
                        update = update.max(self.try_step(&commit).map_err(std::io::Error::other)?);
                    }
                    self.cursor = cursor;
                }
                Ok(())
            });
        if let Err(e) = read {
            self.push_chrome(Chrome::Error(format!(
                "record.jsonl did not read back: {e}; this view may be missing some of it"
            )));
        }
        update
    }

    pub(super) fn synced(&mut self, through: u64) {
        self.synced = self.synced.max(through);
    }

    pub(super) fn last_agent(&self) -> u64 {
        self.last_agent
    }

    pub(super) fn job(&self) -> Option<JobId> {
        self.job
    }

    pub(super) fn copy_ready(&self) -> bool {
        self.answer.is_empty() && self.thinking_line.is_empty() && self.last_agent <= self.synced
    }

    pub(super) fn reader(&self) -> &Reader {
        &self.log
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
    /// turns shown, not the window.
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
        self.recorded().next_back().is_some_and(|kind| {
            matches!(
                kind,
                BlockKind::Error { .. }
                    | BlockKind::ProviderError { .. }
                    | BlockKind::Stalled { .. }
            )
        })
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

    /// `(blocks, rows, bytes)` for the `/resources` fold, read off the render
    /// memos as of the last paint — a read of display state, never a
    /// re-render.
    pub(super) fn probe_figures(&self) -> (u64, u64, u64) {
        let rows = self.before(self.laid.len()).0 - self.head_rows;
        let bytes: usize = self
            .rows_from(self.head_rows, self.laid.len())
            .map(Row::bytes)
            .sum();
        (
            self.mirror.fold.blocks().len() as u64,
            rows as u64,
            bytes as u64,
        )
    }

    /// Append chrome at the tail.  A chrome block is a block like any
    /// other, so it ends whatever burst the tail held.
    pub(super) fn push_chrome(&mut self, chrome: Chrome) {
        let gone = self.mirror.push_chrome(chrome);
        self.retire(gone.len());
        self.relay();
    }

    /// Stream a live thinking delta into [`Self::thinking_line`] — the open
    /// line [`Self::live_tail`] draws, which the delta's own newline retires
    /// as the worker's record of that line lands.
    pub(super) fn push_thinking(&mut self, text: &str) {
        carry(&mut self.thinking_line, text);
    }

    // ── interaction ──────────────────────────────────────────────────────

    /// The block and part owning absolute row `row` — valid only against the
    /// most recent [`Self::render_window`].
    pub(super) fn block_at(&self, row: usize) -> Option<Hit> {
        if let Some(at) = self.live_at(row) {
            let (block, thinking) = self.tail.redraws?;
            return Some(Hit {
                block,
                part: Part::at(at, thinking),
            });
        }
        let (block, at) = self.drawn(row)?;
        let face = self.mirror.fold.blocks()[block].slot();
        let trimmed = face.rendered().len() - self.seg(block).len();
        Some(Hit {
            block: self.head + block,
            part: face.part_at(at + trimmed),
        })
    }

    /// The first absolute row of `hit`'s part — the one carrying its rail glyph.
    pub(super) fn block_head(&self, hit: Hit) -> Option<usize> {
        if let Some((block, thinking)) = self.tail.redraws
            && block == hit.block
        {
            let start = hit.part.start(thinking);
            return (start < self.tail.live.len()).then_some(self.tail.from + start);
        }
        let block = hit.block.checked_sub(self.head)?;
        if block >= self.laid.len() {
            return None;
        }
        let face = self.mirror.fold.blocks()[block].slot();
        let rows = self.seg(block).len();
        let trimmed = face.rendered().len() - rows;
        let start = face.part_start(hit.part).saturating_sub(trimmed);
        (start < rows).then(|| self.before(block).0 + start)
    }

    /// Rendered cell width of absolute row `row` — its content's extent, not the
    /// pane's, so a gesture binds tight to the text and ignores the dead margin.
    pub(super) fn row_width(&self, row: usize) -> Option<usize> {
        self.row(row).map(Row::width)
    }

    /// Whether `hit` names a dialable part — a property of its kind, not its
    /// rung, so a click on it claims the gesture even at the ceiling.
    pub(super) fn block_dialable(&self, hit: Hit) -> bool {
        hit.block
            .checked_sub(self.head)
            .and_then(|i| self.mirror.fold.blocks().get(i))
            .is_some_and(|b| b.slot().dialable(b.kind(), hit.part))
    }

    /// Cycle `hit`'s part a rung on — the click-on-rail affordance.
    pub(super) fn cycle_block(&mut self, hit: Hit) -> bool {
        let Some(block) = hit.block.checked_sub(self.head) else {
            return false;
        };
        let cycled = self
            .mirror
            .fold
            .slot_mut(block)
            .is_some_and(|(kind, face)| face.cycle(kind, hit.part));
        if cycled {
            self.mirror.touch(block);
            self.relay();
        }
        cycled
    }

    /// Set the rung every burst's deliberation reads at: the bursts on screen
    /// move now, and the ones still to come are born there.
    pub(super) fn set_thinking_level(&mut self, level: Detail) {
        self.mirror.set_thinking_level(level);
        self.relay();
    }

    pub(super) fn scroll_up(&mut self, n: usize) {
        self.sticky = false;
        self.offset = self.offset.saturating_sub(n);
    }
    pub(super) fn scroll_down(&mut self, n: usize) {
        self.sticky = false;
        self.offset = self.offset.saturating_add(n);
    }
    /// Scroll by `delta` rows, negative for up.
    pub(super) fn scroll_by(&mut self, delta: isize) {
        if delta < 0 {
            self.scroll_up(delta.unsigned_abs());
        } else {
            self.scroll_down(delta.unsigned_abs());
        }
    }

    /// Where the window stands, to put it back after a preview moved it.
    pub(super) fn viewport(&self) -> Viewport {
        Viewport {
            offset: self.offset,
            sticky: self.sticky,
        }
    }

    pub(super) fn set_viewport(&mut self, viewport: Viewport) {
        self.offset = viewport.offset;
        self.sticky = viewport.sticky;
    }

    /// Scroll so absolute row `row` is the top one; the next render clamps.
    pub(super) fn scroll_to(&mut self, row: usize) {
        self.sticky = false;
        self.offset = row;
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

    /// The first absolute row of the block `/rewind anchor` would cut in —
    /// valid against the most recent [`Self::render_window`].
    pub(super) fn cut_row(&self, anchor: u64) -> Option<usize> {
        let cut = self.mirror.fold.rewind_point(anchor)?;
        (cut < self.laid.len()).then(|| self.before(cut).0)
    }

    /// Plain text a drag selection copies, `lo <= hi` in buffer order; the rail
    /// glyph is stripped automatically.
    pub(super) fn selection_text(&self, lo: Cell, hi: Cell) -> String {
        let slice = |row: usize, a, b| self.row(row).map(|r| plain_slice(r, a, b));
        if lo.row == hi.row {
            return slice(lo.row, lo.col, hi.col).unwrap_or_default();
        }
        let interior = (lo.row + 1..hi.row)
            .filter_map(|row| self.row(row))
            .map(Row::plain);
        slice(lo.row, lo.col, u16::MAX)
            .into_iter()
            .chain(interior)
            .chain(slice(hi.row, 0, hi.col))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The assistant's latest reply as raw markdown — what `/copy` copies.
    /// The fold joins consecutive answer records, so a trailing run of answer
    /// blocks exists only across chrome set aside or an unparsed call, which
    /// draws nothing; a call, card, or prompt bounds it, and ending the turn
    /// on one leaves the reply empty.
    pub(super) fn latest_reply_md(&self) -> String {
        let mut tail: Vec<&str> = self
            .recorded()
            .rev()
            .filter(|kind| super::block::renders(kind))
            .map_while(|kind| match kind {
                BlockKind::Answer { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        tail.reverse();
        tail.concat().trim().to_owned()
    }

    // ── rendering ────────────────────────────────────────────────────────

    /// Lay out every block not yet laid at `width`: fill its memo and set its
    /// rows after the last laid block's.
    fn lay(&mut self, width: u16) {
        if width != self.laid_width {
            self.laid.clear();
            self.laid_width = width;
        }
        let agent = self.mirror.agent;
        let (mut end, mut blank) = self.before(self.laid.len());
        for (kind, rev, face) in self.mirror.fold.slots_mut(self.laid.len()) {
            face.fill(kind, rev, width, agent);
            let rows = seam(blank, face.rendered());
            end += rows.len();
            blank = rows.last().map_or(blank, Row::is_blank);
            self.laid.push_back((end, blank));
        }
    }

    /// Unlay every block from the first the mirror has changed since: its
    /// rows, and so every later block's place, are to be laid again.
    fn relay(&mut self) {
        let stale = self.mirror.take_stale();
        self.laid.truncate(stale);
    }

    /// Where laid block `block`'s rows start, and whether the row above them
    /// is blank.
    fn before(&self, block: usize) -> (usize, bool) {
        block
            .checked_sub(1)
            .and_then(|i| self.laid.get(i).copied())
            .unwrap_or((self.head_rows, self.head_blank))
    }

    /// Laid block `block`'s rows on screen: its memo, less the leading blanks
    /// the seam collapses against a blank row above.
    fn seg(&self, block: usize) -> &[Row] {
        seam(
            self.before(block).1,
            self.mirror.fold.blocks()[block].slot().rendered(),
        )
    }

    /// The laid block holding absolute row `row`, and the row's place among
    /// its rows on screen.
    fn find(&self, row: usize) -> Option<(usize, usize)> {
        let block = self.laid.partition_point(|&(end, _)| end <= row);
        let start = self.before(block).0;
        (block < self.laid.len() && row >= start).then(|| (block, row - start))
    }

    /// [`Self::find`] among the rows the last render drew from memos: those
    /// above the open line's.
    fn drawn(&self, row: usize) -> Option<(usize, usize)> {
        (row < self.tail.from).then(|| self.find(row)).flatten()
    }

    /// Absolute row `row`'s place among the open line's rows as last drawn.
    fn live_at(&self, row: usize) -> Option<usize> {
        row.checked_sub(self.tail.from)
            .filter(|&at| at < self.tail.live.len())
    }

    /// Absolute row `row` as the last render drew it.
    fn row(&self, row: usize) -> Option<&Row> {
        if let Some(at) = self.live_at(row) {
            return self.tail.live.get(at);
        }
        let (block, at) = self.drawn(row)?;
        self.seg(block).get(at)
    }

    /// The rows on screen from absolute row `from` to the end of the block
    /// before `upto`.
    fn rows_from(&self, from: usize, upto: usize) -> impl Iterator<Item = &Row> {
        let (block, skip) = self.find(from).unwrap_or((upto, 0));
        (block..upto.min(self.laid.len()))
            .flat_map(|b| self.seg(b))
            .skip(skip)
    }

    /// The tail as it reads right now: the lane's open line rendered *inside*
    /// the block that will absorb it, beneath the rows standing above it.
    ///
    /// One rendering path serves the live text and the committed text, because
    /// they are the same block — the open line is simply the part of it no
    /// record covers yet.  So the markdown context the line sits inside (an
    /// open fence, a list) is the block's own, and the record that completes
    /// the line changes the text without changing the picture.
    fn live_tail(&self, width: u16) -> Tail {
        let answering = !self.answer.is_empty();
        let open = if answering {
            &self.answer
        } else {
            &self.thinking_line
        };
        let all = self.mirror.fold.blocks().len();
        if open.is_empty() {
            return Tail {
                from: self.before(all).0,
                ..Tail::default()
            };
        }
        // The block the line continues: the one at the tail, when the line's
        // record would grow it.  The fold's own rule decides, so the record
        // never moves the picture.
        let joins = if answering {
            self.mirror.fold.takes_answer()
        } else {
            self.mirror.fold.takes_thinking()
        };
        let blocks = all - usize::from(joins);
        let (from, prev_blank) = self.before(blocks);
        let fresh = (!joins).then(|| self.mirror.fresh(answering));
        let (kind, face) = fresh.as_ref().map_or_else(
            || {
                let tail = &self.mirror.fold.blocks()[blocks];
                (tail.kind(), tail.slot())
            },
            |(kind, face)| (kind, face),
        );
        // Rendered with the newline the line is about to gain, since markdown
        // reads an unterminated last line differently from a whole one.
        let (rows, thinking) = face.live(kind, width, self.mirror.agent, &format!("{open}\n"));
        let live = seam(prev_blank, &rows).to_vec();
        let trimmed = rows.len() - live.len();
        Tail {
            from,
            live,
            redraws: joins.then(|| (self.head + blocks, thinking.saturating_sub(trimmed))),
        }
    }

    /// Preview the cut a third down the viewport, clamped at either end, and
    /// return its row.  Re-pins the offset every frame, so the wheel is inert.
    pub(super) fn render_cut_window(
        &mut self,
        width: u16,
        height: usize,
        anchor: u64,
    ) -> (RenderWindow, Option<usize>) {
        self.lay(width.min(READ_W));
        let cut = self.cut_row(anchor);
        if let Some(row) = cut {
            self.scroll_to(row.saturating_sub(height / 3));
        }
        (self.render_window(width, height), cut)
    }

    /// The visible slice at `width` × `height`.  While `sticky`, `offset` is
    /// pinned to the tail; otherwise it is clamped to `max_off` and `sticky`
    /// re-arms once it reaches the bottom.
    pub(super) fn render_window(&mut self, width: u16, height: usize) -> RenderWindow {
        let content = width.min(READ_W);
        self.lay(content);
        self.tail = self.live_tail(content);
        let above = self.tail.from - self.head_rows;
        let total = above + self.tail.live.len();
        let max_off = total.saturating_sub(height);
        let rel = if self.sticky {
            max_off
        } else {
            let rel = self.offset.saturating_sub(self.head_rows).min(max_off);
            self.sticky = rel >= max_off;
            rel
        };
        self.offset = self.head_rows + rel;
        #[allow(
            clippy::cast_possible_truncation,
            reason = "scroll percentage already clamped to 0..=100"
        )]
        let scroll_pct = (max_off > 0).then(|| (rel * 100 / max_off).min(100) as u16);
        let lines: Vec<Row> = self
            .rows_from(self.offset, self.laid.len())
            .take(self.tail.from.saturating_sub(self.offset))
            .chain(self.tail.live.iter().skip(rel.saturating_sub(above)))
            .take(height)
            .cloned()
            .collect();
        RenderWindow {
            lines,
            offset: self.offset,
            scroll_pct,
        }
    }
}

// ── the sole live producer ──────────────────────────────────────────────────

impl Scrollback {
    /// Prose ends the thinking run, on this side exactly as on the
    /// worker's: the run's tail records where the prose begins, so the
    /// line it left open is covered by then, and at most one lane is
    /// ever open at once.
    pub(super) fn push_token(&mut self, text: &str) {
        self.thinking_line.clear();
        carry(&mut self.answer, text);
    }

    /// The turn's stream is sealed: the worker has recorded every
    /// line it means to, tails included, so an open line still
    /// standing here stands for text the producer chose not to record
    /// — a cancelled deliberation, a whitespace-only tail.  Dropping it is
    /// what keeps an open line from outliving its turn.
    pub(super) fn close_lanes(&mut self) {
        self.answer.clear();
        self.thinking_line.clear();
    }

    /// A live slice does not need intervening sibling lines; a gap in its own chain does.
    pub(super) fn commit(&mut self, commit: &Commit) -> Update {
        if commit.number() <= self.last_agent {
            return Update::Quiet;
        }
        let until = Cursor {
            commit: commit.number(),
            end: commit.bytes().end,
        };
        if commit.prev() != self.last_agent {
            return self.catch_up(until);
        }
        let update = self
            .try_step(commit)
            .unwrap_or_else(|why| panic!("live scrollback refused a record: {why}"));
        self.cursor = until;
        update
    }

    fn try_step(&mut self, commit: &Commit) -> Result<Update, record::Refusal> {
        let mut update = Update::Quiet;
        for rec in commit.records() {
            self.absorb(rec)?;
            match rec.value() {
                Record::Control(Control::JobOpened) => {
                    self.job = Some(JobId::from(commit.number()));
                }
                Record::Control(Control::JobSettled { .. } | Control::SessionResumed { .. }) => {
                    self.job = None;
                }
                Record::Control(Control::Cleared | Control::Rebound) => {
                    self.job = None;
                    self.close_lanes();
                    update = update.max(Update::Epoch);
                }
                Record::Control(Control::SessionClosed) => {
                    self.job = None;
                    self.close_lanes();
                    update = Update::Closed;
                }
                _ => {}
            }
        }
        self.last_agent = commit.number();
        Ok(update)
    }

    /// Step the mirror and account for what left it — and, on a clear, the
    /// open lines and scroll state, under the opening again.
    fn absorb(&mut self, rec: &Recorded<Record>) -> Result<(), record::Refusal> {
        let (delta, gone) = self.mirror.try_step(rec)?;
        self.retire(gone.len());
        self.relay();
        if delta == Delta::Cleared {
            self.close_lanes();
            self.sticky = true;
            if let Some(card) = self.opening.clone() {
                self.push_chrome(Chrome::Opening(card));
            }
        }
        Ok(())
    }

    /// Count `gone` blocks, which just left the fold's head, into the indices
    /// every row and block is measured from.  The screen keeps its seams as
    /// laid: the new head's rows stand where they stood.
    fn retire(&mut self, gone: usize) {
        let laid = gone.min(self.laid.len());
        if let Some(&(end, blank)) = laid.checked_sub(1).and_then(|i| self.laid.get(i)) {
            self.head_rows = end;
            self.head_blank = blank;
        }
        self.laid.drain(..laid);
        self.head += gone;
    }
}

#[cfg(test)]
mod tests;
