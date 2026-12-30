//! Redirects replace shell-local streams without changing process descriptors.
//! File targets resolve against scoped cwd and open through grant-checked handles.

use crate::authority::policy::FsOp;
use crate::fact::{InvalidCause, IoOperation, IoSubject, Observation, PathIoLeaf, Read, Write};
use crate::io::{IoPatch, Sink, Source, SourceReader};
use crate::path::{
    Kind, Located, Reading, StagedWrite, Streamed, Streaming, Trace, Visibility, Vouched, Writing,
    open_discard,
};
use crate::process::{Cancellation, Scope};
use crate::shell::runtime::{
    Break, Bytes, Error, Mooring, Observed, Settled, Shell, Value, WriteOutcome,
};
use crate::source::Span;
use crate::sync::LockExt;
use crate::syntax::{Redirects, StderrTarget, StdinSource, WriteMode};
use crate::text::quote_native;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Seek as _, Write as _};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, Mutex};

/// Commit staged writes on success and abort them on a break or a stop. On panic,
/// restore streams and discard staged writes without observations.
///
/// External redirects are installed inside audit capture, excluding redirected
/// bytes from the command's record.
pub(crate) fn with_redirects(
    redirects: &Redirects<String>,
    span: Option<Span>,
    mooring: &Mooring,
    shell: &mut Shell,
    body: impl FnOnce(&mut Shell) -> Settled<Value>,
) -> Settled<Value> {
    if redirects.is_empty() {
        return body(shell);
    }
    let state = RedirectState::install(redirects, span, mooring, shell)?;
    match catch_unwind(AssertUnwindSafe(|| body(shell))) {
        Ok(Ok(value)) => state.commit(mooring, shell).map(|()| value),
        Ok(Err(b)) => {
            state.abort(mooring, shell);
            Err(b)
        }
        Err(payload) => {
            state.abandon(shell);
            resume_unwind(payload)
        }
    }
}

/// An installed redirect must be ended with `commit`, `abort`, or `abandon`
/// to restore the previous streams.
pub(crate) struct RedirectState {
    prior: IoPatch,
    writes: Vec<PendingWrite>,
    /// The source span attached to redirect observations.
    span: Option<Span>,
}

impl RedirectState {
    /// Install streams after all opens succeed. On failure, abort opened writes.
    pub(crate) fn install(
        redirects: &Redirects<String>,
        span: Option<Span>,
        mooring: &Mooring,
        shell: &mut Shell,
    ) -> Settled<Self> {
        shell.at_site("redirect", span, |shell| {
            let mut writes = Vec::new();
            match open_targets(redirects, mooring, shell, &mut writes) {
                Ok(patch) => Ok(Self {
                    prior: shell.io.swap(patch),
                    writes,
                    span,
                }),
                Err(b) => {
                    abort_writes(writes, mooring, shell);
                    Err(b.locate("redirect", span, shell))
                }
            }
        })
    }

    /// Restore the streams, then publish every write, or none under a stop:
    /// a program may end well on the signal that cut it short.  Returns the
    /// stop or the first publish failure.
    pub(crate) fn commit(self, mooring: &Mooring, shell: &mut Shell) -> Settled<()> {
        let Self {
            prior,
            writes,
            span,
        } = self;
        restore_streams(prior, shell);
        shell.at_site("redirect", span, |shell| {
            let settled = match shell.poll() {
                Ok(()) => commit_writes(writes, mooring, shell),
                stopped => {
                    abort_writes(writes, mooring, shell);
                    stopped
                }
            };
            settled.map_err(|b| b.locate("redirect", span, shell))
        })
    }

    /// Restore the streams, then abort every write.
    pub(crate) fn abort(self, mooring: &Mooring, shell: &mut Shell) {
        let Self {
            prior,
            writes,
            span,
        } = self;
        restore_streams(prior, shell);
        shell.at_site("redirect", span, |shell| {
            abort_writes(writes, mooring, shell);
        });
    }

    /// For a panic: restore the streams and drop the writes unobserved.
    /// Dropping an atomic write unlinks its staging file.
    pub(crate) fn abandon(self, shell: &mut Shell) {
        restore_streams(self.prior, shell);
    }
}

/// Flush and close replaced sinks before settling writes.
fn restore_streams(prior: IoPatch, shell: &mut Shell) {
    let own = shell.io.swap(prior);
    for mut sink in [own.stdout, own.stderr].into_iter().flatten() {
        let _ = sink.flush(&shell.scope);
    }
}

/// Settle all writes and return the first publication failure.
fn commit_writes(writes: Vec<PendingWrite>, mooring: &Mooring, shell: &mut Shell) -> Settled<()> {
    let mut first_failure = Ok(());
    for write in writes {
        let settled = write.settle(Fate::Commit, Some(mooring), shell);
        first_failure = first_failure.and(settled);
    }
    first_failure
}

fn abort_writes(writes: Vec<PendingWrite>, mooring: &Mooring, shell: &mut Shell) {
    for write in writes {
        let aborted = write.settle(Fate::Abort, Some(mooring), shell);
        debug_assert!(aborted.is_ok(), "an abort publishes nothing");
    }
}

// ── Opening ─────────────────────────────────────────────────────────────

/// Check paired outputs before opening any stream. Open in stdin, stdout,
/// stderr order and retain each opened write for settlement on later failure.
fn open_targets(
    redirects: &Redirects<String>,
    mooring: &Mooring,
    shell: &mut Shell,
    writes: &mut Vec<PendingWrite>,
) -> Settled<IoPatch> {
    check_outputs(redirects, mooring, shell)?;
    let stdin = (redirects.stdin.as_ref())
        .map(|stdin| open_stdin_source(stdin, mooring, shell))
        .transpose()?;
    let stdout = (redirects.stdout.as_ref())
        .map(|(mode, path)| open_output_sink(path, *mode, mooring, shell, writes))
        .transpose()?;
    let stderr = match &redirects.stderr {
        Some(StderrTarget::File(mode, path)) => {
            Some(open_output_sink(path, *mode, mooring, shell, writes)?)
        }
        // `2>&1` uses the effective stdout.
        Some(StderrTarget::Stdout) => {
            Some(stdout.clone().unwrap_or_else(|| shell.io.stdout.clone()))
        }
        None => None,
    };
    Ok(IoPatch {
        stdin,
        stdout,
        stderr,
    })
}

/// Record the file read before the body starts.
fn open_stdin_source(
    stdin: &StdinSource<String>,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<Source> {
    let reader = match stdin {
        StdinSource::File(path) => {
            let rp = shell.resolve(path);
            let file = if rp.is_direct_discard() {
                open_discard()
            } else {
                let located = shell.locate::<Reading>(&rp)?;
                opened(&shell.scope, located, Located::read)?
            }
            .map_err(io_error(IoOperation::Open, path))?;
            shell.observe(Some(mooring), Observed::Read(Read { path: path.clone() }));
            SourceReader::file(file)
        }
        StdinSource::Here(word) => {
            SourceReader::from_bytes(word.as_bytes().to_vec()).map_err(|error| {
                crate::process::launch::prepare_io(
                    crate::fact::PrepareStep::Stream(crate::fact::StandardStream::Stdin),
                    &error,
                )
                .with_context("preparing a here-string")
            })?
        }
    };
    Ok(Source::Reader(reader))
}

/// Open the target; a FIFO waits for its other end until `scope` stops it.
fn opened<A, T>(
    scope: &Scope,
    located: Located<A>,
    open: impl Fn(&Located<A>) -> io::Result<T> + Send + 'static,
) -> Result<io::Result<T>, Cancellation>
where
    A: Vouched + Send + 'static,
    T: Send + 'static,
{
    if located.stat().is_some_and(|stat| stat.kind == Kind::Other) {
        crate::io::open_stoppable(scope, move || open(&located))
    } else {
        Ok(open(&located))
    }
}

/// Before opening either output, check both grants and reject two paths to
/// the same file. Use `2>&1` to share stdout.
///
/// Locate each target again at open: opening stdout may block while stderr's
/// target changes.
fn check_outputs(
    redirects: &Redirects<String>,
    mooring: &Mooring,
    shell: &mut Shell,
) -> Settled<()> {
    let (Some((out_mode, out)), Some(StderrTarget::File(err_mode, err))) =
        (&redirects.stdout, &redirects.stderr)
    else {
        return Ok(());
    };
    let stdout = observing_failure(out, *out_mode, Some(mooring), shell, |shell| {
        locate_output(out, shell)
    })?;
    observing_failure(err, *err_mode, Some(mooring), shell, |shell| {
        match (stdout, locate_output(err, shell)?) {
            (Some(stdout), Some(stderr)) if stdout.same_file(&stderr) => {
                Err(Error::invalid("redirect", InvalidCause::SharedOutput(err.clone())).into())
            }
            _ => Ok(()),
        }
    })
}

/// The object a write to `path` is judged on, `None` for the discard device.
fn locate_output(path: &str, shell: &mut Shell) -> Settled<Option<Located<Writing>>> {
    let rp = shell.resolve(path);
    if rp.is_direct_discard() {
        return Ok(None);
    }
    shell.locate(&rp).map(Some)
}

/// Record failures that occur before a write can be settled.
fn observing_failure<T>(
    path: &str,
    mode: WriteMode,
    mooring: Option<&Mooring>,
    shell: &mut Shell,
    attempt: impl FnOnce(&mut Shell) -> Settled<T>,
) -> Settled<T> {
    attempt(shell).inspect_err(|_| {
        let failed = Write {
            path: path.to_owned(),
            mode,
            outcome: WriteOutcome::Failed,
            new_bytes: None,
            old_bytes: None,
        };
        shell.observe(mooring, Observed::Write(failed));
    })
}

fn open_output_sink(
    path: &str,
    mode: WriteMode,
    mooring: &Mooring,
    shell: &mut Shell,
    writes: &mut Vec<PendingWrite>,
) -> Settled<Sink> {
    let heard = shell.listening(Some(mooring));
    let (writer, write) = observing_failure(path, mode, Some(mooring), shell, |shell| {
        open_write_target(path, mode, heard, shell)
    })?;
    writes.extend(write);
    Ok(Sink::File(Arc::new(writer)))
}

/// Open a write target: the handle to write through, and the write to
/// settle afterwards, `None` for the discard device.
///
/// `>` onto a regular file is staged beside it; everything else streams.  If
/// `heard`, the before-image is read before a streaming `>` truncates.
fn open_write_target(
    path: &str,
    mode: WriteMode,
    heard: bool,
    shell: &mut Shell,
) -> Settled<(File, Option<PendingWrite>)> {
    let Some(located) = locate_output(path, shell)? else {
        return Ok((
            open_discard().map_err(io_error(IoOperation::Open, path))?,
            None,
        ));
    };
    let streaming = match mode {
        WriteMode::Append => Some(Streaming::Append),
        WriteMode::Stream => Some(Streaming::Truncate),
        // Non-regular targets must be written through their existing handles.
        WriteMode::Write => located
            .stat()
            .is_some_and(|s| s.kind != Kind::File)
            .then_some(Streaming::Truncate),
    };
    let mut handle = match streaming {
        Some(access) => WriteHandle::Stream(
            opened(&shell.scope, located, move |located| {
                located.open_streaming(access)
            })?
            .map_err(io_error(IoOperation::Open, path))?,
        ),
        None => WriteHandle::Atomic(
            located
                .stage(Visibility::Public)
                .map_err(io_error(IoOperation::Stage, path))?,
        ),
    };
    let writer = handle
        .file()
        .try_clone()
        .map_err(io_error(IoOperation::Duplicate, path))?;
    let before = if heard {
        handle.before_image(shell)
    } else {
        None
    };
    if let (WriteHandle::Stream(streamed), Some(Streaming::Truncate)) = (&handle, streaming) {
        streamed
            .truncate()
            .map_err(io_error(IoOperation::Write, path))?;
    }
    let write = PendingWrite {
        path: path.to_owned(),
        // The body may `cd` before the write settles.
        dir: crate::path::shown(shell.cwd()),
        mode,
        handle,
        before,
    };
    Ok((writer, Some(write)))
}

// ── Settling ────────────────────────────────────────────────────────────

/// How a redirect ends for its writes.
enum Fate {
    /// Publish each atomic write onto its target.
    Commit,
    /// Drop each atomic write, leaving its target unchanged.
    Abort,
}

struct PendingWrite {
    path: String,
    dir: String,
    mode: WriteMode,
    handle: WriteHandle,
    /// The target's content before the write, read only if someone listens.
    before: Option<Vec<u8>>,
}

impl PendingWrite {
    /// Observe the write outcome; return any publication failure.
    fn settle(self, fate: Fate, mooring: Option<&Mooring>, shell: &mut Shell) -> Settled<()> {
        let Self {
            path,
            dir,
            mode,
            mut handle,
            before,
        } = self;
        // Publishing consumes the staged write, so read it first.
        let after = if shell.listening(mooring) {
            handle.after_image(shell)
        } else {
            None
        };
        let (outcome, published) = match (handle, fate) {
            (WriteHandle::Atomic(_), Fate::Abort) => (WriteOutcome::Aborted, Ok(())),
            (WriteHandle::Atomic(staged), Fate::Commit) => match staged.replace() {
                Ok(()) => (WriteOutcome::Committed, Ok(())),
                Err(e) => (WriteOutcome::Failed, Err(e)),
            },
            // Streamed writes are already visible.
            (WriteHandle::Stream(_), _) => (WriteOutcome::Committed, Ok(())),
        };
        let published = published.map_err(io_error(IoOperation::Write, &path));
        // Include images only for writes that landed.
        let landed = outcome == WriteOutcome::Committed;
        let image = |bytes: Option<Vec<u8>>| bytes.filter(|_| landed).map(Bytes::from);
        let write = Write {
            path,
            mode,
            outcome,
            new_bytes: image(after),
            old_bytes: image(before),
        };
        if shell.listening(mooring) {
            let seen = shell.observation(Observed::Write(write));
            shell.observe_stamped(mooring, Observation { dir, ..seen });
        }
        Ok(published?)
    }
}

enum WriteHandle {
    /// `>` onto a regular file: a staging file beside it, renamed over it on
    /// publish and unlinked on drop.
    Atomic(StagedWrite),
    /// Everything else: bytes land as they are written.
    Stream(Streamed),
}

impl WriteHandle {
    /// The file the writer's handle is cloned from, sharing its offset.
    fn file(&mut self) -> &mut File {
        match self {
            Self::Atomic(staged) => staged.file(),
            Self::Stream(streamed) => streamed.file(),
        }
    }

    /// The target, as the grant judges a read of it.
    fn trace(&self) -> &Trace {
        match self {
            Self::Atomic(staged) => staged.target().trace(),
            Self::Stream(streamed) => streamed.trace(),
        }
    }

    /// The target's content before the write: empty if the write creates
    /// it, `None` if the grant forbids reading it, it has no reader, or it
    /// exceeds [`IMAGE_CAP`].
    fn before_image(&mut self, shell: &Shell) -> Option<Vec<u8>> {
        if !shell.admits_fs(FsOp::Read, self.trace()) {
            return None;
        }
        match self {
            Self::Atomic(staged) => match staged.target().stat() {
                None => Some(Vec::new()),
                Some(s) if s.kind == Kind::File => read_image(&mut staged.target().read().ok()?),
                Some(_) => None,
            },
            Self::Stream(streamed) if streamed.created() => Some(Vec::new()),
            Self::Stream(streamed) => read_image(streamed.reader()?),
        }
    }

    /// Read the written object through its handle; the name may now refer
    /// to a different object.
    fn after_image(&mut self, shell: &Shell) -> Option<Vec<u8>> {
        match self {
            // The staging file is shell-owned; reading it does not read the target.
            Self::Atomic(staged) => read_image(staged.file()),
            Self::Stream(streamed) if shell.admits_fs(FsOp::Read, streamed.trace()) => {
                read_image(streamed.reader()?)
            }
            Self::Stream(_) => None,
        }
    }
}

/// Maximum file size for an audit image.
const IMAGE_CAP: usize = 64 * 1024;

/// All of `file` from its start, or `None` if it exceeds [`IMAGE_CAP`], even
/// while another process writes it.
fn read_image(file: &mut File) -> Option<Vec<u8>> {
    // A writer may share the offset: leave it be, or at the end.
    if file.metadata().ok()?.len() > IMAGE_CAP as u64 {
        return None;
    }
    file.rewind().ok()?;
    let image = crate::io::read_bounded(&mut *file, IMAGE_CAP);
    let _ = file.seek(io::SeekFrom::End(0));
    image.ok()?
}

// ── Host writes ─────────────────────────────────────────────────────────

static EDITS: Mutex<()> = Mutex::new(());

impl Shell {
    /// Replace the text `seen` in `path` by `new`, as `>` would: follow symlinks,
    /// preserve owner and mode (and the group where permitted), and sync before
    /// rename. Just before the rename the file must still hold `seen`. The `write`
    /// goes to the audit trail alone, the host that asked showing its own.
    ///
    /// # Errors
    /// The file has changed; or the open, the write, or the publish fails.
    pub fn atomic_rewrite(&mut self, path: &str, seen: &[u8], new: &[u8]) -> Settled<()> {
        let heard = self.listening(None);
        let (mut writer, write) = observing_failure(path, WriteMode::Write, None, self, |shell| {
            open_write_target(path, WriteMode::Write, heard, shell)
        })?;
        // Synced here, so that the look comes last but for the rename.
        let written = (writer.write_all(new))
            .and_then(|()| crate::path::sync_file(&writer))
            .map_err(io_error(IoOperation::Write, path));
        drop(writer);
        // In this process no other edit comes between the look and the rename.
        let _turn = EDITS.lock_ignore_poison();
        let target = write.as_ref().map(|write| write.handle.trace());
        let written = (written.map_err(Break::from))
            .and_then(|()| self.still_holds(path, seen, target))
            // A stop in force publishes nothing, as at a redirect's commit.
            .and_then(|()| self.poll());
        let fate = if written.is_ok() {
            Fate::Commit
        } else {
            Fate::Abort
        };
        let settled = write.map_or(Ok(()), |write| write.settle(fate, None, self));
        written?;
        settled
    }

    /// Whether `path` still leads to `target`, and that to the text `seen`.
    fn still_holds(&mut self, path: &str, seen: &[u8], target: Option<&Trace>) -> Settled<()> {
        let rp = self.resolve(path);
        let located = self.locate::<Reading>(&rp)?;
        let look = || {
            // A FIFO put in the file's place would be waited for.
            if target.is_none_or(|target| target.real() == located.trace().real())
                && located.stat().is_some_and(|stat| stat.kind == Kind::File)
                && crate::io::read_bounded(located.read()?, seen.len())?
                    .is_some_and(|now| now == seen)
            {
                return Ok(());
            }
            Err(io::Error::other(PathIoLeaf::ChangedSinceRead))
        };
        look().map_err(|e| io_error(IoOperation::Write, path)(e).into())
    }
}

fn io_error(operation: IoOperation, name: &str) -> impl Fn(io::Error) -> Error + '_ {
    move |e| {
        Error::io(
            operation,
            IoSubject::Path(quote_native(OsStr::new(name))),
            &e,
        )
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
