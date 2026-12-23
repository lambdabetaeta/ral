//! The turns, and the evictions covering them. The `Vec`s are
//! private to this module, so a turn or an eviction leaves the context only
//! through [`Table::evict`] or [`Table::withdraw`], which stamp where it
//! went, and neither is ever removed.

use super::{Body, Eviction, Location, Span, Turn};
use crate::record::{AgentId, Recorded, Transcript};
use crate::record::{Role, TurnKind};
use std::cmp::Reverse;

#[derive(Clone, Default)]
pub(super) struct Table {
    turns: Vec<Turn>,
    /// One per eviction, in creation order. Laminar: any two spans are nested
    /// or disjoint, a later one never strictly inside an earlier one.
    evictions: Vec<(Eviction, Location)>,
}

/// One item of the frontier or the index: a turn, or an eviction.
#[derive(Clone, Copy)]
pub(super) enum Item<'a> {
    Turn(&'a Turn),
    Eviction(&'a (Eviction, Location)),
}

impl Item<'_> {
    pub(super) fn span(&self) -> Span {
        match self {
            Self::Turn(turn) => Span::single(turn.id),
            Self::Eviction((eviction, _)) => eviction.span,
        }
    }

    /// Where the item is, as the table keeps it.
    pub(super) fn location(&self) -> Location {
        match self {
            Self::Turn(turn) => turn.location(),
            Self::Eviction((_, location)) => *location,
        }
    }

    pub(super) fn is_material(&self) -> bool {
        match self {
            Self::Eviction(_) => true,
            Self::Turn(turn) => !turn.records().is_empty(),
        }
    }

    fn is_resident(&self) -> bool {
        self.location() == Location::Resident
    }
}

impl Table {
    /// A table standing where a fold would have left one, for the parent's
    /// tests: they assert that the projections agree with a structure, which
    /// means stating the structure rather than folding a log to reach it.
    /// Every eviction seeded is resident.
    #[cfg(test)]
    pub(super) fn seeded(turns: Vec<Turn>, evictions: Vec<Eviction>) -> Self {
        Self {
            turns,
            evictions: evictions
                .into_iter()
                .map(|eviction| (eviction, Location::Resident))
                .collect(),
        }
    }

    /// The table a child opens with: every turn but `open`, as inherited.
    pub(super) fn inherited(&self, open: Option<u64>) -> Self {
        let mut table = self.clone();
        table.turns.retain(|turn| Some(turn.id) != open);
        for turn in &mut table.turns {
            turn.kind = TurnKind::Inherited;
        }
        table
    }

    /// Every turn this lineage recorded, in id order.
    pub(super) fn turns(&self) -> &[Turn] {
        &self.turns
    }

    /// Every eviction, in creation order.
    pub(super) fn evictions(&self) -> impl Iterator<Item = &Eviction> {
        self.evictions.iter().map(|(eviction, _)| eviction)
    }

    pub(super) fn turn(&self, id: u64) -> Option<&Turn> {
        self.turns.iter().find(|turn| turn.id == id)
    }

    /// The widest eviction `id` lies strictly inside of, past its `from`:
    /// what an eviction's end or a rewind's anchor would cut through.
    pub(super) fn straddling(&self, id: u64) -> Option<&Eviction> {
        self.evictions()
            .filter(|eviction| eviction.span.from() < id && id <= eviction.span.to())
            .max_by_key(|eviction| eviction.span.width())
    }

    /// The context: every resident item, in id order. Resident items are
    /// disjoint, so index order is id order.
    pub(super) fn frontier(&self) -> Vec<Item<'_>> {
        self.items().into_iter().filter(Item::is_resident).collect()
    }

    /// Every turn and every eviction: by `from`, a wider span first, a later
    /// eviction first, the turn last.
    pub(super) fn items(&self) -> Vec<Item<'_>> {
        // Stable, and evictions enter newest first: a rewrite precedes what it
        // rewrote.
        let mut items: Vec<Item<'_>> = self
            .evictions
            .iter()
            .rev()
            .map(Item::Eviction)
            .chain(self.turns.iter().map(Item::Turn))
            .collect();
        items.sort_by_key(|item| {
            let span = item.span();
            (
                span.from(),
                Reverse(span.to()),
                matches!(item, Item::Turn(_)),
            )
        });
        items
    }

    /// Open a fresh turn at the end of the table, and answer its index.
    pub(super) fn open(
        &mut self,
        id: u64,
        agent: AgentId,
        role: Role,
        kind: TurnKind,
        label: String,
    ) -> usize {
        self.turns.push(Turn {
            id,
            agent,
            role,
            kind,
            label,
            bytes: 0,
            body: Body::Here {
                records: Vec::new(),
            },
            moved: false,
        });
        self.turns.len() - 1
    }

    /// Add a record to the turn at `at`, and its weight to that turn's.
    pub(super) fn absorb(&mut self, at: usize, record: Recorded<Transcript>, bytes: usize) {
        let turn = &mut self.turns[at];
        turn.bytes = turn.bytes.saturating_add(bytes);
        match &mut turn.body {
            Body::Here { records } => records.push(record),
            // `check` refuses a record landing on a departed row.
            Body::Evicted { .. } | Body::Withdrawn { .. } => {
                unreachable!("a checked record lands on a resident turn")
            }
        }
    }

    /// `/clear` and `/rewind`: every turn from `from` on, and every eviction
    /// whose span opens there or later, is withdrawn, whatever eviction held
    /// it; a departed turn keeps its address, and every eviction stays
    /// recorded.
    pub(super) fn withdraw(&mut self, from: u64) {
        self.depart(|span| from <= span.from(), None);
    }

    /// `eviction` stands for its span, resident: every resident turn and
    /// eviction within it departs under it, and one already departed stays
    /// under what holds it. A rewrite is no different: the eviction it
    /// rewrites departs under it.
    pub(super) fn evict(&mut self, eviction: Eviction) {
        self.depart(|span| span.within(eviction.span), Some(eviction.span));
        self.move_from(eviction.span.from());
        self.evictions.push((eviction, Location::Resident));
    }

    /// The turns from `from` on now follow something else.
    pub(super) fn move_from(&mut self, from: u64) {
        for turn in self.turns.iter_mut().filter(|turn| from <= turn.id) {
            turn.moved = true;
        }
    }

    /// Every item `leaving` names departs under `under`, or is withdrawn when
    /// `None`; one already departed keeps its stamp unless this is a
    /// withdrawal, which dominates. A departing turn keeps the loci its
    /// records were measured at.
    fn depart(&mut self, leaving: impl Fn(Span) -> bool, under: Option<Span>) {
        let location = under.map_or(Location::Withdrawn, Location::Evicted);
        let dominates = under.is_none();
        for (eviction, was) in &mut self.evictions {
            if leaving(eviction.span) && (dominates || *was == Location::Resident) {
                *was = location;
            }
        }
        for turn in self
            .turns
            .iter_mut()
            .filter(|turn| leaving(Span::single(turn.id)))
        {
            let at = match &mut turn.body {
                Body::Here { records } => records
                    .iter()
                    .map(|recorded| recorded.locus().clone())
                    .collect(),
                Body::Evicted { at, .. } | Body::Withdrawn { at } if dominates => {
                    std::mem::take(at)
                }
                Body::Evicted { .. } | Body::Withdrawn { .. } => continue,
            };
            turn.body = match under {
                Some(under) => Body::Evicted { at, under },
                None => Body::Withdrawn { at },
            };
        }
    }
}
