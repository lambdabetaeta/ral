//! Record rows for surfaced values, streamed live or delivered by a worker.

use crate::bus::Emitter;
use crate::card::{Card, Change, DrawnObservation, FileDiff, HostSurface, printed_card};
use crate::record::{Forensic, SideRow, ViewEvent};
use ral_core::carrier::Host;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum as _;
use ral_core::error::Error;
use ral_core::fact::Worker;
use ral_core::shell::runtime::{
    DoneEvent, Notice, Observation, Observed, WriteOutcome, no_enquiry_handler,
};
use std::collections::HashSet;

/// The decoded facts the `surface` channel carries, before rendering.
pub enum Surface {
    Observation(Box<Observation>),
    /// The effect of a write or edit.
    Change(Change),
    Card(crate::card::Card),
    /// The name of a skill that was loaded.
    Skill(String),
    Notice(Notice),
    Done(DoneEvent),
}

pub enum Decoded {
    /// A surface class, ready to apply.
    Surface(Surface),
    /// An observation `DrawnObservation::of` keeps off the rail.
    Undrawn,
}

/// Decode one surfaced `Value` into the [`Surface`] it names — the single
/// decoder both delivery regimes share, so the live sink's events and the
/// deferred sink's later `deliver` cannot drift.
///
/// Every class riding the one `exarch-surface` channel is a variant with a
/// distinct label, so only the last arm's place matters: anything else is a
/// card of its printing, so nothing surfaced is lost.
///
/// The register is not among them: a pin is *state*, keyed to a slot and
/// overwritten in place, and `exarch-pins` is the only way to set it.
pub fn decode_surface(ev: &FOValue) -> Decoded {
    if let Some(event) = Observation::from_surface(ev) {
        // Core reports every observation it makes and judges none of them;
        // `DrawnObservation::of` is where this host says which it wants, and a write is
        // wanted as the change it made.  One core dispatch is one
        // observation, so a rejected one is dropped outright rather than
        // offered to the decoders below, so never shown as its printing.
        if let Some(change) = Change::of(&event.what) {
            Decoded::Surface(Surface::Change(change))
        } else if DrawnObservation::of(&event.what).is_some() {
            Decoded::Surface(Surface::Observation(Box::new(event)))
        } else {
            Decoded::Undrawn
        }
    } else if let Ok(surfaced) = HostSurface::decode(ev) {
        Decoded::Surface(match surfaced {
            HostSurface::Edit(FileDiff { path, diff }) => Surface::Change(Change {
                path,
                outcome: WriteOutcome::Committed,
                diff: Some(diff),
            }),
            HostSurface::Skill(name) => Surface::Skill(name),
        })
    } else if let Some(notice) = Notice::from_surface(ev) {
        Decoded::Surface(Surface::Notice(notice))
    } else if let Some(Ok(card)) = Card::read(ev) {
        Decoded::Surface(Surface::Card(card))
    } else if let Some(done) = DoneEvent::from_surface(ev) {
        Decoded::Surface(Surface::Done(done))
    } else {
        Decoded::Surface(Surface::Card(printed_card(ev)))
    }
}

impl Decoded {
    fn into_row(self, deferred: bool) -> Option<SideRow> {
        Some(match self {
            Self::Undrawn => return None,
            Self::Surface(Surface::Observation(event)) => ViewEvent::Observation {
                value: event.encode(),
                deferred,
            }
            .into(),
            Self::Surface(Surface::Change(change)) => ViewEvent::Change { change, deferred }.into(),
            Self::Surface(Surface::Card(card)) => ViewEvent::Card { card }.into(),
            Self::Surface(Surface::Skill(name)) => ViewEvent::Skill { name }.into(),
            Self::Surface(Surface::Done(done)) => completion_display(done).into(),
            Self::Surface(Surface::Notice(Notice::Reap(reap))) => Forensic::Reap {
                title: reap.title,
                cause: <&str>::from(reap.cause).to_string(),
            }
            .into(),
            Self::Surface(Surface::Notice(Notice::Prune(pruned))) => {
                let (names, idle_calls) =
                    pruned.into_iter().map(|p| (p.name, p.idle_calls)).unzip();
                Forensic::Prune { names, idle_calls }.into()
            }
        })
    }
}

pub(crate) fn completion_display(done: DoneEvent) -> ViewEvent {
    ViewEvent::Done {
        id: done.id.0,
        title: done.title,
        elapsed_ms: done.elapsed_ms,
        outcome: done.outcome,
    }
}

/// Records each value a run surfaces as it drains.  Every dispatch's drain
/// loop ([`ral_core::carrier::dispatch_to_report`]) reaches it through the
/// protocol, so a call's surfaced values always render off the one applier it
/// was built with.
pub(crate) struct SurfaceApplier {
    recorder: Emitter,
    /// Every `Observed::Worker` this call's drain has heard: the births the
    /// orphan sentence joins against the run-boundary `workers` probe.
    births: HashSet<u64>,
}

impl SurfaceApplier {
    pub(crate) fn new(recorder: Emitter) -> Self {
        Self {
            recorder,
            births: HashSet::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn births(&self) -> &HashSet<u64> {
        &self.births
    }

    pub(crate) fn into_births(self) -> HashSet<u64> {
        self.births
    }
}

/// An applier alone is the mute host the bare harness runs under:
/// nothing answers.
impl Host for SurfaceApplier {
    fn surface(&mut self, val: &FOValue) {
        let decoded = decode_surface(val);
        if let Decoded::Surface(Surface::Observation(event)) = &decoded
            && let Observed::Worker(Worker { id, .. }) = &event.what
        {
            self.births.insert(id.0);
        }
        if let Some(row) = decoded.into_row(false) {
            self.recorder.emit_or_end(row);
        }
    }

    fn enquire(&mut self, _req: FOValue) -> Result<FOValue, Error> {
        Err(no_enquiry_handler())
    }
}

/// Keep a worker's rows in order, leaving its last completion for take-up.
pub(crate) fn deferred(values: &[FOValue]) -> (Vec<SideRow>, Option<DoneEvent>) {
    let mut tail = Vec::new();
    let mut done = None;
    for value in values {
        match decode_surface(value) {
            Decoded::Surface(Surface::Done(event)) => done = Some(event),
            decoded => tail.extend(decoded.into_row(true)),
        }
    }
    (tail, done)
}
