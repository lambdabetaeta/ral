//! Card composition over core's one observation vocabulary
//! (`ral_core::shell::runtime::Observed`): a command settled, a redirect read opened,
//! a grep ran, a capability check was denied.  A write lands as a
//! [`Change`](super::Change) instead.  This module only renders what
//! `shell_eval::surface` is handed.

use std::borrow::Cow;

use ral_core::data::FOValue;
use ral_core::data::datum::Datum as _;
use ral_core::fact::{Check, Command, Grep, Read, Worker};
use ral_core::shell::runtime::{CommandOrigin, Decision, Observation, Observed};
use std::collections::BTreeMap;

use super::{Card, Mark, Role, Span};

/// An observation the rail draws, by where it lands; evaluation, a write (drawn
/// as its change), an allowed check and a enquiries-fed act have none.
#[derive(Debug)]
pub(crate) enum DrawnObservation {
    /// Folds onto the call above it, which buckets the fact itself.
    Effect(Effect),
    /// An event of its own: a denial reads best whole, not dissolved into a tally.
    Surfaced(Check),
    /// An event of its own: a worker's birth.
    Announced(Worker),
}

#[derive(Clone, Debug)]
pub enum Effect {
    Read(Read),
    Command(Command),
    Grep(Grep),
}

impl DrawnObservation {
    /// [`Self::of`] an observation as `record::ViewEvent` keeps it.
    pub(crate) fn decode(value: &FOValue) -> Option<Self> {
        Self::of(&Observation::decode(value).ok()?.what)
    }

    pub(crate) fn of(what: &Observed) -> Option<Self> {
        Some(match what {
            Observed::Read(r) => Self::Effect(Effect::Read(r.clone())),
            Observed::Command(c) => Self::Effect(Effect::Command(c.clone())),
            Observed::Grep(g) => Self::Effect(Effect::Grep(g.clone())),
            Observed::Check(c) if c.decision() == Decision::Denied => Self::Surfaced(c.clone()),
            Observed::Worker(w) => Self::Announced(w.clone()),
            Observed::Write(_) | Observed::Check(_) | Observed::Act(_) => return None,
        })
    }
}

/// The one line an [`Effect`] reads as: a muted verb, the path or program as
/// its [`Role::Path`] subject, and a status roled by its level.
pub fn observation_spans(what: &Effect) -> Vec<Span> {
    match what {
        Effect::Read(r) => reads_listing(&[&r.path]).spans(),
        Effect::Command(c) => {
            let (listing, outcome) = exec_listing(c);
            let mut spans = listing.spans();
            spans.extend([Span::plain(" → "), outcome]);
            spans
        }
        Effect::Grep(g) => greps_listing(&[g]).spans(),
    }
}

/// Compose an [`Effect`] into a [`Card`]: its [`observation_spans`] line.
pub(crate) fn observation_card(what: &Effect) -> Card {
    Card(vec![Mark::Text {
        spans: observation_spans(what),
    }])
}

/// An effect as a head and the items after it, which a renderer may fold or
/// clip between but never within.  A lone surface and the mirror's grouped
/// rows both read one, so the two cannot drift apart.
pub(crate) struct Listing {
    pub(crate) head: Vec<Span>,
    pub(crate) items: Vec<Vec<Span>>,
    pub(crate) sep: &'static str,
}

impl Listing {
    fn spans(self) -> Vec<Span> {
        let mut spans = self.head;
        for (i, item) in self.items.into_iter().enumerate() {
            spans.push(Span::plain(if i == 0 { " " } else { self.sep }));
            spans.extend(item);
        }
        spans
    }
}

/// `$ prog arg…`, one item per argument, and what came of it.
///
/// The surfaced `argv` is post-shell — already word-split, quotes consumed — so
/// each token is re-quoted *only* where the shell would otherwise reparse it,
/// and the rendered line word-splits back to the exact argv rather than to a
/// lie. `try_quote`'s sole error is an interior nul, which no real argv carries.
pub(crate) fn exec_listing(command: &Command) -> (Listing, Span) {
    let quote = |t: &str| shlex::try_quote(t).map_or_else(|_| t.to_string(), Cow::into_owned);
    let (prog, args) = match command.argv.split_first() {
        Some((prog, args)) => (Span::new(Role::Path, quote(prog)), args),
        None => (Span::plain("(no command)"), &[][..]),
    };
    let listing = Listing {
        head: vec![Span::plain("$ "), prog],
        items: args.iter().map(|a| vec![Span::plain(quote(a))]).collect(),
        sep: " ",
    };
    let outcome = match (command.origin, command.status) {
        (CommandOrigin::Detached, _) => Span::new(Role::Muted, "detached"),
        (_, 0) => Span::new(Role::Ok, "0"),
        (_, status) => Span::new(Role::Bad, status.to_string()),
    };
    (listing, outcome)
}

/// `read p1, p2, …`
pub(crate) fn reads_listing(paths: &[&str]) -> Listing {
    Listing {
        head: vec![Span::new(Role::Muted, "read")],
        items: paths
            .iter()
            .map(|p| vec![Span::new(Role::Path, *p)])
            .collect(),
        sep: ", ",
    }
}

/// `grep p1 in s1, p2 in s2, …`
pub(crate) fn greps_listing(greps: &[&Grep]) -> Listing {
    let item = |g: &&Grep| {
        vec![
            Span::new(Role::Code, &g.pattern),
            Span::plain(" in "),
            Span::new(Role::Path, &g.scope),
        ]
    };
    Listing {
        head: vec![Span::new(Role::Muted, "grep")],
        items: greps.iter().map(item).collect(),
        sep: ", ",
    }
}

/// A capability check's fields as `key=value`, in core's own order (`name`/`deny`
/// for `exec`, `op`/`path` for `fs`, `prefix` for `deputy`).
pub(crate) fn capability_fields(fields: &BTreeMap<String, String>) -> String {
    fields
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests;
