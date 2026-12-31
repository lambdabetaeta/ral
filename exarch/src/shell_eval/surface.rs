//! Record rows for surfaced values, streamed live or delivered by a worker.

use crate::bus::Emitter;
use crate::card::{Card, Change, DrawnObservation, FileDiff, HostSurface, printed_card};
use crate::record::{Forensic, SideRow, ViewEvent};
use ral_core::carrier::Host;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum as _;
use ral_core::error::Error;
use ral_core::fact::Worker;
use ral_core::process::Scope;
use ral_core::shell::runtime::{
    DoneEvent, EventSink, Notice, Observed, SurfaceSink, Surfaced, WriteOutcome, no_enquiry_handler,
};
use ral_core::sync::LockExt as _;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

/// The row `surfaced` is recorded as; none for an observation that
/// `DrawnObservation::of` keeps off the rail.
fn row(surfaced: Surfaced, deferred: bool) -> Option<SideRow> {
    let card = |card| ViewEvent::Card { card }.into();
    let change = |change| ViewEvent::Change { change, deferred }.into();
    Some(match surfaced {
        // Core judges none of its observations; a write is wanted as the change it made.
        Surfaced::Observed(event) => {
            if let Some(made) = Change::of(&event.what) {
                change(made)
            } else {
                DrawnObservation::of(&event.what)?;
                let value = event.encode();
                ViewEvent::Observation { value, deferred }.into()
            }
        }
        Surfaced::Host(v) => match HostSurface::decode(&v) {
            Ok(HostSurface::Edit(FileDiff { path, diff })) => change(Change {
                path,
                outcome: WriteOutcome::Committed,
                diff: Some(diff),
            }),
            Ok(HostSurface::Skill(name)) => ViewEvent::Skill { name }.into(),
            Err(_) => card(printed_card(&v)),
        },
        Surfaced::Script(v) => card(
            Card::read(&v)
                .and_then(Result::ok)
                .unwrap_or_else(|| printed_card(&v)),
        ),
        Surfaced::Done(done) => completion_display(done).into(),
        Surfaced::Notice(Notice::Reap(reap)) => Forensic::Reap {
            title: reap.title,
            cause: <&str>::from(reap.cause).to_string(),
        }
        .into(),
        Surfaced::Notice(Notice::Prune(pruned)) => {
            let (names, idle_calls) = pruned.into_iter().map(|p| (p.name, p.idle_calls)).unzip();
            Forensic::Prune { names, idle_calls }.into()
        }
        other @ (Surfaced::Watch(_) | Surfaced::Overflow) => card(printed_card(&other.encode())),
    })
}

pub(crate) fn completion_display(done: DoneEvent) -> ViewEvent {
    ViewEvent::Done {
        id: done.id.0,
        title: done.title,
        elapsed_ms: done.elapsed_ms,
        outcome: done.outcome,
    }
}

/// Records each value a call's run surfaces, as it happens and on whichever thread of it.
pub(crate) struct SurfaceApplier(Arc<Records>);

struct Records {
    recorder: Emitter,
    /// Every `Observed::Worker` heard: the births the orphan sentence joins against the
    /// run-boundary `workers` probe. `None` once the call is accounted for, and then a worker
    /// that outlived it is heard no more. A row is written under this lock.
    births: Mutex<Option<HashSet<u64>>>,
}

impl SurfaceApplier {
    pub(crate) fn new(recorder: Emitter) -> Self {
        Self(Arc::new(Records {
            recorder,
            births: Mutex::new(Some(HashSet::new())),
        }))
    }

    #[cfg(test)]
    pub(crate) fn births(&self) -> HashSet<u64> {
        self.0
            .births
            .lock_ignore_poison()
            .clone()
            .unwrap_or_default()
    }

    /// Stop hearing, and give the births.
    pub(crate) fn finish(self) -> HashSet<u64> {
        self.0
            .births
            .lock_ignore_poison()
            .take()
            .unwrap_or_default()
    }
}

impl EventSink for Records {
    fn emit(&self, val: Surfaced, _scope: &Scope) {
        // Held until the row is written, so that none follows `finish`.
        let mut heard = self.births.lock_ignore_poison();
        let Some(births) = heard.as_mut() else {
            return;
        };
        if let Surfaced::Observed(event) = &val
            && let Observed::Worker(Worker { id, .. }) = &event.what
        {
            births.insert(id.0);
        }
        if let Some(row) = row(val, false) {
            self.recorder.emit_or_end(row);
        }
        drop(heard);
    }
}

/// An applier alone is the mute host the bare harness runs under:
/// nothing answers.
impl Host for SurfaceApplier {
    fn listener(&self) -> SurfaceSink {
        self.0.clone()
    }

    fn enquire(&mut self, _req: FOValue, _scope: &Scope) -> Result<FOValue, Error> {
        Err(no_enquiry_handler())
    }
}

/// Keep a worker's rows in order, leaving its last completion for take-up.
pub(crate) fn deferred(values: Vec<Surfaced>) -> (Vec<SideRow>, Option<DoneEvent>) {
    let mut tail = Vec::new();
    let mut done = None;
    for value in values {
        match value {
            Surfaced::Done(event) => done = Some(event),
            other => tail.extend(row(other, true)),
        }
    }
    (tail, done)
}
