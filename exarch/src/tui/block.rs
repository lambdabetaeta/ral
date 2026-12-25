//! The reader's atom.
//!
//! A session's scrollback is the view fold's own blocks, each carrying a
//! [`Face`] in its slot: what this frontend derived for it as it landed, its
//! [`Detail`] dials, and the visual rows it last rendered.  The fold decides
//! what a block is and how long it lives; a face only draws it.  Two kinds of
//! block carry a dial: a burst — deliberation and the work it ordered —
//! carries one per part, and an act or a diff card carries the one.  Prose is
//! product to read rather than process to reduce, and chrome is already a line
//! or two, so both render whole.
//!
//! A face memoises the rows it last produced, keyed by the width, its dials
//! and the fold's revision of its block, so a dial re-renders one block and a
//! resize the screen.

use super::banner;
use super::dial::{Detail, Dial, Part};
use super::fidelity::Fidelity;
use super::group;
use super::line;
use super::md::{self, MD_INDENT};
use super::palette::{AgentSlot, QUEUED_PROMPT_BG, READ_W, SLATE, content_w};
use super::rail::{self, RailKind};
use super::row::Row;
use super::text::{self, is_blank};
use crate::card::{self, Card, Change, Landed, Span as CardSpan};
use crate::provider::ProviderError;
use crate::record::fault::Readout;
use crate::record::{BlockId, BlockKind, Burst, INVALID_INPUT, Status};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use std::borrow::Cow;
use std::collections::HashMap;
use std::time::Duration;

/// Chrome as data: every builder renders itself fresh at the width its block
/// is shown at, rather than laying out once against a fixed budget the mirror
/// then wraps a second time.
#[derive(Clone)]
pub(super) enum Chrome {
    Turn,
    /// The human's turn, tinted [`super::palette::PROMPT_INK`] and ruled
    /// full-width by [`lay_rows`].  No band — background is the machine's.
    Prompt(String),
    /// A meta-notice — a model switch, an export, a stall: an annotation
    /// rather than a navigable block.
    Note(String),
    StopReason(String),
    Error(String),
    ProviderError(ProviderError),
    Stalled(ProviderError),
    /// The turn the human stopped: it wears the `╳` an error does — the work
    /// broke off either way — but stays a separate shape so the matrix's
    /// failure cell keeps reporting failures only.
    Cancelled,
    /// An agent's completion; wears the `↘` even on failure, which reads in
    /// the header.
    Subagent {
        name: String,
        outcome: Status<()>,
        elapsed: Duration,
    },
    /// A settled worker's block: the `` `done `` it flushes at completion. It wears the `↘` of [`RailKind::Subagent`]: background
    /// work landing in root's scrollback turns after the run that spawned it is
    /// the same event as an agent's answer arriving, whatever produced it.
    Settled(Vec<CardSpan>),
    /// A worker's birth. It wears the `↗` of [`RailKind::FleetAct`],
    /// the act that made it: work leaving the run, to which [`Self::Settled`]
    /// is the `↘` of its return.
    Spawned(Vec<CardSpan>),
    /// The startup wordmark over the session card, one picture.
    Opening(Card),
    Legend,
    /// A card of the window's own, framed at the block's width.
    Framed(Card),
}

impl Chrome {
    /// Lay this chrome out at `width`, the content measure of its block.  Free
    /// text wraps here; the field-row and card builders take the width
    /// themselves.
    fn render(&self, width: u16) -> Vec<Line<'static>> {
        let lines = match self {
            Self::ProviderError(e) => return line::render_readout(Readout::fatal(e), width),
            Self::Stalled(e) => return line::render_readout(Readout::stall(e), width),
            Self::Opening(card) => return banner::opening(card, width),
            Self::Framed(card) => {
                return line::render_card_framed(card, line::CARD_INDENT, width, Detail::Full);
            }
            Self::Turn => line::turn(),
            Self::Prompt(s) => line::user_prompt(s),
            Self::Note(s) => line::note(s),
            Self::StopReason(raw) => line::stop_reason(raw),
            Self::Error(msg) => line::error(msg),
            Self::Cancelled => line::note("cancelled"),
            Self::Subagent {
                name,
                outcome,
                elapsed,
            } => line::subagent_header(name, outcome, *elapsed),
            Self::Settled(spans) | Self::Spawned(spans) => line::render_text(spans),
            Self::Legend => banner::legend_panel(width),
        };
        lines
            .iter()
            .flat_map(|line| text::wrap_line(line, width.into()))
            .collect()
    }

    fn rail(&self) -> Option<RailKind> {
        match self {
            Self::Turn => Some(RailKind::Turn),
            Self::Settled(_) | Self::Subagent { .. } => Some(RailKind::Subagent),
            Self::Spawned(_) => Some(RailKind::FleetAct),
            Self::Error(_) | Self::ProviderError(_) | Self::Stalled(_) | Self::Cancelled => {
                Some(RailKind::Error)
            }
            Self::Note(_) | Self::StopReason(_) | Self::Legend | Self::Framed(_) => {
                Some(RailKind::Note)
            }
            Self::Opening(_) => None,
            Self::Prompt(_) => Some(RailKind::Prompt),
        }
    }
}

/// What this frontend wrote beside a fold block as it landed: what the record
/// cannot carry, because it is read off the stream around the block.
#[derive(Default)]
pub(super) enum Gloss {
    #[default]
    Bare,
    /// `continues` is true when the previous rendering block is prose too:
    /// this paragraph then keeps the margin and drops the `·`, so one response
    /// wears one rail mark.
    Prose { fidelity: Fidelity, continues: bool },
    /// The mass of the prose the deliberation became — the grain's
    /// denominator, recorded after the burst it weighs — and each call's
    /// context floor as it was made.
    Burst {
        answer_chars: u32,
        floors: HashMap<BlockId, u8>,
    },
    /// An aside's whole content.
    Chrome(Chrome),
}

/// What a block draws as: its kind read through its gloss.
enum Shape<'a> {
    Prose {
        src: &'a str,
        fidelity: Fidelity,
        continues: bool,
    },
    Burst {
        burst: &'a Burst,
        answer_chars: u32,
        floors: Option<&'a HashMap<BlockId, u8>>,
    },
    /// A harness act, one [`EnquiryAction`](crate::record::EnquiryAction)'s verb.
    /// It changes the world outside the turn, so it is no
    /// observation: never folded into a run, and carrying no magnitude.
    Act {
        verb: &'a str,
        subject: Option<&'a str>,
        payload: &'a str,
        failed: bool,
    },
    Changes(&'a [Change]),
    /// A render document re-rendered from data at every width; dialable
    /// exactly when it holds a `diff` mark.  A surfaced card is framed, unless
    /// it is one line of text; a lone effect is not.
    Card {
        card: Cow<'a, Card>,
        framed: bool,
    },
    /// A summary-less tool call, inert under the shut triangle.
    Tool(&'a str),
    Chrome(Cow<'a, Chrome>),
    /// A call whose input did not parse: present, and drawn as nothing.
    Nothing,
}

impl<'a> Shape<'a> {
    fn of(kind: &'a BlockKind, gloss: &'a Gloss) -> Self {
        use BlockKind as K;
        let chrome = |c: Chrome| Shape::Chrome(Cow::Owned(c));
        let note = |text: String| chrome(Chrome::Note(text));
        match kind {
            K::Burst(burst) => {
                let (answer_chars, floors) = match gloss {
                    Gloss::Burst {
                        answer_chars,
                        floors,
                    } => (*answer_chars, Some(floors)),
                    _ => (0, None),
                };
                Self::Burst {
                    burst,
                    answer_chars,
                    floors,
                }
            }
            K::Answer { text } => {
                let (fidelity, continues) = match gloss {
                    Gloss::Prose {
                        fidelity,
                        continues,
                    } => (*fidelity, *continues),
                    _ => (Fidelity::default(), false),
                };
                Self::Prose {
                    src: text,
                    fidelity,
                    continues,
                }
            }
            K::Prompt { text, .. } => chrome(Chrome::Prompt(text.clone())),
            K::Tool { cmd, .. } if cmd == INVALID_INPUT => Self::Nothing,
            K::Tool { cmd, .. } => Self::Tool(cmd),
            K::HarnessCall {
                verb,
                subject,
                payload,
                failed,
            } => Self::Act {
                verb,
                subject: subject.as_deref(),
                payload,
                failed: *failed,
            },
            K::SubagentDone {
                name,
                outcome,
                elapsed_ms,
            } => chrome(Chrome::Subagent {
                name: name.clone(),
                outcome: outcome.clone(),
                elapsed: Duration::from_millis(*elapsed_ms),
            }),
            // An effect no call owns reads as an unframed line, a denial as a
            // surfaced card does, a worker's birth on the rail.
            K::Observation { landed } => match landed {
                Landed::Announced(_) => chrome(Chrome::Spawned(card::observation_spans(landed))),
                Landed::Effect(_) | Landed::Surfaced(_) => Self::Card {
                    card: Cow::Owned(card::observation_card(landed)),
                    framed: matches!(landed, Landed::Surfaced(_)),
                },
            },
            K::Changes { changes, .. } => Self::Changes(changes),
            K::Card { card } => Self::Card {
                card: Cow::Borrowed(card),
                framed: true,
            },
            // Not a card: a settled block is announced, not bounded — a line
            // on the rail, exactly as a subagent's answer arrives.  The shape
            // holds however it settled: `╳` is the turn's own failure, never
            // the worker's ending.
            K::Done {
                id,
                title,
                elapsed_ms,
                outcome,
            } => chrome(Chrome::Settled(card::settled_spans(
                *id,
                title,
                elapsed_ms.map(Duration::from_millis),
                outcome,
            ))),
            K::Context { rows } => Self::Card {
                card: Cow::Owned(crate::record::context_rows_card(rows)),
                framed: true,
            },
            K::Cancelled => chrome(Chrome::Cancelled),
            K::Error { text } => chrome(Chrome::Error(text.clone())),
            K::ProviderError { error } => chrome(Chrome::ProviderError(error.clone())),
            K::Stalled { error } => chrome(Chrome::Stalled(error.clone())),
            K::SystemNote { text } => note(text.clone()),
            K::Turn { .. } => chrome(Chrome::Turn),
            K::Copied { span } => note(crate::record::copied_line(*span)),
            K::Rewound { anchor } => note(format!("[rewound to turn {anchor}]")),
            K::Cleared => note("[cleared]".to_owned()),
            K::Aside => match gloss {
                Gloss::Chrome(c) => Self::Chrome(Cow::Borrowed(c)),
                _ => Self::Nothing,
            },
        }
    }

    /// Whether this block leads its own rail mark.  A continuing paragraph
    /// keeps the margin and drops the glyph, so one response wears one `·`.
    fn leads(&self) -> bool {
        !matches!(
            self,
            Self::Prose {
                continues: true,
                ..
            }
        )
    }

    /// Changed lines for a card, source lines for prose.  The rail's value
    /// step reads it, so prose volume lightens the rail as a diff's does.
    fn magnitude(&self) -> Option<u32> {
        match self {
            Self::Prose { src, .. } => Some(u32::try_from(src.lines().count()).unwrap_or(u32::MAX)),
            Self::Changes(changes) => Some(changes.iter().map(Change::lines).sum()),
            Self::Card { card, .. } => card.magnitude(),
            _ => None,
        }
    }

    /// The rail-less body of a one-part block at `width`, graded by `at`.
    fn body(&self, width: u16, at: Detail, open: &str) -> Vec<Line<'static>> {
        match self {
            Self::Prose { src, fidelity, .. } => {
                md::render_md(&format!("{src}{open}"), width, MD_INDENT, *fidelity)
            }
            Self::Act {
                verb: "look",
                subject,
                payload,
                failed,
            } => line::look_row(subject.unwrap_or_default(), payload, *failed, width),
            // The row *is* the act, so there are only two readings: the
            // payload cut to its column, or laid out whole.
            Self::Act {
                verb,
                subject,
                payload,
                failed,
            } => line::act_row(
                verb,
                *subject,
                payload,
                // `reply` is the one act whose payload is a ral value rather
                // than a sentence, so it is the one that reads in ral's hues.
                &match (*failed, *verb) {
                    (true, _) => line::Payload::Refusal,
                    (false, "reply") => line::Payload::Value,
                    _ => line::Payload::Prose,
                },
                width,
                at >= Detail::Full,
            ),
            // Opens on the one blank an unframed card opens on.
            Self::Changes(changes) => std::iter::once(Line::default())
                .chain(super::diff::changes_body(changes, width.into(), at))
                .collect(),
            // Diffs already carry the patch rail and gutters, so they render
            // unframed.
            Self::Card { card, framed } => {
                if *framed && !card.has_diff() && !card.is_line() {
                    line::render_card_framed(card, line::CARD_INDENT, width, at)
                } else {
                    line::render_card_unframed(card, width.into(), at)
                }
            }
            Self::Tool(cmd) => line::tool_call_static(cmd, width),
            // A notice is not prose: it sits in its own gap, one blank row
            // above and below, whatever blanks its builder happened to bring.
            // The screen collapses the gap against a blank tail, so framing
            // here reads as one row between neighbours, never two.
            Self::Chrome(chrome) => {
                let body = trim_blanks(chrome.render(width), |l| text::is_blank(l));
                if body.is_empty() {
                    // The turn rule *is* a gap; there is nothing to frame.
                    vec![Line::default()]
                } else {
                    std::iter::once(Line::default())
                        .chain(body)
                        .chain(std::iter::once(Line::default()))
                        .collect()
                }
            }
            // A burst renders each of its parts in `railed`.
            Self::Burst { .. } | Self::Nothing => Vec::new(),
        }
    }

    /// The rail shape a one-part block wears, `None` for one that wears no
    /// rail.  A burst's two glyphs are set per part instead.
    fn rail_kind(&self) -> Option<RailKind> {
        match self {
            Self::Prose { .. } => Some(RailKind::Markdown),
            // A summary-less query is a tool call still, shut.
            Self::Tool(_) => Some(RailKind::ToolCall(false)),
            // The shape says when the act lands — `◷` on a clock, `↗` now —
            // or that it was refused, and holds across every rung: an act is
            // one thing disclosed.
            Self::Act { failed: true, .. } => Some(RailKind::Error),
            Self::Act { verb, .. } => Some(match *verb {
                "schedule" | "unschedule" => RailKind::TimeAct,
                _ => RailKind::FleetAct,
            }),
            // A file mutation wears `▎`, whether a run of changes or a kit's
            // diff. A framed card's frame is its own mark, and an unowned
            // effect folds into nothing, so neither wears a glyph.
            Self::Changes(_) => Some(RailKind::Patch),
            Self::Card { card, .. } => card.has_diff().then_some(RailKind::Patch),
            Self::Chrome(chrome) => chrome.rail(),
            Self::Burst { .. } | Self::Nothing => None,
        }
    }
}

/// A burst's `∴` part: the grain and bulk of the whole, and — past the
/// header rung — each stretch in turn.  `open` is the line no record covers
/// yet, drawn where its record will land: onto the last stretch when the fold
/// would grow it, else as a stretch of its own.
fn deliberation(
    burst: &Burst,
    answer_chars: u32,
    at: Detail,
    width: u16,
    open: &str,
) -> Vec<Line<'static>> {
    let stretches = || burst.thinking().chain([open]);
    let saturate = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let chars = saturate(stretches().map(|t| t.chars().count()).sum());
    let mut ls = line::thinking_header(chars, thinking_lines(burst, open), answer_chars);
    if at >= Detail::Full {
        // One deliberation, one document: the stretches are joined as
        // paragraphs, so the seam between two of them reads as a break and
        // not as a wrap.
        let mut text = burst
            .thinking()
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n\n");
        if !open.is_empty() {
            // Continuing, the newline the stretch was trimmed of is the one
            // that separates them.
            if !text.is_empty() {
                text.push_str(if burst.grows_thinking() { "\n" } else { "\n\n" });
            }
            text.push_str(open);
        }
        ls.push(Line::default());
        ls.extend(md::render_thinking(&text, width, MD_INDENT));
    }
    ls
}

/// A deliberation's bulk with `open` — the header's size bar and the rail's
/// value step.  Saturating: a count read as a magnitude may not wrap.
fn thinking_lines(burst: &Burst, open: &str) -> u32 {
    let n: usize = burst
        .thinking()
        .chain([open])
        .map(|t| t.lines().count())
        .sum();
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Rows for what the human has typed and is still waiting on — prompts and the
/// commands queued among them — in the very chrome a committed prompt wears,
/// washed to read as pending and capped to `max_rows`.
///
/// Stripped to the ink, unlike the transcript: a chrome block frames itself in
/// blank rows so it can breathe among its neighbours, and the strip has none —
/// it is a stack of pending turns, each already fenced off from the last, in a
/// band that grows downward into the reading the user is waiting on.
pub(super) fn queued_prompt_rows(messages: &[String], width: u16, max_rows: usize) -> Vec<Row> {
    if width == 0 || max_rows == 0 {
        return Vec::new();
    }

    let mut out = Vec::new();
    for message in messages {
        let prompt = Face::aside(Chrome::Prompt(message.clone()));
        let (railed, _) = prompt.railed(&BlockKind::Aside, width, AgentSlot::default(), None, "");
        let rows = trim_blanks(railed, Row::is_blank);
        let _ = lay_rows(&mut out, rows, width, true, Some(QUEUED_PROMPT_BG));
    }

    if out.len() > max_rows {
        let hidden = out.len() - (max_rows - 1);
        out.truncate(max_rows - 1);
        out.push(
            Row::bare(Line::from(Span::styled(
                format!("⋯ ({hidden} more)"),
                Style::default().fg(SLATE).add_modifier(Modifier::ITALIC),
            )))
            .wash(QUEUED_PROMPT_BG, width),
        );
    }
    out
}

/// Lay block-rendered rows onto the screen — the shared last step of the
/// transcript and the queued-prompt projection.  Every body already rendered
/// at `width`, so this only fences and washes; it no longer wraps.  With
/// `prompt` set the fence goes in above the first visible row and outside any
/// `wash`: a boundary marks the plane's edge rather than lying within it, so a
/// prompt's rule reads the same committed or queued.
pub(super) fn lay_rows(
    out: &mut Vec<Row>,
    rows: Vec<Row>,
    width: u16,
    prompt: bool,
    wash: Option<Color>,
) -> usize {
    let before = out.len();
    let mut fenced = false;
    for row in rows {
        if prompt && !fenced && !row.is_blank() {
            out.push(line::prompt_fence(width));
            fenced = true;
        }
        out.push(match wash {
            Some(bg) => row.wash(bg, width),
            None => row,
        });
    }
    out.len() - before
}

/// `rows` after a tail that is or is not blank: a block's leading blanks
/// collapse against an already-blank tail, so a turn separator before
/// leading-blank chrome reads as one gap.  The transcript's one seam rule,
/// read by the screen, by a burst's two parts, and by the export alike.
pub(super) fn seam(prev_blank: bool, rows: &[Row]) -> &[Row] {
    if !prev_blank {
        return rows;
    }
    &rows[rows.iter().take_while(|r| r.is_blank()).count()..]
}

/// A block's rendering at one width, and where its two parts divide.
struct Memo {
    width: u16,
    rows: Vec<Row>,
    /// Visual rows the `∴` part holds; the rest are the `▸` part's.  `0` for
    /// every block that has only the one part.
    thinking: usize,
    /// The dials it was built under: a dial moved is a memo stale.
    dials: [Option<Dial>; 2],
    /// The fold's revision of the block it drew: a block changed is a memo
    /// stale.
    rev: u64,
}

/// How one fold block faces the reader — the slot this frontend keeps in it.
#[derive(Default)]
pub(super) struct Face {
    gloss: Gloss,
    /// A dial per [`Part`], by `part as usize`; `None` where the kind has none.
    dials: [Option<Dial>; 2],
    memo: Option<Memo>,
}

impl Face {
    /// The face a block of `kind` lands with, its deliberation born at
    /// `thinking`.
    pub(super) fn new(kind: &BlockKind, gloss: Gloss, thinking: Detail) -> Self {
        let run = |at, floor| Some(Dial { at, floor });
        let dials = match kind {
            BlockKind::Burst(_) => [
                run(thinking, Detail::Summary),
                run(Detail::Summary, Detail::Tally),
            ],
            BlockKind::HarnessCall { .. } => [None, run(Detail::Summary, Detail::Summary)],
            BlockKind::Changes { .. } => [None, run(Detail::Summary, Detail::Tally)],
            BlockKind::Card { card } if card.has_diff() => {
                [None, run(Detail::Summary, Detail::Tally)]
            }
            _ => [None, None],
        };
        Self {
            gloss,
            dials,
            memo: None,
        }
    }

    pub(super) fn aside(chrome: Chrome) -> Self {
        Self {
            gloss: Gloss::Chrome(chrome),
            ..Self::default()
        }
    }

    /// The epistemic signal prose was stamped with — what a live tail
    /// re-renders under, so growing prose keeps the ink it commits in.  Sound
    /// (`0/0`) off the prose lane: only prose degrades its medium.
    pub(super) fn fidelity(&self) -> Fidelity {
        match &self.gloss {
            Gloss::Prose { fidelity, .. } => *fidelity,
            _ => Fidelity::default(),
        }
    }

    /// Restamp prose's epistemic signal, which its growing text and the
    /// turn's own pressure both move.
    pub(super) fn set_fidelity(&mut self, ink: Fidelity) {
        if let Gloss::Prose { fidelity, .. } = &mut self.gloss
            && *fidelity != ink
        {
            *fidelity = ink;
            self.memo = None;
        }
    }

    /// Weigh a burst's deliberation against the prose it became, reporting
    /// whether that moved it.
    pub(super) fn set_answer_chars(&mut self, chars: u32) -> bool {
        let Gloss::Burst { answer_chars, .. } = &mut self.gloss else {
            return false;
        };
        let moved = *answer_chars != chars;
        *answer_chars = chars;
        if moved {
            self.memo = None;
        }
        moved
    }

    /// Stamp `call` with the context floor it was made under, once.
    pub(super) fn stamp(&mut self, call: BlockId, floor: u8) {
        if let Gloss::Burst { floors, .. } = &mut self.gloss {
            let _ = floors.entry(call).or_insert(floor);
        }
    }

    /// `part`'s dial, `None` where the part has none — the one answer every
    /// question of disclosure reads.
    fn dial(&self, kind: &BlockKind, part: Part) -> Option<Dial> {
        let present = match (kind, part) {
            (BlockKind::Burst(b), Part::Thinking) => b.thinking().next().is_some(),
            (BlockKind::Burst(b), Part::Run) => b.calls().next().is_some(),
            _ => true,
        };
        self.dials[part as usize].filter(|_| present)
    }

    /// Whether `part` is dialable — a property of its kind, not its rung, so
    /// a click on its glyph claims the gesture even at the ceiling.
    pub(super) fn dialable(&self, kind: &BlockKind, part: Part) -> bool {
        self.dial(kind, part).is_some()
    }

    /// One click on `part`: a rung up, wrapping at the ceiling to its floor.
    pub(super) fn cycle(&mut self, kind: &BlockKind, part: Part) -> bool {
        let Some(mut dial) = self.dial(kind, part) else {
            return false;
        };
        dial.cycle();
        self.dials[part as usize] = Some(dial);
        true
    }

    /// Move this block's deliberation to the standing `/thinking` rung.
    pub(super) fn set_thinking(&mut self, at: Detail) {
        if let Some(dial) = &mut self.dials[Part::Thinking as usize] {
            dial.at = at;
        }
    }

    /// Fill the render memo at `width`, so one walk of the screen sees the
    /// whole of it.  A face whose memo already stands renders nothing again.
    pub(super) fn fill(&mut self, kind: &BlockKind, rev: u64, width: u16, agent: AgentSlot) {
        if self
            .memo
            .as_ref()
            .is_some_and(|m| m.width == width && m.dials == self.dials && m.rev == rev)
        {
            return;
        }
        self.memo = Some(self.wrapped(kind, rev, width, agent, None, ""));
    }

    /// The rows the last [`Self::fill`] left behind — empty for a block no
    /// render pass has reached yet.  Every row index the frontend hands
    /// around is measured against these.
    pub(super) fn rendered(&self) -> &[Row] {
        self.memo.as_ref().map_or(&[], |m| m.rows.as_slice())
    }

    /// This block's rows with `open` — the lane's still-uncommitted line —
    /// spliced onto the text it will join, and how many of them its `∴` part
    /// holds.  Never memoised: the line moves with every delta, and the
    /// record that completes it must change the text without changing the
    /// picture.
    pub(super) fn live(
        &self,
        kind: &BlockKind,
        width: u16,
        agent: AgentSlot,
        open: &str,
    ) -> (Vec<Row>, usize) {
        let memo = self.wrapped(kind, 0, width, agent, None, open);
        (memo.rows, memo.thinking)
    }

    /// The block as it belongs in the session log: at the readable width and
    /// forced whole, so the script, diff or prose is on the record even while
    /// reduced on screen.
    pub(super) fn log_rows(&self, kind: &BlockKind, agent: AgentSlot) -> Vec<Row> {
        self.wrapped(kind, 0, READ_W, agent, Some(Detail::Full), "")
            .rows
    }

    /// The part visual row `i` of this block belongs to — which dial a click
    /// there moves.
    pub(super) fn part_at(&self, i: usize) -> Part {
        Part::at(i, self.thinking())
    }

    /// The first visual row of `part`.
    pub(super) fn part_start(&self, part: Part) -> usize {
        part.start(self.thinking())
    }

    /// The rows of the `∴` part in the memo, `0` with none.
    fn thinking(&self) -> usize {
        self.memo.as_ref().map_or(0, |m| m.thinking)
    }

    fn wrapped(
        &self,
        kind: &BlockKind,
        rev: u64,
        width: u16,
        agent: AgentSlot,
        at: Option<Detail>,
        open: &str,
    ) -> Memo {
        let (mut head, split) = self.railed(kind, width, agent, at, open);
        let tail = head.split_off(split);
        let mut rows = Vec::new();
        let thinking = lay_rows(&mut rows, head, width, false, None);
        let prompt = matches!(
            (kind, &self.gloss),
            (BlockKind::Prompt { .. }, _) | (_, Gloss::Chrome(Chrome::Prompt(_)))
        );
        let _ = lay_rows(&mut rows, tail, width, prompt, None);
        Memo {
            width,
            rows,
            thinking,
            dials: self.dials,
            rev,
        }
    }

    /// Build each part's body in content space with its rail glyph on the
    /// part's first content row, returning the rows and where the `∴` part
    /// ends.  `at` overrides every part's own rung; `open` is the lane's
    /// still-uncommitted line.
    fn railed(
        &self,
        kind: &BlockKind,
        width: u16,
        agent: AgentSlot,
        at: Option<Detail>,
        open: &str,
    ) -> (Vec<Row>, usize) {
        let content = content_w(width);
        let shape = Shape::of(kind, &self.gloss);
        if let Shape::Burst {
            burst,
            answer_chars,
            floors,
        } = shape
        {
            let rung = |part: Part| {
                at.unwrap_or_else(|| self.dials[part as usize].map_or(Detail::Summary, |d| d.at))
            };
            let mut rows = Vec::new();
            if burst.thinking().next().is_some() || !open.is_empty() {
                let body = deliberation(burst, answer_chars, rung(Part::Thinking), content, open);
                let lines = thinking_lines(burst, open);
                let glyph = rail::span(RailKind::Thinking, agent, Some(lines));
                rows.extend(Row::rail(body, Some(glyph)));
            }
            let split = rows.len();
            let calls: Vec<_> = burst
                .calls()
                .map(|c| (c, floors.and_then(|f| f.get(&c.id()).copied()).unwrap_or(0)))
                .collect();
            if !calls.is_empty() {
                let run = rung(Part::Run);
                let body = group::body(&calls, run, content.into());
                let glyph = rail::span(
                    RailKind::ToolCall(run >= Detail::Full),
                    agent,
                    group::aggregate_magnitude(&calls),
                );
                // The two parts meet under the one seam rule, so the run's
                // leading blank never doubles the deliberation's.
                let run = Row::rail(body, Some(glyph));
                let blank = rows.last().is_some_and(Row::is_blank);
                rows.extend_from_slice(seam(blank, &run));
            }
            return (rows, split);
        }
        let rung = self.dial(kind, Part::Run).map_or(Detail::Full, |d| d.at);
        let mut lines = shape.body(content, at.unwrap_or(rung), open);
        // Prose is the one body that opens flush, so a lead answer would abut
        // the work above it; the screen folds this blank against any trailing
        // one, so the gap never doubles.
        if shape.leads()
            && matches!(shape, Shape::Prose { .. })
            && !lines.first().is_some_and(is_blank)
        {
            lines.insert(0, Line::default());
        }
        let glyph = shape
            .rail_kind()
            .filter(|_| shape.leads())
            .map(|kind| rail::span(kind, agent, shape.magnitude()));
        (Row::rail(lines, glyph), 0)
    }
}

/// Whether a block puts anything on screen.  A call whose input did not
/// parse renders nothing, and a prose run reads across it.
pub(super) fn renders(kind: &BlockKind) -> bool {
    !matches!(kind, BlockKind::Tool { cmd, .. } if cmd == INVALID_INPUT)
}

/// The session's *code* footprint — a card's changed lines and nothing
/// else.  The matrix's "lines touched" is a write footprint, not a volume.
pub(super) fn lines_changed(kind: &BlockKind) -> Option<u32> {
    match kind {
        BlockKind::Changes { changes, .. } => Some(changes.iter().map(Change::lines).sum()),
        BlockKind::Card { card } => card.magnitude(),
        _ => None,
    }
}

/// `items` without its leading and trailing blank rows.
fn trim_blanks<T>(mut items: Vec<T>, blank: impl Fn(&T) -> bool) -> Vec<T> {
    let tail = items.iter().rev().take_while(|i| blank(i)).count();
    items.truncate(items.len() - tail);
    let head = items.iter().take_while(|i| blank(i)).count();
    items.drain(..head);
    items
}

#[cfg(test)]
mod tests;
