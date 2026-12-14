//! The concurrency builtins: the births `watch` and `detach`, the listing
//! `workers`, and the eliminators and observations `await`, `poll`, `is-done`,
//! `first-settled`, `race`, `cancel`.  Each decodes its arguments, calls
//! [`crate::shell::concurrency`], which owns a worker's lifecycle and claim,
//! and shapes the value.  `spawn` is the machine's.

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;

use crate::error::Error;
use crate::fact::{Io, OperationState, Reason, StateFailure};
use crate::ir::{ValClos, View};
use crate::shell::concurrency::{
    Birth, HandleInner, Sample, await_handle, first_settled, race, spawn_child,
};
use crate::shell::evaluator::machine;
use crate::shell::runtime::{Mooring, Settled, Shell, outcome_value};
#[cfg(unix)]
use crate::{
    fact::InvalidCause, ir::VClosRef, shell::concurrency::legible_title, shell::runtime::invalid,
};

// ── watch ────────────────────────────────────────────────────────────────

/// `watch <label> <thunk>` -- spawn a concurrent block whose output lines
/// surface live to the host, each labelled.
///
/// A watched worker surfaces on past the run that spawned it, so only a host
/// that installs a deferred sink installs [`crate::shell::builtins::WATCH_BUILTIN`].
/// Without that entry or another binding, a bare `watch` head falls back to an
/// external command, whose arguments cannot include a thunk.
///
/// The child writes through `Sink::Watch`, so each whole line is its own
/// `` `watch `` surface on the session's deferred sink, stderr's under
/// `label:err`.  The byte buffers stay empty, so `await`'s replay drain is a
/// no-op.
pub(super) fn builtin_watch(
    args: &[ValClos],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<ValClos> {
    let label = args[0].as_str("watch")?.to_owned();
    let (comp, env) = args[1].expect_thunk("watch")?;
    Ok(ValClos::handle(spawn_child(
        mooring,
        shell,
        Birth::Watch { label },
        move |mooring, child| machine::evaluate(comp, env, mooring, child),
    )?))
}

// ── detach ───────────────────────────────────────────────────────────────

/// `detach <desc> <program> <args>` -- birth a process this session stops owning,
/// returning a receipt rather than a handle.
///
/// The one concurrency verb whose axis is *ownership*: the others reify a
/// handle over work that dies with this process, while a detached
/// program is double-forked away and reparented to init, so no eliminator
/// applies and no teardown here can reach it.  This builtin is the surface
/// discipline only; resolution, vetting, and the receipt live at the exec
/// boundary (`shell::exec::detach`).
#[cfg(unix)]
pub(super) fn builtin_detach(
    args: &[ValClos],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<ValClos> {
    let desc = legible_title(&args[0], "detach")?;
    let program = args[1].as_str("detach")?;
    if program.is_empty() {
        return Err(invalid("detach", InvalidCause::Empty).into());
    }
    let argv = args[2]
        .as_list("detach")?
        .iter()
        .map(VClosRef::into_owned)
        .collect::<Vec<_>>();
    crate::shell::exec::detach(&desc, program, &argv, mooring, shell)
}

// ── eliminators and observations ────────────────────────────────────────

/// `cancel <handle>` -- claim a concurrent block and stop it and everything it
/// started; nothing if its result was already claimed.
pub(super) fn builtin_cancel(args: &[ValClos]) -> Settled<ValClos> {
    args[0].expect_handle("cancel")?.claim_and_stop();
    Ok(ValClos::UNIT)
}

/// `workers` -- every registered worker, live or retained, as a row of data:
/// never a handle, so the list crosses to a host whole.
pub(super) fn builtin_workers(shell: &Shell) -> ValClos {
    ValClos::list(
        shell
            .workers()
            .iter()
            .filter_map(|e| shell.worker_row(e).map(|row| row.ral_value()))
            .collect(),
    )
}

/// `await <handle>` -- wait for a concurrent block, claim it, and behave as if
/// it had run here: the bytes the worker wrote go to the awaiter's own
/// streams, then it ends as the block ended, with its value, its failure, its
/// exit or its stop.
pub(super) fn builtin_await(args: &[ValClos], shell: &mut Shell) -> Settled<ValClos> {
    let handle = args[0].expect_handle("await")?;
    await_handle(handle, "await", shell)
}

/// `is-done <handle>` -- whether the worker's execution has ended (`ready` or
/// `consumed`), without copying buffers, claiming a result, or re-raising a
/// panic.
pub(super) fn builtin_is_done(args: &[ValClos]) -> Settled<ValClos> {
    let handle = args[0].expect_handle("is-done")?;
    Ok(ValClos::bool(handle.sample().has_ended()))
}

/// `poll <handle>` -- non-blocking sample of a concurrent block:
/// `` `running `` `{stdout, stderr, elapsed}` while it runs,
/// `` `stopping `` `{elapsed}` while a cancelled worker finishes teardown,
/// `` `ready `` `{stdout, stderr, elapsed, outcome}` once it has finished with
/// an unclaimed result, or `` `consumed `` `{elapsed}` once its result has been
/// claimed and execution has ended.  A pure observation: a `ready` handle stays
/// to be claimed.
///
/// The running bytes are a cumulative, non-destructive snapshot
/// ([`crate::io::CapturedBytes::peek`]), so a partial poll never steals bytes
/// the worker's drain as it finishes must still see.  A watched handle's
/// buffers stay empty, so a poll on one reports no bytes.  Past the buffer's
/// cap a poll sees the kept prefix; only `await` says what was cut.
///
/// In `ready`, an ordinary failure or the worker's own stop surfaces as
/// `` `err ``; an `exit`, a foreign stop and a panic are re-raised, as `await`
/// raises them.
pub(super) fn builtin_poll(args: &[ValClos], shell: &Shell) -> Settled<ValClos> {
    let handle = args[0].expect_handle("poll")?;
    let snap = handle.snapshot_io();
    let elapsed = snap.elapsed;
    match snap.state {
        Sample::Running(io) => Ok(ValClos::variant(
            "running",
            Some(beside(io, [("elapsed", ValClos::float(elapsed.into()))])),
        )),
        Sample::Stopping => Ok(ValClos::variant("stopping", Some(elapsed_record(elapsed)))),
        Sample::Ready(settle) => {
            let outcome = match settle.end.outcome() {
                Ok(Ok(v)) => Ok(v),
                Ok(Err(e)) => Err(e.fact(shell)),
                Err(halt) => return halt.widen().into_settled(),
            };
            let io: Io = settle.written.map(|retained| retained.bytes.into());
            let fields = [
                ("elapsed", ValClos::float(elapsed.into())),
                ("outcome", outcome_value(outcome)),
            ];
            Ok(ValClos::variant("ready", Some(beside(io, fields))))
        }
        Sample::Consumed => Ok(ValClos::variant("consumed", Some(elapsed_record(elapsed)))),
    }
}

/// `race <handles>` -- wait for the first of several blocks to become ready,
/// claim and stop the rest and drain them within the grace, then replay and
/// conclude the winner as `await` does: when `race` returns, nothing it was
/// given still runs on (within the grace).  A handle claimed by another is
/// skipped for the result; with every one claimed, `race` fails.
pub(super) fn builtin_race(
    args: &[ValClos],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<ValClos> {
    let handles = handles_of(&args[0], "race")?;
    race(&handles, mooring.cleanup_grace, shell)
}

/// `first-settled <handles>` -- the 0-based index of the first handle to
/// become ready: cancel-aware, writing and claiming nothing, so the caller may
/// `await` the one it names.  A handle another caller claimed (`stopping` or
/// `consumed`) is skipped; with every handle claimed, it fails as `await`
/// does.  An empty list is an error.
pub(super) fn builtin_first_settled(args: &[ValClos], shell: &Shell) -> Settled<ValClos> {
    let handles = handles_of(&args[0], "first-settled")?;
    let index = first_settled(&handles, shell)?;
    Ok(ValClos::int(
        index.try_into().expect("an index fits an Int"),
    ))
}

/// The handles in `verb`'s list argument; an empty list is `verb`'s failure.
fn handles_of(list: &ValClos, verb: &str) -> Settled<Vec<HandleInner>> {
    let handles = list
        .as_list(verb)?
        .iter()
        .map(|v| v.expect_handle(verb).cloned())
        .collect::<Result<Vec<_>, _>>()?;
    if handles.is_empty() {
        return Err(Error::new(Reason::State(Box::new(StateFailure::EmptyWait(
            OperationState {
                operation: verb.into(),
            },
        ))))
        .into());
    }
    Ok(handles)
}

/// `io` as a record with more fields, the shape `Ty::extend` gives `poll`'s
/// records: the checker's `poll_variant` is their type.
fn beside<const N: usize>(io: Io, more: [(&str, ValClos); N]) -> ValClos {
    let value = ValClos::from_datum(io);
    let View::Map(m) = value.view() else {
        unreachable!("an Io encodes as a record");
    };
    let fields = m.iter().map(|(k, v)| (k.to_string(), v.into_owned()));
    let more = more.into_iter().map(|(k, v)| (k.to_string(), v));
    ValClos::map(fields.chain(more))
}

/// The closed `[elapsed: Float]` record `poll` carries in its `stopping` and
/// `consumed` arms.
fn elapsed_record(elapsed: std::time::Duration) -> ValClos {
    ValClos::map(vec![(
        "elapsed".to_string(),
        ValClos::float(elapsed.into()),
    )])
}
