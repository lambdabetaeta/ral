//! Session/view lifecycle — one [`Tab`] per agent the stream has announced,
//! in id order.  [`super::App`]'s `tabs` field.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use super::palette::{AGENT_HUES, AgentSlot};
use super::resources::ViewFigures;
use crate::card::Card;
use crate::record::AgentId;

use super::LINGER;
use super::dial::Detail;
use super::scrollback::Scrollback;

/// A tab's life: in the bar and live, frozen in the bar, then out of it.
enum Life {
    Live(Scrollback),
    /// Resolved since the instant: still drawn, but no further event belongs in it.
    Lingering(Scrollback, Instant),
    /// Out of the bar: only its record remains.
    Gone,
}

/// One session's view.
pub(super) struct Tab {
    /// What every slice names, so what a lookup matches on.
    id: AgentId,
    /// Birth facts, immutable and still readable once the agent has settled,
    /// which is what a lingering row's label and indentation need.
    name: String,
    /// The spawning agent, so focus can climb toward it when the focused agent
    /// ends.  `None` for a root.
    parent: Option<AgentId>,
    life: Life,
}

impl Tab {
    /// The tab of the agent `id`, `slot`ted among the bar's hues, its view
    /// opening under `opening`.
    fn new(
        id: AgentId,
        name: String,
        parent: Option<AgentId>,
        slot: usize,
        thinking: Detail,
        opening: Option<Card>,
    ) -> Self {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "modulus by AGENT_HUES.len() yields 0..6, fits u8"
        )]
        let slot = AgentSlot((slot % AGENT_HUES.len()) as u8);
        Self {
            id,
            name,
            parent,
            life: Life::Live(Scrollback::new(slot, thinking, opening)),
        }
    }

    /// Whether the bar still shows this row.
    fn in_bar(&self) -> bool {
        !matches!(self.life, Life::Gone)
    }

    /// Resolved: still drawing its final frame, but no further event belongs in
    /// it.
    fn lingering(&self) -> bool {
        matches!(self.life, Life::Lingering(..))
    }

    /// In the bar and not frozen: a tab focus may land on.
    fn attended(&self) -> bool {
        matches!(self.life, Life::Live(_))
    }

    fn scrollback(&self) -> Option<&Scrollback> {
        match &self.life {
            Life::Live(sb) | Life::Lingering(sb, _) => Some(sb),
            Life::Gone => None,
        }
    }

    fn scrollback_mut(&mut self) -> Option<&mut Scrollback> {
        match &mut self.life {
            Life::Live(sb) | Life::Lingering(sb, _) => Some(sb),
            Life::Gone => None,
        }
    }

    /// Freeze a live tab as of `at`, and say whether it was one; a tab already
    /// frozen or gone keeps its life.
    fn retire(&mut self, at: Instant) -> bool {
        let lived = matches!(self.life, Life::Live(_));
        self.life = match std::mem::replace(&mut self.life, Life::Gone) {
            Life::Live(sb) => Life::Lingering(sb, at),
            other => other,
        };
        lived
    }
}

/// One bar row as the matrix reads it — a tab projected for a single frame,
/// nothing retained.
pub(super) struct TabRow<'a> {
    pub id: AgentId,
    pub name: &'a str,
    pub parent: Option<AgentId>,
    pub sb: &'a Scrollback,
    pub lingering: bool,
    pub demoted: Option<Duration>,
}

/// Every tab the stream has announced, in id order; never empty, since it is
/// built around the first.
///
/// Focus is purely presentational: matrix `Enter` and `/focus` write it, and
/// no agent-side lifecycle reads it. [`Self::focused`] resolves a stale id —
/// a tab that aged out — to the first tab in the bar.
#[allow(clippy::struct_field_names)] // `tabs` is the natural name for the tab list.
pub(super) struct Tabs {
    /// The matrix's row order, across runs.
    tabs: Vec<Tab>,
    focus: AgentId,
    /// The rung a group's deliberation reads at across every view —
    /// `/thinking`'s datum, kept here because it outlives any one scrollback: a
    /// tab born after the command was typed inherits it.
    thinking: Detail,
}

impl Tabs {
    /// One tab, the first agent's, focused.
    pub fn new(
        first: AgentId,
        name: String,
        parent: Option<AgentId>,
        opening: Option<Card>,
    ) -> Self {
        // Born collapsed: deliberation reads as its grain and bulk, and
        // `/thinking` opens the text for whoever wants it.
        let thinking = Detail::Summary;
        Self {
            tabs: vec![Tab::new(first, name, parent, 0, thinking, opening)],
            focus: first,
            thinking,
        }
    }

    fn tab(&self, id: AgentId) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    fn tab_mut(&mut self, id: AgentId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    /// The first attended tab, else the first in the bar, else the first tab:
    /// where a stale id lands.
    fn fallback(&self) -> &Tab {
        let first = |keep: fn(&Tab) -> bool| self.tabs.iter().find(|t| keep(t));
        first(Tab::attended)
            .or_else(|| first(Tab::in_bar))
            .unwrap_or(&self.tabs[0])
    }

    /// The focused tab, resolving a stale focus — a tab that aged out of the
    /// bar — to [`Self::fallback`].
    fn focused_tab(&self) -> &Tab {
        self.tab(self.focus)
            .filter(|t| t.in_bar())
            .unwrap_or_else(|| self.fallback())
    }

    pub(super) fn focused(&self) -> AgentId {
        self.focused_tab().id
    }

    /// The tab's ancestors, nearest first.
    fn ancestors(&self, id: AgentId) -> impl Iterator<Item = AgentId> {
        std::iter::successors(self.tab(id).and_then(|t| t.parent), |&p| {
            self.tab(p).and_then(|t| t.parent)
        })
    }

    /// The focused tab's label, for the watch-only prompt hint.
    pub(super) fn focused_name(&self) -> &str {
        &self.focused_tab().name
    }

    /// The tab named `name` among those in the bar whose agent `lives`.
    pub(super) fn by_name(&self, name: &str, lives: impl Fn(AgentId) -> bool) -> Option<AgentId> {
        self.tabs
            .iter()
            .find(|t| t.name == name && t.in_bar() && lives(t.id))
            .map(|t| t.id)
    }

    /// Nearest still-attended ancestor tab of `id`, else [`Self::fallback`]:
    /// where focus lands when the focused agent ends.  A lingering intermediate
    /// is climbed past, not landed on.
    pub(super) fn parent_focus(&self, id: AgentId) -> AgentId {
        self.ancestors(id)
            .find(|&a| self.tab(a).is_some_and(Tab::attended))
            .unwrap_or_else(|| self.fallback().id)
    }

    /// Age lingering tabs out past [`LINGER`], once per frame.  An expired view
    /// is dropped but its tab is not: the tab must survive for the
    /// `/resources` dead-view count.
    /// Returns whether a tab went — the cue to repaint.
    pub fn tick(&mut self) -> bool {
        let now = Instant::now();
        let mut expired = Vec::new();
        for tab in &mut self.tabs {
            tab.life = match std::mem::replace(&mut tab.life, Life::Gone) {
                Life::Lingering(_, at) if now.duration_since(at) >= LINGER => {
                    expired.push(tab.id);
                    Life::Gone
                }
                other => other,
            };
        }
        for &id in &expired {
            if self.focus == id {
                self.focus = self.parent_focus(id);
            }
        }
        !expired.is_empty()
    }

    /// Open a tab for a newborn agent.
    pub(super) fn born(
        &mut self,
        id: AgentId,
        name: String,
        parent: Option<AgentId>,
        opening: Option<Card>,
    ) {
        let at = self.tabs.partition_point(|t| t.id < id);
        let tab = Tab::new(id, name, parent, self.tabs.len(), self.thinking, opening);
        self.tabs.insert(at, tab);
    }

    /// Flip the standing rung for deliberation and apply it to every view at
    /// once — every group on screen and every one still to arrive.
    pub(super) fn toggle_thinking(&mut self) {
        self.thinking = match self.thinking {
            Detail::Full => Detail::Summary,
            _ => Detail::Full,
        };
        for sb in self.tabs.iter_mut().filter_map(Tab::scrollback_mut) {
            sb.set_thinking_level(self.thinking);
        }
    }

    /// Lay every view out afresh, as for a terminal of another size.
    pub(super) fn lay_anew(&mut self) {
        let views = self.tabs.iter_mut().filter_map(Tab::scrollback_mut);
        views.for_each(Scrollback::lay_anew);
    }

    /// Freeze the view without mistaking a committed close for finished teardown.
    pub(super) fn freeze(&mut self, id: AgentId) {
        let lived = (self.tab_mut(id)).is_some_and(|tab| tab.retire(Instant::now()));
        // The focus may have come back to a tab that lingers.
        if lived && self.focus == id {
            self.focus = self.parent_focus(id);
        }
    }

    /// Retire every descendant of `id` into the linger window — `id`'s
    /// `/clear`.  A tab already retired keeps its earlier stamp, so a child
    /// that died just before the clear is not given a fresh full window.
    /// Focus on a retired tab returns to `id`.
    pub(super) fn retire_subtree(&mut self, id: AgentId) {
        let now = Instant::now();
        let doomed: HashSet<AgentId> = self
            .tabs
            .iter()
            .filter(|t| t.in_bar() && self.ancestors(t.id).any(|a| a == id))
            .map(|t| t.id)
            .collect();
        for tab in self.tabs.iter_mut().filter(|t| doomed.contains(&t.id)) {
            let _ = tab.retire(now);
        }
        if doomed.contains(&self.focus) {
            self.focus = id;
        }
    }

    /// Attach to `id`. Matrix navigation selects any displayed row; `/focus`
    /// first resolves a name against the live tabs.
    pub(super) fn set_focus(&mut self, id: AgentId) {
        self.focus = id;
    }

    /// Whether `id`'s tab is frozen in its linger window, so no further event
    /// belongs in it.
    pub(super) fn lingering(&self, id: AgentId) -> bool {
        self.tab(id).is_some_and(Tab::lingering)
    }

    pub(super) fn scrollback(&self, id: AgentId) -> Option<&Scrollback> {
        self.tab(id)?.scrollback()
    }

    pub(super) fn scrollback_mut(&mut self, id: AgentId) -> Option<&mut Scrollback> {
        self.tab_mut(id)?.scrollback_mut()
    }

    /// Whether `id`'s tab is in the bar and not frozen.
    pub(super) fn attended(&self, id: AgentId) -> bool {
        self.tab(id).is_some_and(Tab::attended)
    }

    /// Whether the bar still shows `id`.
    pub(super) fn in_bar(&self, id: AgentId) -> bool {
        self.tab(id).is_some_and(Tab::in_bar)
    }

    pub(super) fn focused_scrollback(&self) -> Option<&Scrollback> {
        self.scrollback(self.focused())
    }

    /// Rows in the bar — not the tab count, which outlives them.
    pub(super) fn len(&self) -> usize {
        self.tabs.iter().filter(|t| t.in_bar()).count()
    }

    /// This frame's bar rows, each tab projected as the matrix reads it.  A
    /// row that `demoted` dates is compact, but never the focused one.
    pub(super) fn rows(&self, demoted: impl Fn(AgentId) -> Option<Duration>) -> Vec<TabRow<'_>> {
        let focused = self.focused();
        self.tabs
            .iter()
            .filter_map(|t| {
                Some(TabRow {
                    id: t.id,
                    name: &t.name,
                    parent: t.parent,
                    sb: t.scrollback()?,
                    lingering: t.lingering(),
                    demoted: (t.id != focused).then(|| demoted(t.id)).flatten(),
                })
            })
            .collect()
    }

    /// The `/resources` view census.  A tab is dead whether it is still
    /// lingering in the bar or already gone.
    pub(super) fn census(&self) -> ViewFigures {
        let dead = self.tabs.iter().filter(|t| !t.attended()).count() as u64;
        let live = self.tabs.len() as u64 - dead;
        ViewFigures { live, dead }
    }
}

#[cfg(test)]
mod tests;
