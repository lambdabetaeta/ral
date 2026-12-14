//! Claiming a worker's result: how a handle is awaited, raced and joined.
//!
//! A claimed worker behaves as if its block had run where it is awaited: the
//! bytes it wrote are written to the claimer's own streams, then it ends as
//! the block ended, with its value, its failure, its exit or its stop.  A
//! handle's result is claimed once: by an `await`, by a `race` (its winner and
//! every loser), by a `cancel`, or by the handle's owner; a second `await` is
//! a failure, a second `cancel` nothing.  Observations that return data,
//! [`first_settled`] among them, write nothing and claim nothing.

use super::brood::stop_and_drain;
use super::handle::{CompletedHandle, HandleInner, Sample};
use crate::error::Error;
use crate::fact::{OperationState, Reason, StateFailure};
use crate::io::{Retained, Streams};
use crate::ir::ValClos;
use crate::shell::runtime::{Owner, Settled, Shell};
use std::time::Duration;

/// Replay what the worker wrote, in the awaiter's own sinks: stdout, then
/// stderr, then a note for each stream its buffer cut.  A broken pipe is the
/// stop it always is.
fn replay(handle: &HandleInner, written: &Streams<Retained>, shell: &mut Shell) -> Settled<()> {
    shell.write_stdout(&written.stdout.bytes)?;
    shell.write_stderr(&written.stderr.bytes)?;
    for (stream, retained) in written.as_ref().named() {
        if !retained.is_whole() {
            shell.write_stderr(cut_note(&handle.title, stream, retained).as_bytes())?;
        }
    }
    Ok(())
}

/// ral's own account of a stream the worker's buffer cut.
fn cut_note(title: &str, stream: &str, retained: &Retained) -> String {
    format!(
        "note: worker '{title}' wrote {} bytes to {stream}; only the first {} were kept. \
         Redirect the stream inside the block to keep all of it: \
         `spawn {{ cmd > out.log }}`\n",
        retained.total,
        retained.bytes.len()
    )
}

/// `verb`'s refusal of a handle whose result is gone to another claimer.
fn already_claimed(verb: &str) -> Error {
    Error::new(Reason::State(Box::new(StateFailure::WorkerClaimed(
        OperationState {
            operation: verb.into(),
        },
    ))))
}

/// Exact await of a claimed result: replay, then conclude.
fn exact(handle: &HandleInner, settle: CompletedHandle, shell: &mut Shell) -> Settled<ValClos> {
    replay(handle, &settle.written, shell)?;
    settle.end.into_settled()
}

/// One cancel-aware foreground wait, shared by `await`, `race`, a gather's
/// join and `first-settled`: poll the shell first so a pending foreground
/// cancel never claims a ready result, then sweep the handles in list order
/// with `sample` until one is ready: the index of the first ready, or `None`
/// once no handle remains running.
pub(crate) fn first_ready<R>(
    handles: &[HandleInner],
    sample: impl Fn(&HandleInner) -> Sample<R>,
    shell: &Shell,
) -> Settled<Option<(usize, R)>> {
    loop {
        shell.poll()?;
        let mut running = false;
        for (i, handle) in handles.iter().enumerate() {
            match sample(handle) {
                Sample::Ready(value) => return Ok(Some((i, value))),
                Sample::Running(()) => running = true,
                Sample::Stopping | Sample::Consumed => {}
            }
        }
        if !running {
            return Ok(None);
        }
        std::thread::sleep(crate::process::POLL_SLICE);
    }
}

/// [`first_ready`], claiming the first ready result.
fn claim_first(
    handles: &[HandleInner],
    shell: &Shell,
) -> Settled<Option<(usize, CompletedHandle)>> {
    first_ready(handles, HandleInner::claim_ready, shell)
}

/// Block until `handle` finishes, then, if this caller claims it, behave as if
/// its block had run here.  `None` if another claimer has it: the owner's
/// join, which skips such a child.
pub(crate) fn join(handle: &HandleInner, shell: &mut Shell) -> Settled<Option<ValClos>> {
    claim_first(std::slice::from_ref(handle), shell)?
        .map(|(_, settle)| exact(handle, settle, shell))
        .transpose()
}

/// Claim each loose worker in birth order, replay its bytes, and drop its ending.
pub(crate) fn outlive(shell: &mut Shell) -> Settled<()> {
    for entry in shell
        .workers()
        .into_iter()
        .filter(|entry| entry.owner == Owner::Session && !entry.handle.sample().is_claimed())
    {
        let handle = entry.handle;
        if let Some((_, settle)) = claim_first(std::slice::from_ref(&handle), shell)? {
            replay(&handle, &settle.written, shell)?;
        }
    }
    Ok(())
}

/// [`join`], for a caller to whom another claimer is `verb`'s failure.
pub(crate) fn await_handle(
    handle: &HandleInner,
    verb: &str,
    shell: &mut Shell,
) -> Settled<ValClos> {
    join(handle, shell)?.ok_or_else(|| already_claimed(verb).into())
}

/// Claim the first ready of `handles` and stop the rest, draining them within
/// `grace`, then replay and conclude the winner as an `await` does: when it
/// returns, nothing it was given still runs on (within the grace).  A handle
/// claimed by another is skipped for the result; with every one claimed, it
/// fails.
pub(crate) fn race(
    handles: &[HandleInner],
    grace: Duration,
    shell: &mut Shell,
) -> Settled<ValClos> {
    let first = claim_first(handles, shell);
    // Whatever ends the wait, nothing given to `race` runs on past it.
    stop_and_drain(handles, grace);
    let (index, settle) = first?.ok_or_else(|| already_claimed("race"))?;
    exact(&handles[index], settle, shell)
}

/// The index of the first of `handles` to become ready: cancel-aware, writing
/// and claiming nothing, so the caller may await the one it names.  A handle
/// another caller claimed is skipped; with every handle claimed, it fails as
/// an `await` does.
pub(crate) fn first_settled(handles: &[HandleInner], shell: &Shell) -> Settled<usize> {
    let (index, ()) = first_ready(handles, HandleInner::sample, shell)?
        .ok_or_else(|| already_claimed("first-settled"))?;
    Ok(index)
}
