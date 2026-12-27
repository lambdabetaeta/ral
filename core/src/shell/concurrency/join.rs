//! Claiming a worker's result: how a handle is awaited, raced and joined.
//!
//! A result can be claimed at most once. A repeated `await` fails; a repeated
//! `cancel` is a no-op. [`first_settled`] neither claims nor replays output.

use super::group::stop_and_drain;
use super::handle::{CompletedHandle, HandleInner, Sample};
use crate::error::Error;
use crate::fact::{Reason, StandardStream, StateFailure};
use crate::io::Streams;
use crate::process::{POLL_SLICE, endings, sleep_past};
use crate::shell::runtime::{End, Settled, Shell, Value};
use std::borrow::Borrow;
use std::time::Duration;

/// `verb`'s refusal of a handle whose result is gone to another claimer.
fn already_claimed(verb: &str) -> Error {
    Error::new(Reason::State(Box::new(StateFailure::WorkerClaimed(
        verb.into(),
    ))))
}

/// Exact await of a claimed result: replay stdout, then stderr, to the
/// awaiter's sinks, then conclude. Each stream's loss goes with its bytes,
/// before the next stream can share a sink. A cut stream fails a block that
/// returned; beside any other ending it is a note.
fn exact(handle: &HandleInner, settle: CompletedHandle, shell: &mut Shell) -> Settled<Value> {
    let (Streams { stdout, stderr }, mut end) = (settle.written, settle.end);
    shell.write_stdout(&stdout.bytes)?;
    shell.io.stdout.lose(stdout.dropped());
    shell.write_stderr(&stderr.bytes)?;
    shell.io.stderr.lose(stderr.dropped());
    for (stream, written) in [
        (StandardStream::Stdout, stdout),
        (StandardStream::Stderr, stderr),
    ] {
        if written.is_whole() {
            continue;
        }
        let cut = Reason::State(Box::new(StateFailure::WorkerCut {
            title: handle.title().into(),
            stream,
            written: written.total.into(),
            kept: written.bytes.len().into(),
        }));
        if matches!(end, End::Ok(_)) {
            end = End::Err(Error::new(cut));
        } else {
            let note = format!("note: {cut}; {}\n", cut.advice().join("; "));
            // An unwritable note does not displace the ending.
            let _ = shell.write_stderr(note.as_bytes());
        }
    }
    end.into_settled()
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
    let (index, settle) = claim_first(handles, shell)?.ok_or_else(|| already_claimed("race"))?;
    for handle in handles {
        handle.borrow().claim_and_mute();
    }
    stop_and_drain(handles, grace);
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
