//! The turns by id, and the gists over them by stretch. No two stretches cut
//! each other, so they form a tree that nothing has to hold: no turn moves,
//! and nothing recurses, however deep the gists lie.

use super::{Body, Span, Turn};
use crate::failure::{GistFault, TurnSpan};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::ops::Bound::{Excluded, Included};
use std::sync::Arc;

/// The most nodes a gist opens into.
pub(super) const WIDEST: usize = 20;

/// A gist's stretch, ordered in preorder: by `from`, the wider first.
type Key = (u64, Reverse<u64>);

fn key(stretch: Span) -> Key {
    (stretch.from(), Reverse(stretch.to()))
}

fn stretch((from, Reverse(to)): Key) -> Span {
    Span::single(from).hull(Span::single(to))
}

#[derive(Clone, Default)]
pub(super) struct Tree {
    /// Shared, since each list of gists makes a new tree over the same turns.
    turns: Arc<BTreeMap<u64, Arc<Turn>>>,
    gists: BTreeMap<Key, Gist>,
    /// The newest turn there was at the last fold.
    folded: u64,
}

#[derive(Clone)]
pub(super) struct Gist {
    /// In the order they were given, at least one. A fold keeps the last.
    said: Vec<GistText>,
    bytes: usize,
}

/// One gist of a list, as recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordedGist {
    pub span: Span,
    pub text: String,
    pub by: Author,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GistText {
    pub(super) text: String,
    pub(super) by: Author,
    /// The turn they were given in.
    given: u64,
}

/// Whose words a gist is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Author {
    Agent,
    /// Lines `exarch` copied.
    Copied,
}

/// A walk yields turns or gists.
#[derive(Clone, Copy)]
pub(super) enum Node<'a> {
    Turn(&'a Turn),
    Gist(Span, &'a Gist),
}

impl Node<'_> {
    pub(super) fn span(&self) -> Span {
        match self {
            Self::Turn(turn) => Span::single(turn.id),
            Self::Gist(span, _) => *span,
        }
    }

    pub(super) fn bytes(&self) -> usize {
        match self {
            Self::Turn(turn) => turn.bytes,
            Self::Gist(_, gist) => gist.bytes,
        }
    }
}

impl Gist {
    /// The newest words; they wait for a fold if they came after the last.
    pub(super) fn words(&self) -> &GistText {
        self.said.last().expect("a gist has words")
    }

    /// The words that the context shows, if it shows any yet.
    pub(super) fn showing(&self, folded: u64) -> Option<&GistText> {
        self.said.iter().rfind(|words| words.given <= folded)
    }
}

/// Keep where a turn's records are, and drop them.
fn release(turn: &mut Arc<Turn>) {
    if matches!(turn.body, Body::Here { .. }) {
        let turn = Arc::make_mut(turn);
        let at = turn.records().iter().map(|r| r.locus().clone()).collect();
        turn.body = Body::Gone { at };
    }
}

impl Tree {
    pub(super) fn open(&mut self, turn: Turn) {
        let _ = Arc::make_mut(&mut self.turns).insert(turn.id, Arc::new(turn));
    }

    pub(super) fn newest(&self) -> Option<&Turn> {
        self.turns.values().next_back().map(Arc::as_ref)
    }

    /// The newest turn, if it may grow: none once a gist is over it.
    pub(super) fn growable(&self) -> Option<&Turn> {
        self.newest()
            .filter(|turn| self.covering(turn.id).is_none())
    }

    pub(super) fn growable_mut(&mut self) -> Option<&mut Turn> {
        let id = self.growable()?.id;
        Arc::make_mut(&mut self.turns)
            .get_mut(&id)
            .map(Arc::make_mut)
    }

    /// The newest turn there was at the last fold.
    pub(super) fn folded(&self) -> u64 {
        self.folded
    }

    pub(super) fn waits(&self, gist: &Gist) -> bool {
        gist.words().given > self.folded
    }

    pub(super) fn any_waiting(&self) -> bool {
        self.gists.values().any(|gist| self.waits(gist))
    }

    /// The innermost gist over turn `id`.
    pub(super) fn covering(&self, id: u64) -> Option<(Span, &Gist)> {
        let mut back = self.gists.range(..=(id, Reverse(0))).rev();
        back.find(|((_, Reverse(to)), _)| id <= *to)
            .map(|(&key, gist)| (stretch(key), gist))
    }

    /// The turns of `within` from the left, each gist that is `wanted` and
    /// lies within it standing for its turns, the widest first.
    fn walk(
        &self,
        within: Span,
        wanted: impl Fn(Span, &Gist) -> bool,
    ) -> impl Iterator<Item = Node<'_>> {
        let mut next = within.from();
        std::iter::from_fn(move || {
            let (&id, turn) = self.turns.range(next..).next()?;
            if id > within.to() {
                return None;
            }
            let node = self
                .gists
                .range((id, Reverse(within.to()))..=(id, Reverse(0)))
                .map(|(&key, gist)| (stretch(key), gist))
                .find(|&(span, gist)| wanted(span, gist))
                .map_or(Node::Turn(turn), |(span, gist)| Node::Gist(span, gist));
            next = node.span().to().saturating_add(1);
            Some(node)
        })
    }

    /// Walk `of` without yielding its enclosing gist.
    fn under(&self, of: Span) -> impl Iterator<Item = Node<'_>> {
        self.walk(of, move |span, _| span != of)
    }

    /// How many nodes the gist over `of` opens into as of a fold at turn
    /// `folded`: one given since must not change what is sent.
    pub(super) fn shown_width(&self, of: Span, folded: u64) -> usize {
        self.walk(of, move |span, gist| {
            span != of && gist.showing(folded).is_some()
        })
        .count()
    }

    fn all() -> Span {
        stretch((0, Reverse(u64::MAX)))
    }

    pub(super) fn outermost(&self) -> impl Iterator<Item = Node<'_>> {
        self.walk(Self::all(), |_, _| true)
    }

    /// The nodes the context shows, in order.
    pub(super) fn shown(&self) -> impl Iterator<Item = Node<'_>> {
        self.shown_at(self.folded)
    }

    /// The nodes a fold at turn `folded` shows, no earlier than the last one.
    pub(super) fn shown_at(&self, folded: u64) -> impl Iterator<Item = Node<'_>> {
        self.walk(Self::all(), move |_, gist| gist.showing(folded).is_some())
    }

    /// Open the gist whose span is exactly `of`.
    pub(super) fn opened(&self, of: Span) -> Option<impl Iterator<Item = Node<'_>>> {
        self.gists.contains_key(&key(of)).then(|| self.under(of))
    }

    /// Turn `id`, and the innermost gist over it.
    pub(super) fn find(&self, id: u64) -> Option<(&Turn, Option<(Span, &Gist)>)> {
        self.turns.get(&id).map(|turn| (&**turn, self.covering(id)))
    }

    /// Every gist, in preorder.
    pub(super) fn gists(&self) -> impl Iterator<Item = (Span, &Gist)> {
        self.gists.iter().map(|(&key, gist)| (stretch(key), gist))
    }

    /// The innermost gist strictly over the gist at `of`.
    pub(super) fn above(&self, of: Span) -> Option<Span> {
        let mut back = self.gists.range(..key(of)).rev();
        back.find(|((_, Reverse(to)), _)| of.to() <= *to)
            .map(|(&key, _)| stretch(key))
    }

    /// Every turn, in order.
    pub(super) fn turns(&self) -> impl DoubleEndedIterator<Item = &Turn> {
        self.turns.values().map(Arc::as_ref)
    }

    /// The turns of `of`, in order.
    pub(super) fn within(&self, of: Span) -> impl Iterator<Item = &Turn> {
        self.turns
            .range(of.from()..=of.to())
            .map(|(_, turn)| &**turn)
    }

    /// Why turn `id` cannot end a stretch.
    fn unfit(&self, id: u64, writing: Option<u64>) -> Option<GistFault> {
        if !self.turns.contains_key(&id) {
            return Some(GistFault::Missing(id.into()));
        }
        (writing == Some(id)).then_some(GistFault::Writing(id.into()))
    }

    /// The tree with every stretch of `list` under its text, written in turn
    /// `given`, later than the last fold. With `fill`, a stretch that would
    /// open into too many things is no fault: copied gists go under it, and
    /// into `fill`.
    ///
    /// # Errors
    /// Every fault of the list, each once.
    pub(super) fn gisted<'a>(
        &self,
        list: impl IntoIterator<Item = &'a RecordedGist>,
        given: u64,
        writing: Option<u64>,
        mut fill: Option<&mut Vec<RecordedGist>>,
    ) -> Result<Self, Vec<GistFault>> {
        let mut list: Vec<_> = list.into_iter().collect();
        // Narrowest first: one order for a set, and each count is final.
        list.sort_by_key(|stretch| (stretch.span.width(), stretch.span.from()));
        let mut tree = self.clone();
        let mut faults = Vec::new();
        for same in list.chunk_by(|a, b| a.span == b.span) {
            let RecordedGist { span: of, text, by } = same[0];
            if same.len() > 1 {
                faults.push(GistFault::Twice((*of).into()));
            }
            let mut fit = true;
            let ends = [of.from(), of.to()].into_iter();
            for fault in ends.filter_map(|id| self.unfit(id, writing)) {
                fit = false;
                if !faults.contains(&fault) {
                    faults.push(fault);
                }
            }
            if fit {
                let (text, by) = (text.clone(), *by);
                let words = GistText { text, by, given };
                tree.put(*of, words, fill.as_deref_mut(), &mut faults);
            }
        }
        if faults.is_empty() {
            Ok(tree)
        } else {
            Err(faults)
        }
    }

    /// One gist over `of`, whose ends are turns of the tree. A wide one is put
    /// in all the same, so that wider stretches of the list are judged by it.
    fn put(
        &mut self,
        of: Span,
        words: GistText,
        fill: Option<&mut Vec<RecordedGist>>,
        faults: &mut Vec<GistFault>,
    ) {
        if let Some(gist) = self.gists.get_mut(&key(of)) {
            gist.said.push(words);
            return;
        }
        let (from, to) = (of.from(), of.to());
        // The widest gist each end falls inside, if any.
        let left = self
            .gists
            .range(..(from, Reverse(u64::MAX)))
            .find(|((_, Reverse(end)), _)| (from..to).contains(end));
        let right = self
            .gists
            .range((Excluded((from, Reverse(0))), Included((to, Reverse(0)))))
            .find(|((_, Reverse(end)), _)| to < *end);
        let before = faults.len();
        for (&key, _) in [left, right].into_iter().flatten() {
            let gist = stretch(key);
            // Trim `of` to one side of the overlapping gist.
            let short = if gist.from() > from {
                let last = self.turns.range(from..gist.from()).next_back();
                last.map(|(&id, _)| Span::single(from).hull(Span::single(id)))
            } else {
                let first = self.turns.range(gist.to() + 1..=to).next();
                first.map(|(&id, _)| Span::single(id).hull(Span::single(to)))
            };
            faults.push(GistFault::Cuts {
                stretch: of.into(),
                gist: gist.into(),
                whole: of.hull(gist).into(),
                short: short
                    .expect("an end of the stretch lies past the gist")
                    .into(),
            });
        }
        if faults.len() > before {
            return;
        }
        if let Some(fill) = fill
            && self.under(of).count() > WIDEST
        {
            let copies = self.grouped(&self.under(of).collect::<Vec<_>>(), WIDEST);
            for copy in copies {
                let (text, by, given) = (copy.text.clone(), copy.by, words.given);
                self.put(copy.span, GistText { text, by, given }, None, faults);
                fill.push(copy);
            }
        }
        let under: Vec<_> = self.under(of).collect();
        let count = under.len();
        if count > WIDEST {
            let parts = under
                .chunks(count.div_ceil(count.div_ceil(WIDEST)))
                .map(|part| TurnSpan::from(part[0].span().hull(part[part.len() - 1].span())))
                .collect();
            faults.push(GistFault::Wide {
                stretch: of.into(),
                count: count.into(),
                limit: WIDEST.into(),
                parts,
            });
        }
        let bytes = under.iter().map(Node::bytes).fold(0, usize::saturating_add);
        let gist = Gist {
            said: vec![words],
            bytes,
        };
        let _ = self.gists.insert(key(of), gist);
    }

    /// Show every gist's newest words; `last` is the newest turn there is.
    pub(super) fn fold(&mut self, last: u64) {
        self.folded = last;
        for gist in self.gists.values_mut() {
            let superseded = gist.said.len() - 1;
            drop(gist.said.drain(..superseded));
        }
        let covered: Vec<_> = self
            .outermost()
            .filter(|node| matches!(node, Node::Gist(..)))
            .map(|node| node.span())
            .collect();
        for span in covered {
            let under = Arc::make_mut(&mut self.turns).range_mut(span.from()..=span.to());
            under.for_each(|(_, turn)| release(turn));
        }
    }

    /// The shown gist that a rewind to `anchor` would cut.
    pub(super) fn cut_by(&self, anchor: u64) -> Option<Span> {
        let folded = self.folded;
        self.gists
            .range(..(anchor, Reverse(u64::MAX)))
            .find(|((_, Reverse(to)), gist)| anchor <= *to && gist.showing(folded).is_some())
            .map(|(&key, _)| stretch(key))
    }

    /// Undo turn `anchor` and all after it: the turns, the gists over them, and
    /// the words given in them, unless the context has shown those.
    ///
    /// # Errors
    /// The stretch of a shown gist that `anchor` cuts; nothing has changed.
    pub(super) fn withdraw(&mut self, anchor: u64) -> Result<(), Span> {
        if let Some(shown) = self.cut_by(anchor) {
            return Err(shown);
        }
        let folded = self.folded;
        self.gists.retain(|&(from, _), gist| {
            (gist.said).retain(|words| words.given <= folded || words.given < anchor);
            from < anchor && !gist.said.is_empty()
        });
        drop(Arc::make_mut(&mut self.turns).split_off(&anchor));
        Ok(())
    }

    /// A child's tree: the turns shared, without the `open` one, all folded.
    pub(super) fn inherited(&self, open: Option<u64>, last: u64) -> Self {
        let mut tree = self.clone();
        if let Some(open) = open {
            let _ = Arc::make_mut(&mut tree.turns).remove(&open);
        }
        tree.fold(last);
        tree
    }
}

#[cfg(test)]
mod tests;
