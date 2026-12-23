//! Claiming a worker's result: how a handle is awaited, raced and joined.
//!
//! A result can be claimed at most once. A repeated `await` fails; a repeated
//! `cancel` is a no-op. [`first_settled`] neither claims nor replays output.

use super::group::stop_and_drain;
use super::handle::{CompletedHandle, HandleInner, Sample};
use crate::error::Error;
use crate::fact::{Done, Reason, StateFailure};
use crate::io::{Retained, Streams};
use crate::process::{POLL_SLICE, endings, sleep_past};
use crate::shell::runtime::{End, Owner, Settled, Shell, Value};
use std::borrow::Borrow;
use std::time::Duration;

/// Replay stdout, stderr, then truncation notices to the awaiter's sinks. Each
/// stream's loss goes with its bytes, before the next stream can share a sink.
fn replay(handle: &HandleInner, written: &Streams<Retained>, shell: &mut Shell) -> Settled<()> {
    shell.write_stdout(&written.stdout.bytes)?;
    shell.io.stdout.lose(written.stdout.dropped());
    shell.write_stderr(&written.stderr.bytes)?;
    shell.io.stderr.lose(written.stderr.dropped());
    for (stream, retained) in written.as_ref().named() {
        if !retained.is_whole() {
            shell.write_stderr(cut_note(handle.title(), stream, retained).as_bytes())?;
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

/// ral's own account of a loose worker that failed.
fn failure_note(title: &str, done: &Done) -> Option<String> {
    let place = match done {
        Done::Err(record) => format!(" ({}:{})", record.site.script, record.site.line),
        Done::Exited(1..) | Done::Panic(_) => String::new(),
        Done::Ok(()) | Done::Exited(0) | Done::Stopped(_) => return None,
    };
    Some(format!(
        "note: worker '{title}' {}{place}; nothing awaited it\n",
        done.said()
    ))
}

/// Tell stderr of a loose worker's failure. An unwritable note changes nothing.
fn tell(handle: &HandleInner, end: &End, shell: &mut Shell) {
    if let Some(note) = failure_note(handle.title(), &end.done(shell)) {
        let _ = shell.write_stderr(note.as_bytes());
    }
}

/// `verb`'s refusal of a handle whose result is gone to another claimer.
fn already_claimed(verb: &str) -> Error {
    Error::new(Reason::State(Box::new(StateFailure::WorkerClaimed(
        verb.into(),
    ))))
}

/// Exact await of a claimed result: replay, then conclude.
fn exact(handle: &HandleInner, settle: CompletedHandle, shell: &mut Shell) -> Settled<Value> {
    replay(handle, &settle.written, shell)?;
    settle.end.into_settled()
}

/// Poll for foreground cancellation before each scan. Return the first ready
/// sample in list order, or `None` when no candidate is running.
pub(crate) fn first_ready<R>(
    handles: &[impl Borrow<HandleInner>],
    sample: impl Fn(&HandleInner) -> Sample<R>,
    shell: &Shell,
) -> Settled<Option<(usize, R)>> {
    loop {
        shell.poll()?;
        let seen = endings();
        let mut running = false;
        for (i, handle) in handles.iter().enumerate() {
            match sample(handle.borrow()) {
                Sample::Ready(value) => return Ok(Some((i, value))),
                Sample::Running(()) => running = true,
                Sample::Stopping | Sample::Consumed => {}
            }
        }
        if !running {
            return Ok(None);
        }
        sleep_past(seen, POLL_SLICE);
    }
}

/// [`first_ready`], claiming the first ready result.
fn claim_first(
    handles: &[impl Borrow<HandleInner>],
    shell: &Shell,
) -> Settled<Option<(usize, CompletedHandle)>> {
    first_ready(handles, HandleInner::claim_ready, shell)
}

/// Block until `handle` finishes, then, if this caller claims it, behave as if
/// its block had run here.  `None` if another claimer has it: the owner's
/// join, which skips such a child.
pub(crate) fn join(handle: &HandleInner, shell: &mut Shell) -> Settled<Option<Value>> {
    claim_first(std::slice::from_ref(handle), shell)?
        .map(|(_, settle)| exact(handle, settle, shell))
        .transpose()
}

/// The unclaimed session workers, in birth order.
fn loose(shell: &Shell) -> impl Iterator<Item = HandleInner> + use<> {
    shell
        .workers()
        .into_iter()
        .filter(|entry| entry.owner == Owner::Session && !entry.handle.sample().is_claimed())
        .map(|entry| entry.handle)
}

/// Claim each loose worker, replay its bytes, and tell of its failure.
pub(crate) fn outlive(shell: &mut Shell) -> Settled<()> {
    for handle in loose(shell) {
        if let Some((_, settle)) = claim_first(std::slice::from_ref(&handle), shell)? {
            let replayed = replay(&handle, &settle.written, shell);
            tell(&handle, &settle.end, shell);
            replayed?;
        }
    }
    Ok(())
}

/// [`outlive`] for a halting script: without waiting, claim the loose workers
/// that have ended and tell of their failures, replaying nothing.
pub(crate) fn tell_ended(shell: &mut Shell) {
    for handle in loose(shell) {
        if let Sample::Ready(settle) = handle.claim_ready() {
            tell(&handle, &settle.end, shell);
        }
    }
}

/// [`join`], for a caller to whom another claimer is `verb`'s failure.
pub(crate) fn await_handle(handle: &HandleInner, verb: &str, shell: &mut Shell) -> Settled<Value> {
    join(handle, shell)?.ok_or_else(|| already_claimed(verb).into())
}

/// Claim the first ready handle, stop the remaining unclaimed workers and wait
/// up to `grace` for teardown. Replay and conclude the winner as `await` does.
/// If all handles have been claimed, fail.
pub(crate) fn race(
    handles: &[impl Borrow<HandleInner>],
    grace: Duration,
    shell: &mut Shell,
) -> Settled<Value> {
    let first = claim_first(handles, shell);
    // Stop and drain even if the wait was cancelled.
    stop_and_drain(handles, grace);
    let (index, settle) = first?.ok_or_else(|| already_claimed("race"))?;
    exact(handles[index].borrow(), settle, shell)
}

/// The index of the first of `handles` to become ready: cancel-aware, writing
/// and claiming nothing, so the caller may await the one it names.  A handle
/// another caller claimed is skipped; with every handle claimed, it fails as
/// an `await` does.
pub(crate) fn first_settled(handles: &[impl Borrow<HandleInner>], shell: &Shell) -> Settled<usize> {
    let (index, ()) = first_ready(handles, HandleInner::sample, shell)?
        .ok_or_else(|| already_claimed("first-settled"))?;
    Ok(index)
}
