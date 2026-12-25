//! Worker startup and structured exit.

use super::group::{EnrolClosed, WorkerGroupGuard, WorkerGroupOwner, WorkerParent};
use super::handle::HandleInner;
use super::join::join;
use super::surface::DeferredSurface;
use crate::data::datum::UnsignedInt;
use crate::error::Error;
use crate::fact::{Reason, StateFailure, Worker};
use crate::io::{Sink, Streams, new_buffer};
use crate::process::{Scope, SessionScope};
use crate::shell::runtime::{
    DoneEvent, End, Mooring, Observed, Owner, Settled, Shell, SurfaceSink, Value, WatchEvent,
    WorkerEntry, WorkerId,
};
use std::sync::Arc;
use std::time::Duration;

/// Worker title and output mode.
#[derive(Clone, Copy)]
pub(crate) enum Birth<'a> {
    /// `spawn [TITLE] BODY`.
    Spawn { title: Option<&'a str> },
    /// `watch LABEL BODY`: as `Spawn`, its lines streamed live.
    Watch { label: &'a str },
}

/// Spawn a child concurrent block on a new OS thread and return its handle.
///
/// Capped births reserve capacity before registration or thread startup.
/// Registration replaces the reservation with a worker entry.
pub(crate) fn spawn_child<F>(
    mooring: &Mooring,
    shell: &mut Shell,
    birth: Birth<'_>,
    work: F,
) -> Settled<HandleInner>
where
    F: FnOnce(&Mooring, &mut Shell) -> Settled<Value> + Send + 'static,
{
    let reservation = shell
        .session
        .workers
        .reserve(mooring.worker_cap)
        .map_err(|failure| Error::new(Reason::State(Box::new(failure))))?;

    let WorkerParent { scope, group } = &shell.local.worker_parent;
    let node = scope.child();
    // Session workers buffer events for the deferred sink, which outlives the run.
    let group = group.clone();
    // A session worker keeps no trail: it may outlive every `audit`.
    let (owner, surface, flushed, policy) = if let Some(group) = &group {
        let policy = shell.local.audit.active_policy();
        (group.owner.into(), mooring.surface.clone(), None, policy)
    } else {
        let deferred = (mooring.deferred.clone()).map(|d| Arc::new(DeferredSurface::new(d)));
        (
            Owner::Session,
            deferred.clone().map(|s| s as SurfaceSink),
            deferred,
            None,
        )
    };
    let worker_mooring = mooring.for_thread(node.clone(), surface);
    let (title, watched) = match birth {
        Birth::Spawn { title } => (
            title.map_or_else(|| format!("block at {}", shell.call_site()), str::to_owned),
            None,
        ),
        Birth::Watch { label } => (label.to_owned(), Some(label)),
    };
    let unheard = watched.is_some() && mooring.deferred.is_none();
    let (sinks, buffers) = match watched {
        None => Streams::both(new_buffer).unzip(),
        Some(label) => {
            let watch = |label: String| {
                let deferred = mooring.deferred.clone();
                Sink::Watch {
                    line: Arc::new(move |line| {
                        if let Some(deferred) = &deferred {
                            let (label, line) =
                                (label.clone(), String::from_utf8_lossy(line).into_owned());
                            deferred.deliver(vec![WatchEvent { label, line }.to_surface()]);
                        }
                    }),
                    pending: Vec::new(),
                }
            };
            let err = format!("{label}:err");
            let sinks = Streams {
                stdout: watch(label.to_owned()),
                stderr: watch(err),
            };
            (sinks, Streams::default())
        }
    };

    let id = WorkerId::mint();
    let (handle, permit) = HandleInner::new(id, title, node, buffers);
    // Enrol and register before starting the thread so `done` has a row.
    // Report session worker births after successful starts.
    if let Some(group) = &group {
        group.enrol(handle.clone()).map_err(|EnrolClosed| {
            Error::new(Reason::State(Box::new(StateFailure::GatherClosed)))
        })?;
    }
    shell.session.workers.register(
        reservation,
        WorkerEntry {
            owner,
            settled_epoch: None,
            handle: handle.clone(),
        },
    );
    let receipt = flushed.map(|surface| (handle.started(), handle.title().to_owned(), surface));
    let enrolled = group.clone();
    shell
        .spawn_worker(worker_mooring, sinks, move |mooring, child| {
            child.local.audit.install_active_policy(policy);
            let end = child.base(&mooring.home, |child| {
                let owner = WorkerGroupOwner::Worker(id);
                gathered(
                    owner,
                    &mooring.home,
                    mooring.cleanup_grace,
                    child,
                    |child| work(mooring, child),
                )
            });
            let end = end.flush_streams(&mut child.io, &child.scope);
            let end = convert_own_stop(end, &child.session.root).leaving(&child.session.sources);
            let receipt = receipt.map(|(started, title, surface)| {
                let outcome = end.done(child);
                (started, title, outcome, surface)
            });
            // Before `finish`: a gather that sees this worker ended has its trail.
            if let Some(group) = enrolled {
                group.leave_trail(id, child.local.audit.take_trail());
            }
            let ended = permit.finish(end);
            if let Some((started, title, outcome, surface)) = receipt {
                let elapsed = ended.mono.saturating_duration_since(started.mono);
                let elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
                surface.flush(DoneEvent {
                    id,
                    title,
                    elapsed_ms,
                    outcome,
                });
            }
        })
        .inspect_err(|_| handle.claim_and_stop())?;
    if unheard {
        let title = handle.title();
        let _ = shell.write_stderr(
            format!(
                "note: watch '{title}': this host installs no deferred sink, \
                 so the worker's lines are dropped\n"
            )
            .as_bytes(),
        );
    }
    if group.is_none() {
        shell.observe(
            Some(mooring),
            Observed::Worker(Worker {
                id: UnsignedInt(id.0),
                title: handle.title().to_owned(),
            }),
        );
    }
    Ok(handle)
}

/// Convert a cancel or timeout owned below the session root into a handle
/// error, preserving its provenance. Root-owned and unnamed stops propagate.
pub(crate) fn convert_own_stop(end: End, root: &SessionScope) -> End {
    match end {
        End::Stopped(stop) if stop.owner.as_ref().is_some_and(|owner| *owner != root.id()) => {
            match Reason::stopped(stop.cause) {
                Some(reason) => {
                    let mut error = Error::new(reason);
                    error.provenance = stop.at;
                    End::Err(error)
                }
                None => End::Stopped(stop),
            }
        }
        end => end,
    }
}

/// Run `body` as a gather's body: its workers hang under `scope`, and it ends
/// as [`exit_worker_group`] says.
pub(crate) fn gathered(
    owner: WorkerGroupOwner,
    scope: &Scope,
    grace: Duration,
    shell: &mut Shell,
    body: impl FnOnce(&mut Shell) -> Settled<Value>,
) -> Settled<Value> {
    // A panic drops the group, which stops the children.
    let group = WorkerGroupGuard::new(owner);
    let parent = std::mem::replace(
        &mut shell.local.worker_parent,
        WorkerParent::owning(scope.clone(), group.group()),
    );
    let body = body(shell);
    shell.local.worker_parent = parent;
    exit_worker_group(&group, body, grace, shell)
}

/// Close enrolment. On success, join unclaimed children in birth order; on a
/// body or join error, stop them. Either way wait up to `grace` for the rest
/// and move what they left into `shell`'s trail.
pub(crate) fn exit_worker_group(
    owner: &WorkerGroupGuard,
    body: Settled<Value>,
    grace: Duration,
    shell: &mut Shell,
) -> Settled<Value> {
    owner.close();
    let result = body.and_then(|value| {
        for child in owner.children() {
            join(&child, shell)?;
        }
        Ok(value)
    });
    if result.is_err() {
        owner.stop();
    }
    owner.drain(grace);
    // `push`, not `observe`: the surface heard each fact as it happened.
    for fact in owner.take_trail() {
        shell.local.audit.push(fact);
    }
    result
}
