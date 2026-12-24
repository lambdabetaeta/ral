//! Where the recorded context divides: a row to each prompt with all that
//! followed it, few enough to be read however long the run.

use super::tree::{Node, WIDEST};
use super::{Context, Kind, Span, opening_line};

/// The rows that small neighbours are merged towards.
const ROWS: u64 = 20;
/// The parts shared out under the rows of more than [`WIDEST`] things.
const PARTS: u64 = 40;
/// Under this many tokens a stretch is hardly worth a gist of its own.
const WORTH: u64 = 1000;

pub(crate) struct Outline {
    pub(crate) rows: Vec<OutlineRow>,
    /// The first row of the newest part that fits into the aim.
    pub(crate) whole_from: Option<usize>,
    pub(crate) in_hand: Option<u64>,
}

pub(crate) struct OutlineRow {
    pub(crate) span: Span,
    pub(crate) tokens: u64,
    /// The opening line of its first turn, or of its gist.
    pub(crate) opening: String,
    pub(crate) gist: bool,
    /// Whether it divides the row above.
    pub(crate) part: bool,
}

/// An outermost node, weighed as a fold would leave it.
struct Item {
    span: Span,
    tokens: u64,
    opening: String,
    gist: bool,
    prompt: bool,
}

fn row(items: &[Item], part: bool) -> OutlineRow {
    let (first, last) = (&items[0], &items[items.len() - 1]);
    OutlineRow {
        span: first.span.hull(last.span),
        tokens: items.iter().map(|item| item.tokens).sum(),
        opening: first.opening.clone(),
        gist: first.gist && items.len() == 1,
        part,
    }
}

/// The lengths of the runs `items` make: a prompt and what followed it, or a
/// gist, and small neighbours together until they weigh `share`.
fn runs(items: &[Item], share: u64) -> Vec<usize> {
    let mut runs = Vec::new();
    let (mut len, mut tokens) = (0, 0);
    for group in items.chunk_by(|before, next| !(before.gist || next.gist || next.prompt)) {
        let weight: u64 = group.iter().map(|item| item.tokens).sum();
        // A heavy group keeps its own row and opening line.
        if len > 0 && weight >= share {
            runs.push(len);
            (len, tokens) = (0, 0);
        }
        (len, tokens) = (len + group.len(), tokens + weight);
        if tokens >= share {
            runs.push(len);
            (len, tokens) = (0, 0);
        }
    }
    runs.extend((len > 0).then_some(len));
    runs
}

impl Context {
    /// The outline of what is recorded, waiting gists included. `tokens` weighs
    /// bytes, and `aim` is what the context should come down to; `working` says
    /// that the newest turn is in hand.
    pub(crate) fn outline(
        &self,
        tokens: impl Fn(usize) -> u64,
        aim: u64,
        working: bool,
    ) -> Outline {
        let mut items: Vec<_> = self
            .tree
            .outermost()
            .map(|node| {
                let (bytes, text, gist, prompt) = match node {
                    Node::Turn(turn) => {
                        let prompt = turn.kind != Kind::Own;
                        (turn.bytes, &turn.opening, false, prompt)
                    }
                    Node::Gist(_, gist) => {
                        let text = &gist.words().text;
                        (text.len(), text, true, false)
                    }
                };
                Item {
                    span: node.span(),
                    tokens: tokens(bytes),
                    opening: opening_line(text),
                    gist,
                    prompt,
                }
            })
            .collect();
        let in_hand = items.pop_if(|item| working && !item.gist);
        let total: u64 = items.iter().map(|item| item.tokens).sum();
        let mut rows = Vec::new();
        // Each undivided stretch: the row a rule above it goes before, and its weight.
        let mut leaves = Vec::new();
        let mut rest = items.as_slice();
        for len in runs(&items, (total / ROWS).max(WORTH)) {
            let (run, after) = rest.split_at(len);
            rest = after;
            let head = rows.len();
            rows.push(row(run, false));
            if len <= WIDEST {
                leaves.push((head, rows[head].tokens));
                continue;
            }
            let most = len.div_ceil(WIDEST) as u64;
            let count = (PARTS * rows[head].tokens / total.max(1)).clamp(2, most);
            let parts = run.chunks(len.div_ceil(usize::try_from(count).unwrap_or(len)));
            for (i, part) in parts.enumerate() {
                let at = if i == 0 { head } else { rows.len() };
                rows.push(row(part, true));
                leaves.push((at, rows[rows.len() - 1].tokens));
            }
        }
        let room = aim.saturating_sub(tokens(self.system.len()));
        let mut kept = in_hand.as_ref().map_or(0, |item| item.tokens);
        let whole_from = leaves
            .iter()
            .rev()
            .take_while(|&&(_, weight)| {
                kept += weight;
                kept <= room
            })
            .last()
            .map(|&(at, _)| at);
        Outline {
            rows,
            whole_from,
            in_hand: in_hand.map(|item| item.span.from()),
        }
    }
}
