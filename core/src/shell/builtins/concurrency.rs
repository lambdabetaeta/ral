//! Builtins for starting, observing and claiming concurrent work.

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;

use crate::error::Error;
use crate::fact::{Io, Reason, StateFailure};
use crate::shell::concurrency::{
    Birth, HandleInner, Sample, await_handle, first_settled, race, spawn_child,
};
use crate::shell::evaluator::machine;
use crate::shell::runtime::End;
use crate::shell::runtime::{Mooring, Settled, Shell, Value, View, outcome_value};
#[cfg(unix)]
use crate::{fact::InvalidCause, shell::concurrency::legible_title};

// ── watch ────────────────────────────────────────────────────────────────

/// `watch <label> <thunk>` -- spawn a concurrent block whose output lines
/// surface live to the host, each labelled.
///
/// Lines go to the session's deferred sink, outliving the spawning run. Stderr
/// uses `label:err`. Without a sink, lines are dropped. `await` has no buffered
/// bytes to replay.
pub(super) fn builtin_watch(
    args: &[Value],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let label = args[0].as_str("watch")?;
    args[1].expect_block("watch")?;
    let body = args[1].clone();
    Ok(Value::handle(spawn_child(
        mooring,
        shell,
        Birth::Watch { label },
        move |mooring, child| machine::apply_owned(body, Vec::new(), mooring, child),
    )?))
}

// ── detach ───────────────────────────────────────────────────────────────

/// `detach <desc> <program> <args>` -- return a receipt for a process
/// double-forked outside session teardown and reparented to init.
#[cfg(unix)]
pub(super) fn builtin_detach(
    args: &[Value],
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Value> {
    let desc = legible_title(&args[0], "detach")?;
    let program = args[1].as_str("detach")?;
    if program.is_empty() {
        return Err(Error::invalid("detach", InvalidCause::Empty).into());
    }
    let argv = args[2]
        .as_list("detach")?
        .iter()
        .cloned()
        .collect::<Vec<_>>();
    crate::shell::exec::detach(desc, program, &argv, mooring, shell)
}

// ── eliminators and observations ────────────────────────────────────────

/// `cancel <handle>` -- claim a concurrent block and stop it and everything it
/// started; nothing if its result was already claimed.
pub(super) fn builtin_cancel(args: &[Value]) -> Settled<Value> {
    args[0].expect_handle("cancel")?.claim_and_stop();
    Ok(Value::UNIT)
}

/// `workers` -- first-order rows for live and retained workers.
pub(super) fn builtin_workers(shell: &Shell) -> Value {
    Value::list(
        shell
            .workers()
            .iter()
            .filter_map(|e| shell.worker_row(e).map(|row| Value::from(row.ral_record())))
            .collect(),
    )
}

/// `await <handle>` -- wait for a concurrent block, claim it, and behave as if
/// it had run here: the bytes the worker wrote go to the awaiter's own
/// streams, then it ends as the block ended, with its value, its failure, its
/// exit or its stop.
pub(super) fn builtin_await(args: &[Value], shell: &mut Shell) -> Settled<Value> {
    let handle = args[0].expect_handle("await")?;
    await_handle(handle, "await", shell)
}

/// `is-done <handle>` -- whether the worker's execution has ended (`ready` or
/// `consumed`), without copying buffers, claiming a result, or re-raising a
/// panic.
pub(super) fn builtin_is_done(args: &[Value]) -> Settled<Value> {
    let handle = args[0].expect_handle("is-done")?;
    Ok(Value::bool(handle.sample().has_ended()))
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
pub(super) fn builtin_poll(args: &[Value], shell: &Shell) -> Settled<Value> {
    let handle = args[0].expect_handle("poll")?;
    let snap = handle.snapshot_io();
    let elapsed = snap.elapsed;
    match snap.state {
        Sample::Running(io) => Ok(Value::variant(
            "running",
            Some(beside(io, [("elapsed", Value::float(elapsed.into()))])),
        )),
        Sample::Stopping => Ok(Value::variant("stopping", Some(elapsed_record(elapsed)))),
        Sample::Ready(settle) => {
            let outcome = match settle.end {
                End::Ok(value) => Ok(value),
                End::Err(error) => Err(error.fact(shell)),
                halt => return halt.into_settled(),
            };
            let io: Io = settle.written.map(|retained| retained.bytes.into());
            let fields = [
                ("elapsed", Value::float(elapsed.into())),
                ("outcome", outcome_value(outcome)),
            ];
            Ok(Value::variant("ready", Some(beside(io, fields))))
        }
        Sample::Consumed => Ok(Value::variant("consumed", Some(elapsed_record(elapsed)))),
    }
}

/// `race <handles>` -- wait for the first of several blocks to become ready,
/// claim and stop the remaining unclaimed workers, and wait up to the grace
/// for teardown. Replay and conclude the winner as `await` does. Already
/// claimed handles are skipped when selecting a winner; if there is no
/// unclaimed result, `race` fails.
pub(super) fn builtin_race(args: &[Value], mooring: &Mooring, shell: &mut Shell) -> Settled<Value> {
    let handles = handles_of(&args[0], "race")?;
    race(&handles, mooring.cleanup_grace, shell)
}

/// `first-settled <handles>` -- the 0-based index of the first handle to
/// become ready: cancel-aware, writing and claiming nothing, so the caller may
/// `await` the one it names.  A handle another caller claimed (`stopping` or
/// `consumed`) is skipped; with every handle claimed, it fails as `await`
/// does.  An empty list is an error.
pub(super) fn builtin_first_settled(args: &[Value], shell: &Shell) -> Settled<Value> {
    let handles = handles_of(&args[0], "first-settled")?;
    let index = first_settled(&handles, shell)?;
    Ok(Value::int(index.try_into().expect("an index fits an Int")))
}

/// The handles in `verb`'s list argument; an empty list is `verb`'s failure.
fn handles_of<'a>(list: &'a Value, verb: &str) -> Settled<Vec<&'a HandleInner>> {
    let handles = list
        .as_list(verb)?
        .iter()
        .map(|v| v.expect_handle(verb))
        .collect::<Result<Vec<_>, _>>()?;
    if handles.is_empty() {
        return Err(Error::new(Reason::State(Box::new(StateFailure::EmptyWait(
            verb.into(),
        ))))
        .into());
    }
    Ok(handles)
}

/// `io` as a record with more fields, the shape `Ty::extend` gives `poll`'s
/// records: the checker's `poll_variant` is their type.
fn beside<const N: usize>(io: Io, more: [(&str, Value); N]) -> Value {
    let value = Value::from_datum(io);
    let View::Map(m) = value.view() else {
        unreachable!("an Io encodes as a record");
    };
    let fields = m.iter().map(|(k, v)| (k.to_string(), v.clone()));
    let more = more.into_iter().map(|(k, v)| (k.to_string(), v));
    Value::map(fields.chain(more))
}

/// The closed `[elapsed: Float]` record `poll` carries in its `stopping` and
/// `consumed` arms.
fn elapsed_record(elapsed: std::time::Duration) -> Value {
    Value::map(vec![("elapsed".to_string(), Value::float(elapsed.into()))])
}
