//! What a surfaced value becomes in the record, whether a run drains it
//! live or a worker delivers a deferred batch.

use crate::bus::Emitter;
use crate::card::{Change, Landed, value_to_card, value_to_edit};
use crate::record::{Display, Forensic, Presentation};
use ral_core::carrier::Host;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum as _;
use ral_core::error::Error;
use ral_core::fact::Worker;
use ral_core::shell::runtime::{DoneEvent, Notice, Observation, Observed, no_enquiry_handler};
use std::collections::HashSet;

/// The decoded facts the `surface` channel carries, before rendering.
pub enum Surface {
    Observation(Box<Observation>),
    /// What a write or an edit did to a file.
    Change(Change),
    Card(crate::card::Card),
    Notice(Notice),
    Done(DoneEvent),
}

/// A known but hidden observation is not an unknown surface class.
pub enum Decoded {
    /// A recognised surface class, ready to apply.
    Surface(Surface),
    /// An observation `Landed::of` declines to render: a known shape this host
    /// chooses to keep off the rail, not a decode failure.
    Landed,
    /// No surface class recognises this value's shape at all.
    Unknown { shape: String },
}

/// Decode one surfaced `Value` into the [`Surface`] it names — the single
/// decoder both delivery regimes share, so the live sink's events and the
/// deferred sink's later `deliver` cannot drift.
///
/// Every class riding the one `exarch-surface` channel is a variant with a
/// distinct label, so the arm order below carries no meaning.  Anything else
/// is [`Decoded::Unknown`].
///
/// The register is not among them: a pin is *state*, keyed to a slot and
/// overwritten in place, and `exarch-pins` is the only way to set it.
pub fn decode_surface(ev: &FOValue) -> Decoded {
    if let Some(event) = Observation::from_surface(ev) {
        // Core reports every observation it makes and judges none of them;
        // `Landed::of` is where this host says which it wants, and a write is
        // wanted as the change it made.  One core dispatch is one
        // observation, so a rejected one is dropped outright rather than
        // offered to the decoders below — deliberately, so it is `Landed`,
        // not `Unknown`.
        if let Some(change) = Change::of(&event.what) {
            Decoded::Surface(Surface::Change(change))
        } else if Landed::of(&event.what).is_some() {
            Decoded::Surface(Surface::Observation(Box::new(event)))
        } else {
            Decoded::Landed
        }
    } else if let Some(change) = value_to_edit(ev) {
        Decoded::Surface(Surface::Change(change))
    } else if let Some(notice) = Notice::from_surface(ev) {
        Decoded::Surface(Surface::Notice(notice))
    } else if let Some(card) = value_to_card(ev) {
        Decoded::Surface(Surface::Card(card))
    } else if let Some(done) = DoneEvent::from_surface(ev) {
        Decoded::Surface(Surface::Done(done))
    } else {
        Decoded::Unknown { shape: ev.shape() }
    }
}

impl Decoded {
    fn into_row(self, deferred: bool) -> Option<Presentation> {
        Some(match self {
            Self::Landed => return None,
            Self::Unknown { shape } => Forensic::SystemNote {
                text: format!("surface: no rendering for a {shape} value; it was dropped"),
            }
            .into(),
            Self::Surface(Surface::Observation(event)) => Display::Observation {
                value: event.encode(),
                deferred,
            }
            .into(),
            Self::Surface(Surface::Change(change)) => Display::Change { change, deferred }.into(),
            Self::Surface(Surface::Card(card)) => Display::Card { card }.into(),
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

pub(crate) fn completion_display(done: DoneEvent) -> Display {
    Display::Done {
        id: Some(done.id.0),
        title: done.title,
        elapsed_ms: Some(done.elapsed_ms),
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
pub(crate) fn deferred(values: &[FOValue]) -> (Vec<Presentation>, Option<DoneEvent>) {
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
