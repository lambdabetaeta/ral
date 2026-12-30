//! Byte output for a pipeline stage.

use super::edge::Edge;
use super::{Streams, blocking};
use crate::data::datum::{Datum, exact_keys, field, record_map};
use crate::data::{Bytes, FOValue};
use crate::error::Error;
use crate::fact::{Count, DecodeCause, DecodeFailure, StateFailure};
use crate::process::{CancelCause, Cancellation, Scope, ScopeNode, SessionScope, TEARDOWN_GRACE};
use crate::sync::LockExt as _;
use std::io;
#[cfg(unix)]
use std::os::fd::AsFd;
use std::sync::{Arc, Mutex};
#[cfg(windows)]
use {
    std::fs::File,
    std::io::Write,
    std::mem::ManuallyDrop,
    std::os::windows::io::{AsRawHandle, FromRawHandle as _},
    windows_sys::Win32::{Foundation::ERROR_INVALID_HANDLE, System::Console::GetConsoleMode},
};

/// Default capture limit in bytes. Excess bytes are counted and discarded.
pub(crate) const SINK_BUFFER_CAP: usize = 16 * 1024 * 1024;

/// A bounded prefix and total byte count. Truncation is reported to the
/// consumer, not as a write error.
#[derive(Debug)]
pub struct CapturedBytes {
    bytes: Mutex<Retained>,
    cap: usize,
}

impl Default for CapturedBytes {
    fn default() -> Self {
        Self::new(SINK_BUFFER_CAP)
    }
}

impl CapturedBytes {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            bytes: Mutex::default(),
            cap,
        }
    }

    /// Drain the prefix without resetting the total. Take the final capture
    /// after all writers have joined.
    pub(crate) fn take(&self) -> Retained {
        let mut g = self.bytes.lock_ignore_poison();
        Retained {
            bytes: std::mem::take(&mut g.bytes),
            total: g.total,
            file: None,
        }
    }

    /// Copy the prefix and the total without draining. Successive peeks overlap.
    pub(crate) fn peek(&self) -> Retained {
        self.bytes.lock_ignore_poison().clone()
    }

    /// Count every byte; retain up to `cap`, and nothing past a loss, so what
    /// is kept is a prefix.
    pub(crate) fn append(&self, bytes: &[u8]) {
        let mut g = self.bytes.lock_ignore_poison();
        let room = if g.is_whole() {
            self.cap.saturating_sub(g.bytes.len())
        } else {
            0
        };
        g.total += bytes.len() as u64;
        g.bytes.extend_from_slice(&bytes[..bytes.len().min(room)]);
    }

    /// Count `n` bytes that never arrived.
    fn lose(&self, n: u64) {
        self.bytes.lock_ignore_poison().total += n;
    }
}

/// What a capture kept of a stream: an exact prefix, and how many bytes were
/// written in all.  The prefix is whole iff its length is the total.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Retained {
    pub bytes: Vec<u8>,
    pub total: u64,
    /// The file on the engine's machine that holds the prefix, by
    /// [`Run::keep_over`](crate::protocol::Run::keep_over).
    pub file: Option<String>,
}

impl Datum for Retained {
    fn encode(self) -> FOValue {
        record_map(vec![
            ("bytes".into(), FOValue::Bytes { value: self.bytes }),
            ("total".into(), Count::from(self.total).encode()),
            ("file".into(), self.file.encode()),
        ])
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["bytes", "total", "file"])?;
        let bytes: Bytes = field(v, "bytes")?;
        let total: Count = field(v, "total")?;
        if bytes.len() as u64 > total.to_u64() {
            return Err(DecodeFailure::new(DecodeCause::CaptureOverrun {
                kept: bytes.len().into(),
                total,
            }));
        }
        Ok(Self {
            bytes: bytes.into_vec(),
            total: total.to_u64(),
            file: field(v, "file")?,
        })
    }
}

impl Retained {
    /// The bytes written past the prefix.
    pub fn dropped(&self) -> u64 {
        self.total.saturating_sub(self.bytes.len() as u64)
    }

    pub fn is_whole(&self) -> bool {
        self.dropped() == 0
    }

    /// The bytes as a value.
    ///
    /// # Errors
    /// The capture dropped bytes past its limit, so it has no value.
    pub fn whole(self) -> Result<Vec<u8>, Error> {
        if self.is_whole() {
            Ok(self.bytes)
        } else {
            Err(Error::new(StateFailure::CaptureLimit(
                SINK_BUFFER_CAP.into(),
            )))
        }
    }
}

/// The byte streams captured under [`RunIo::Capture`](super::RunIo::Capture), carried onto
/// the protocol [`Report`](crate::protocol::Report) with their totals.
pub type Captured = Streams<Retained>;

/// Shared between writers and their eventual reader: writers run on pump and
/// worker threads, the reader on the eval thread after they join.
pub type ByteBuffer = Arc<CapturedBytes>;

/// What a `Sink::Watch` hands each line of its stream.
pub type LineFn = Arc<dyn Fn(&Scope, &[u8]) -> io::Result<()> + Send + Sync>;

/// A longer watched line is handed on in pieces.
const LINE_CAP: usize = 64 * 1024;

/// Where a pipeline stage's byte output goes. Clones share their destination,
/// a watched stream's partial line included.
#[derive(Clone)]
pub enum Sink {
    /// The inherited fd 1.
    Stdout,
    /// The inherited fd 2, and the default `Io::stderr`.
    Stderr,
    /// Redirect target. Clones share the file offset.
    File(Arc<std::fs::File>),
    /// In-memory capture, as under `let x = cmd` or a spawned handle.
    Buffer(ByteBuffer),
    /// A prompt hook's stdout: kept as a `Buffer` is, but what the hook returns
    /// is shown on ral's terminal, so it takes that terminal's colour.
    Prompt(ByteBuffer),
    /// Both branches in order; a failure on the first skips the second.
    Tee(Box<Self>, Box<Self>),
    /// A watched worker's stream: each whole line, terminator cut, is handed
    /// to `line`. `pending` holds the stream's one partial line, which every
    /// clone continues and `flush_pending` later emits.
    Watch {
        line: LineFn,
        pending: Arc<Mutex<Vec<u8>>>,
    },
    /// An interior pipe. The parent keeps the read end open; writing to a
    /// dead edge stops the owning stage.
    Pipe {
        writer: Arc<os_pipe::PipeWriter>,
        edge: Arc<Edge>,
        stage: ScopeNode,
    },
}

/// Write failure. A dead edge stops its stage; `BrokenPipe` reports a closed
/// reader on a pipe outside the pipeline's control.
#[derive(Debug)]
pub(crate) enum WriteFault {
    Stopped(Cancellation),
    BrokenPipe,
    Io(io::Error),
}

impl From<io::Error> for WriteFault {
    fn from(e: io::Error) -> Self {
        if let Some(stop) = e.get_ref().and_then(|e| e.downcast_ref::<Cancellation>()) {
            return Self::Stopped(stop.clone());
        }
        match e.kind() {
            io::ErrorKind::BrokenPipe => Self::BrokenPipe,
            _ => Self::Io(e),
        }
    }
}

impl From<Cancellation> for WriteFault {
    fn from(c: Cancellation) -> Self {
        Self::Stopped(c)
    }
}

/// Why a write that may block failed. On Windows an aborted write may have
/// delivered an unknown prefix: report cancellation or error, never retry.
#[cfg_attr(unix, allow(unused_variables, reason = "Unix waits in slices"))]
fn fault(scope: &Scope, e: io::Error) -> WriteFault {
    #[cfg(windows)]
    if super::aborted(&e) {
        return match scope.poll() {
            Err(stop) => WriteFault::Stopped(stop),
            Ok(()) => WriteFault::Io(io::Error::other(crate::fact::IoCause::new(
                crate::fact::IoLeaf::WriteAbortedUnknownPrefix((&e).into()),
            ))),
        };
    }
    e.into()
}

/// Poll the current scope before each chunk. Check for a dead edge after
/// each attempt so the sentinel can receive the write.
fn write_sliced(
    w: &os_pipe::PipeWriter,
    edge: &Edge,
    stage: &ScopeNode,
    scope: &Scope,
    mut bytes: &[u8],
) -> Result<(), WriteFault> {
    while !bytes.is_empty() {
        scope.poll()?;
        match try_chunk(w, scope, &bytes[..bytes.len().min(PIPE_CHUNK)]) {
            Ok(Some(n)) => bytes = &bytes[n..],
            Ok(None) => {}
            Err(e) => return Err(fault(scope, e)),
        }
        if edge.is_dead() {
            stage.cancel(CancelCause::ReaderGone);
            return Err(WriteFault::Stopped(Cancellation {
                cause: CancelCause::ReaderGone,
                owner: stage.id(),
            }));
        }
    }
    Ok(())
}

/// What a pipe that is ready takes whole, without a wait.
#[cfg(unix)]
pub(super) const PIPE_CHUNK: usize = libc::PIPE_BUF;

/// `CreatePipe`'s default buffer: a chunk fits a drained pipe whole, so the
/// sentinel's one read lands it.
#[cfg(windows)]
pub(super) const PIPE_CHUNK: usize = 4096;

/// Write `bytes` if the stream has room within a slice; `None` if the slice
/// ends first, or a signal cuts the write.  A hung-up reader is a broken pipe.
#[cfg(unix)]
fn try_chunk(stream: impl AsFd, _: &Scope, bytes: &[u8]) -> io::Result<Option<usize>> {
    use rustix::event::PollFlags;
    use rustix::io::Errno;
    let Some(revents) = super::poll_slice(&stream, PollFlags::OUT)? else {
        return Ok(None);
    };
    if revents.intersects(PollFlags::ERR | PollFlags::HUP) {
        return Err(io::ErrorKind::BrokenPipe.into());
    }
    match rustix::io::write(&stream, bytes) {
        Err(Errno::INTR | Errno::AGAIN) => Ok(None),
        // Tried again, it would take nothing for ever.
        Ok(0) => Err(io::ErrorKind::WriteZero.into()),
        written => Ok(Some(written?)),
    }
}

/// Write to a stream that others may hold. A chunk that finds room lands even
/// under a stop, as a cancelled program's last words must; no wait outlasts one.
#[cfg(unix)]
fn write_shared(stream: impl AsFd, scope: &Scope, mut bytes: &[u8]) -> Result<(), WriteFault> {
    use rustix::fs::FileType;
    let mode = rustix::fs::fstat(&stream).map_err(io::Error::from)?.st_mode;
    // A regular file never waits, and takes each writer's bytes in one piece.
    let chunk = match FileType::from_raw_mode(mode) {
        FileType::RegularFile => usize::MAX,
        _ => PIPE_CHUNK,
    };
    while !bytes.is_empty() {
        let wrote = try_chunk(&stream, scope, &bytes[..bytes.len().min(chunk)])?;
        bytes = &bytes[wrote.unwrap_or(0)..];
        if !bytes.is_empty() {
            scope.poll()?;
        }
    }
    Ok(())
}

/// Write to fd 1 or 2: a console through std, which knows its UTF-16, a pipe or
/// file through its handle, without std's lock.
#[cfg(windows)]
fn write_std(
    mut stream: impl Write + AsRawHandle,
    scope: &Scope,
    bytes: &[u8],
) -> Result<(), WriteFault> {
    let handle = stream.as_raw_handle();
    let mut mode = 0;
    // SAFETY: only `mode` is written; a handle that is no console's is refused.
    let console = unsafe { GetConsoleMode(handle.cast(), &raw mut mode) } != 0;
    blocking(scope, || {
        if console {
            return stream.write_all(bytes).and_then(|()| stream.flush());
        }
        // SAFETY: the standard handle is borrowed, never closed.
        let file = ManuallyDrop::new(unsafe { File::from_raw_handle(handle) });
        match (&*file).write_all(bytes) {
            // As in std: no handle is no error.
            Err(e) if e.raw_os_error() == Some(ERROR_INVALID_HANDLE.cast_signed()) => Ok(()),
            written => written,
        }
    })
    .map_err(|e| fault(scope, e))
}

/// Write `bytes`, blocking until they land; an interrupt aborts it as an
/// error [`aborted`](super::aborted) recognises.
#[cfg(windows)]
fn try_chunk(w: &os_pipe::PipeWriter, scope: &Scope, bytes: &[u8]) -> io::Result<Option<usize>> {
    blocking(scope, || (&*w).write(bytes)).map(Some)
}

/// Hand `line` each line that `bytes` ends, and keep the rest in `pending`,
/// locked throughout so that lines leave in order.
fn write_lines(
    line: &LineFn,
    pending: &Mutex<Vec<u8>>,
    scope: &Scope,
    bytes: &[u8],
) -> io::Result<()> {
    let mut pending = pending.lock_ignore_poison();
    for segment in bytes.split_inclusive(|&b| b == b'\n') {
        // Taken, so that what fails or panics is not handed over again.
        let mut held = std::mem::take(&mut *pending);
        held.extend_from_slice(segment);
        let ended = held.ends_with(b"\n");
        let mut text = without_terminator(&held);
        // One byte past the cap may be the `\r` of a terminator.
        while text.len() > LINE_CAP + usize::from(!ended) {
            let starts = |&at: &usize| text[at] & 0xC0 != 0x80;
            let cut = (LINE_CAP - 3..=LINE_CAP).rfind(starts).unwrap_or(LINE_CAP);
            blocking(scope, || line(scope, &text[..cut]))?;
            text = &text[cut..];
        }
        if ended {
            blocking(scope, || line(scope, text))?;
        } else {
            *pending = text.to_vec();
        }
    }
    drop(pending);
    Ok(())
}

impl Sink {
    /// A watched stream over `line`.
    #[cfg(test)]
    pub(crate) fn heard_by(line: impl Fn(&[u8]) + Send + Sync + 'static) -> Self {
        Self::Watch {
            line: Arc::new(move |_, bytes| {
                line(bytes);
                Ok(())
            }),
            pending: Arc::default(),
        }
    }

    /// Emit a `Watch`'s unterminated line, once all who write it are done.
    pub(crate) fn flush_pending(&self, scope: &Scope) -> Result<(), WriteFault> {
        if let Self::Watch { line, pending } = self {
            let tail = std::mem::take(&mut *pending.lock_ignore_poison());
            if !tail.is_empty() {
                blocking(scope, || line(scope, &tail)).map_err(|e| fault(scope, e))?;
            }
        }
        Ok(())
    }

    /// Do both sinks deliver to one destination?  Decides whether a child's
    /// two streams may share a single descriptor.
    pub(crate) fn same_destination(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Stdout, Self::Stdout) | (Self::Stderr, Self::Stderr) => true,
            (Self::File(a), Self::File(b)) => Arc::ptr_eq(a, b),
            (Self::Buffer(a), Self::Buffer(b)) | (Self::Prompt(a), Self::Prompt(b)) => {
                Arc::ptr_eq(a, b)
            }
            (Self::Pipe { writer: a, .. }, Self::Pipe { writer: b, .. }) => Arc::ptr_eq(a, b),
            (Self::Watch { line: a, .. }, Self::Watch { line: b, .. }) => Arc::ptr_eq(a, b),
            (Self::Tee(a1, a2), Self::Tee(b1, b2)) => {
                a1.same_destination(b1) && a2.same_destination(b2)
            }
            (
                Self::Stdout
                | Self::Stderr
                | Self::File(_)
                | Self::Buffer(_)
                | Self::Prompt(_)
                | Self::Tee(..)
                | Self::Watch { .. }
                | Self::Pipe { .. },
                _,
            ) => false,
        }
    }

    /// Write all of `bytes`, or error; no variant reports a short write.  A
    /// blocked write reads `scope` between slices, through `Tee`.
    pub(crate) fn write_under(&mut self, scope: &Scope, bytes: &[u8]) -> Result<(), WriteFault> {
        match self {
            #[cfg(unix)]
            Self::Stdout => write_shared(rustix::stdio::stdout(), scope, bytes),
            #[cfg(unix)]
            Self::Stderr => write_shared(rustix::stdio::stderr(), scope, bytes),
            #[cfg(unix)]
            Self::File(f) => write_shared(&**f, scope, bytes),
            #[cfg(windows)]
            Self::Stdout => write_std(io::stdout(), scope, bytes),
            #[cfg(windows)]
            Self::Stderr => write_std(io::stderr(), scope, bytes),
            #[cfg(windows)]
            Self::File(f) => {
                blocking(scope, || (&**f).write_all(bytes)).map_err(|e| fault(scope, e))
            }
            Self::Buffer(b) | Self::Prompt(b) => {
                b.append(bytes);
                Ok(())
            }
            Self::Tee(a, b) => {
                a.write_under(scope, bytes)?;
                b.write_under(scope, bytes)
            }
            Self::Pipe {
                writer,
                edge,
                stage,
            } => write_sliced(writer, edge, stage, scope, bytes),
            Self::Watch { line, pending } => {
                write_lines(line, pending, scope, bytes).map_err(|e| fault(scope, e))
            }
        }
    }

    /// A buffer's total counts the bytes written to its stream, wherever along
    /// the way they were lost.
    pub(crate) fn lose(&self, n: u64) {
        match self {
            Self::Buffer(b) | Self::Prompt(b) => b.lose(n),
            Self::Tee(a, b) => {
                a.lose(n);
                b.lose(n);
            }
            _ => {}
        }
    }

    /// Whether to colour what is made for this sink: some branch ends on ral's
    /// terminal, and that takes colour.
    pub(crate) fn takes_color(&self) -> bool {
        match self {
            Self::Stdout | Self::Prompt(_) => crate::io::terminal::ui_color(),
            Self::Tee(a, b) => a.takes_color() || b.takes_color(),
            _ => false,
        }
    }

    /// Whether any branch writes the run's own output: inherited stdout, or a
    /// watched worker's lines, which the host puts there.
    pub(crate) fn is_stdout(&self) -> bool {
        match self {
            Self::Stdout | Self::Watch { .. } => true,
            Self::Tee(a, b) => a.is_stdout() || b.is_stdout(),
            _ => false,
        }
    }

    /// Whether any branch writes a redirect's target.
    pub(crate) fn is_file(&self) -> bool {
        match self {
            Self::File(_) => true,
            Self::Tee(a, b) => a.is_file() || b.is_file(),
            _ => false,
        }
    }

    /// Whether any branch writes to inherited stderr.
    pub(crate) fn is_stderr(&self) -> bool {
        match self {
            Self::Stderr => true,
            Self::Tee(a, b) => a.is_stderr() || b.is_stderr(),
            _ => false,
        }
    }
}

/// Write to fd 1 until `scope` ends the wait. What finds room lands even then.
///
/// # Errors
/// The write's own; a stop travels as the inner error.
pub fn write_stdout(scope: &Scope, bytes: &[u8]) -> io::Result<()> {
    let written = Sink::Stdout.write_under(scope, bytes);
    written.map_err(|fault| match fault {
        WriteFault::Stopped(stop) => io::Error::other(stop),
        WriteFault::BrokenPipe => io::ErrorKind::BrokenPipe.into(),
        WriteFault::Io(e) => e,
    })
}

/// Write ral's own words. Under a stop a reader has `TEARDOWN_GRACE` to take each
/// piece; the first failure ends it.
pub fn say(scope: &Scope, mut to: Sink, mut text: &str) {
    while !text.is_empty() {
        let (piece, rest) = text.split_at(text.floor_char_boundary(PIPE_CHUNK));
        let within = if scope.is_cancelled() {
            Scope::clone(&SessionScope::default().child_for(TEARDOWN_GRACE))
        } else {
            scope.shielded(TEARDOWN_GRACE)
        };
        if to.write_under(&within, piece.as_bytes()).is_err() {
            return;
        }
        text = rest;
    }
}

/// Tee output into a fresh capture buffer and `base`, in that order.
pub(crate) fn tee_with_buffer(base: Sink, cap: usize) -> (Sink, ByteBuffer) {
    let buf = Arc::new(CapturedBytes::new(cap));
    let sink = Sink::Tee(Box::new(Sink::Buffer(buf.clone())), Box::new(base));
    (sink, buf)
}

/// A fresh [`ByteBuffer`] and its sink.
pub(crate) fn new_buffer() -> (Sink, ByteBuffer) {
    let buf = ByteBuffer::default();
    (Sink::Buffer(buf.clone()), buf)
}

/// `bytes` without one trailing CRLF or LF.  A lone CR is text.  Safe before
/// UTF-8 decoding.
pub fn without_terminator(bytes: &[u8]) -> &[u8] {
    match bytes {
        [rest @ .., b'\r', b'\n'] | [rest @ .., b'\n'] => rest,
        _ => bytes,
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::{
        CapturedBytes, Edge, LINE_CAP, Retained, Sink, WriteFault, tee_with_buffer,
        without_terminator,
    };
    #[cfg(unix)]
    use crate::io::{Source, child::Connection};
    use crate::process::cancel::TestClock;
    use crate::process::{CancelCause, Cancellation, ScopeNode, SessionScope};
    use crate::sync::LockExt as _;
    #[cfg(windows)]
    use crate::{io::pending_bytes, process::Scope};
    use std::io::{Read as _, Write as _};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    #[test]
    fn a_full_buffer_keeps_an_exact_prefix_and_counts_the_rest() {
        let buf = CapturedBytes::new(4);
        buf.append(b"abcd");
        assert_eq!(buf.peek().bytes, b"abcd");
        buf.append(b"ef");
        buf.append(b"gh");
        assert_eq!(buf.peek().bytes, b"abcd", "a peek drains nothing");
        let cut = buf.take();
        assert_eq!(
            cut,
            Retained {
                bytes: b"abcd".to_vec(),
                total: 8,
                file: None,
            }
        );
        assert_eq!(cut.dropped(), 4);
        assert!(!cut.is_whole());
        let drained = buf.take();
        assert_eq!((drained.bytes.len(), drained.total), (0, 8));
    }

    #[test]
    fn a_loss_reaches_every_buffer_of_a_tee_and_ends_its_prefix() {
        let node = SessionScope::default().child();
        let under = Arc::new(CapturedBytes::new(4));
        let (mut sink, over) = tee_with_buffer(Sink::Buffer(under.clone()), 4);
        sink.write_under(&node, b"ab").unwrap();
        sink.lose(2);
        sink.write_under(&node, b"c").unwrap();
        let cut = Retained {
            bytes: b"ab".to_vec(),
            total: 5,
            file: None,
        };
        assert_eq!((over.take(), under.take()), (cut.clone(), cut));
    }

    #[test]
    fn without_terminator_is_the_one_line_rule() {
        for (input, rest) in [
            ("", ""),
            ("hi", "hi"),
            ("\n", ""),
            ("hi\r\n", "hi"),
            ("hi\r", "hi\r"),
            ("hi\r\r\n", "hi\r"),
            ("hi\n\n", "hi\n"),
        ] {
            assert_eq!(
                without_terminator(input.as_bytes()),
                rest.as_bytes(),
                "{input:?}"
            );
        }
    }

    fn pipe_sink(
        node: &ScopeNode,
    ) -> (
        os_pipe::PipeReader,
        Sink,
        Arc<Edge>,
        Arc<os_pipe::PipeWriter>,
    ) {
        let (reader, writer) = crate::process::cloexec_pipe().expect("pipe");
        let (writer, edge) = (Arc::new(writer), Edge::new());
        let sink = Sink::Pipe {
            writer: writer.clone(),
            edge: edge.clone(),
            stage: node.clone(),
        };
        (reader, sink, edge, writer)
    }

    /// Fill the pipe with raw writes, each of which poll promised would not block.
    #[cfg(unix)]
    fn fill(writer: &os_pipe::PipeWriter) {
        use rustix::event::PollFlags;
        while crate::io::poll_slice(writer, PollFlags::OUT)
            .expect("poll")
            .is_some()
        {
            (&*writer).write_all(&[0; libc::PIPE_BUF]).expect("fill");
        }
    }

    fn write_stopped(fault: WriteFault) -> Cancellation {
        match fault {
            WriteFault::Stopped(stop) => stop,
            other => panic!("expected a stop, got {other:?}"),
        }
    }

    #[test]
    fn a_landed_dead_write_through_a_cloned_tee_strikes_the_stage_under_a_shield() {
        let node = SessionScope::default().child();
        let (mut reader, sink, edge, writer) = pipe_sink(&node);
        let (sink, prefix) = tee_with_buffer(sink, 1);
        let _clock = TestClock::enter(Instant::now());
        let shield = node.shielded(Duration::from_secs(1));
        edge.mark_dead();
        let stop = write_stopped(
            sink.clone()
                .write_under(&shield, b"x")
                .expect_err("dead edge"),
        );
        drop((sink, writer));
        assert_eq!(stop.cause, CancelCause::ReaderGone);
        assert_eq!(stop.owner, node.id());
        assert_eq!(node.poll(), Err(stop.clone()));
        shield.poll().expect("the stage's strike stays shielded");
        TestClock::advance(Duration::from_secs(1));
        assert_eq!(shield.poll(), Err(stop));
        assert_eq!(prefix.take().bytes, b"x");
        let mut landed = [0];
        reader.read_exact(&mut landed).unwrap();
        assert_eq!(&landed, b"x");
    }

    #[test]
    fn live_writes_and_empty_dead_writes_do_not_strike_the_stage() {
        let node = SessionScope::default().child();
        let (_reader, mut sink, edge, _writer) = pipe_sink(&node);
        sink.write_under(&node, b"x").expect("live edge");
        node.poll().expect("a live write must not strike");
        edge.mark_dead();
        sink.write_under(&node, b"").expect("empty write");
        node.poll().expect("an empty write must not strike");
    }

    #[test]
    fn the_dead_write_names_the_stage_without_overriding_a_stronger_outer_stop() {
        let outer = SessionScope::default().child();
        let node = outer.child();
        let (_reader, mut sink, edge, _writer) = pipe_sink(&node);
        let _clock = TestClock::enter(Instant::now());
        outer.cancel(CancelCause::Interrupted);
        node.cancel(CancelCause::Interrupted);
        let shield = node.shielded(Duration::from_secs(1));
        edge.mark_dead();
        let stop = write_stopped(sink.write_under(&shield, b"x").expect_err("dead edge"));
        assert_eq!(
            (stop.cause, stop.owner),
            (CancelCause::ReaderGone, node.id())
        );
        let in_force = node.poll().expect_err("interrupted");
        assert_eq!(
            (in_force.cause, in_force.owner),
            (CancelCause::Interrupted, outer.id())
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_write_to_a_closed_pipe_is_a_broken_pipe() {
        let node = SessionScope::default().child();
        let (reader, mut sink, edge, _writer) = pipe_sink(&node);
        edge.mark_dead();
        drop(reader);
        assert!(matches!(
            sink.write_under(&node, b"x"),
            Err(WriteFault::BrokenPipe)
        ));
        node.poll().expect("a broken pipe must not strike");
    }

    #[cfg(unix)]
    #[test]
    fn a_write_blocked_under_a_cause_is_stopped() {
        let (node, scope) = (
            SessionScope::default().child(),
            SessionScope::default().child(),
        );
        let (_reader, mut sink, _edge, writer) = pipe_sink(&node);
        fill(&writer);
        let writer_scope = scope.clone();
        let (send, receive) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            send.send(sink.write_under(&writer_scope, b"x")).unwrap();
        });
        assert!(matches!(
            receive.recv_timeout(Duration::from_millis(20)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ));
        scope.cancel(CancelCause::Interrupted);
        let stop = write_stopped(
            receive
                .recv_timeout(Duration::from_secs(1))
                .expect("the write outlived its scope")
                .expect_err("stopped"),
        );
        assert_eq!(stop.cause, CancelCause::Interrupted);
        worker.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_write_under_a_shield_waits() {
        let node = SessionScope::default().child();
        let (mut reader, mut sink, _edge, writer) = pipe_sink(&node);
        node.cancel(CancelCause::Interrupted);
        let shield = node.shielded(Duration::from_secs(1));
        fill(&writer);
        let blocked = std::thread::spawn(move || sink.write_under(&shield, b"x"));
        std::thread::sleep(2 * crate::process::POLL_SLICE);
        assert!(!blocked.is_finished(), "a shielded write should wait");
        reader.read_exact(&mut [0; libc::PIPE_BUF]).expect("drain");
        blocked.join().expect("writer").expect("ok once drained");
    }

    #[cfg(unix)]
    #[test]
    fn an_always_ready_pipe_still_polls_per_chunk() {
        let scope = SessionScope::default().child();
        let (mut reader, mut sink, _edge, writer) = pipe_sink(&SessionScope::default().child());
        let cancelled = scope.clone();
        let drain = std::thread::spawn(move || {
            reader.read_exact(&mut [0; 4096]).unwrap();
            cancelled.cancel(CancelCause::Interrupted);
            std::io::copy(&mut reader, &mut std::io::sink()).unwrap();
        });
        // More than the pipe holds, so the cause lands during the write.
        let stop = write_stopped(sink.write_under(&scope, &vec![0; 1 << 20]).unwrap_err());
        assert_eq!(stop.cause, CancelCause::Interrupted);
        drop((sink, writer));
        drain.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_full_dead_edge_stops_a_blocked_write() {
        let node = SessionScope::default().child();
        let (mut reader, mut sink, edge, writer) = pipe_sink(&node);
        fill(&writer);
        edge.mark_dead();
        let start = Instant::now();
        let stop = write_stopped(sink.write_under(&node, b"x").expect_err("stopped"));
        assert_eq!(stop.cause, CancelCause::ReaderGone);
        assert_eq!(stop.owner, node.id());
        assert_eq!(node.poll(), Err(stop));
        assert!(start.elapsed() < crate::test_helper::NEVER_RETURNS);
        drop((sink, writer));
        let mut filled = Vec::new();
        reader.read_to_end(&mut filled).unwrap();
        assert!(filled.iter().all(|&byte| byte == 0), "no write landed");
    }

    #[cfg(unix)]
    #[test]
    fn pipe_reader_eof_waits_for_sink_and_child() {
        let (mut reader, sink, _edge, writer) = pipe_sink(&SessionScope::default().child());
        let io = Connection::new(&Source::Empty, &sink, &Sink::Stderr).expect("stdio");
        let mut launch = crate::process::Launch::new("/bin/echo");
        launch.arg("hi");
        let _drains = io.install(&mut launch);
        let scope = SessionScope::default().child();
        let spawned = launch.spawn(crate::process::Placement::Inherit, &scope);
        spawned.expect("spawn").child.reap().expect("reap");

        let mut said = [0; 3];
        reader.read_exact(&mut said).unwrap();
        assert_eq!(&said, b"hi\n");
        let ready = crate::io::poll_slice(&reader, rustix::event::PollFlags::IN).unwrap();
        assert_eq!(ready, None, "no EOF while the sink still holds its edge");
        drop((sink, writer));
        assert_eq!(reader.read(&mut said).unwrap(), 0);
    }

    /// A watch that logs each line, and panics on `panics`, once logged.
    fn watch(panics: &'static [u8]) -> (Sink, Arc<Mutex<Vec<Vec<u8>>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let sink = Sink::heard_by(move |line| {
            log.lock_ignore_poison().push(line.to_vec());
            assert!(line != panics, "watch panic");
        });
        (sink, seen)
    }

    /// A line is handed over whole and once, the tail at the flush; a panicking
    /// callback's line is not retried, and what followed it is dropped.
    #[test]
    fn a_watch_hands_over_each_whole_line_and_then_the_tail_once() {
        let node = SessionScope::default().child();
        for (written, panics, handed) in [
            (
                &["one\r\ntw", "o\n\nend"][..],
                "none",
                &["one", "two", "", "end"][..],
            ),
            (&["a\nb\nc"], "a", &["a"]),
            (&["tail"], "tail", &["tail"]),
        ] {
            let (mut sink, seen) = watch(panics.as_bytes());
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                sink.flush_pending(&node).unwrap();
                for bytes in written {
                    sink.write_under(&node, bytes.as_bytes()).unwrap();
                }
                sink.flush_pending(&node).unwrap();
            }));
            assert_eq!(run.is_err(), panics != "none");
            sink.flush_pending(&node).unwrap();
            let seen = seen.lock_ignore_poison();
            let handed: Vec<_> = handed.iter().map(|line| line.as_bytes()).collect();
            assert_eq!(*seen, handed);
        }
    }

    /// No piece splits a character, and a line of just the cap is whole, even
    /// where its `\r\n` comes in two writes.
    #[test]
    fn a_long_watched_line_goes_out_in_pieces() {
        let node = SessionScope::default().child();
        let (mut sink, seen) = watch(b"none");
        let exact = "a".repeat(LINE_CAP);
        let split = format!("{}é", "b".repeat(LINE_CAP - 1));
        for bytes in [&format!("{exact}\n{exact}\r"), "\n", &split, "\n"] {
            sink.write_under(&node, bytes.as_bytes()).unwrap();
        }
        let seen = seen.lock_ignore_poison();
        let pieces = [&exact, &exact, &split[..LINE_CAP - 1], "é"];
        assert_eq!(*seen, pieces.map(|piece| piece.as_bytes().to_vec()));
    }

    /// A write of one chunk of ones under a scope, on a thread of its own and a
    /// pipe that cannot take it: 1024 zeros are there already.
    #[cfg(windows)]
    struct BlockedWrite {
        reader: os_pipe::PipeReader,
        edge: Arc<Edge>,
        interrupter: crate::io::Interrupter,
        worker: std::thread::JoinHandle<Result<(), WriteFault>>,
    }

    #[cfg(windows)]
    impl BlockedWrite {
        fn under(node: &ScopeNode, scope: Scope) -> Self {
            let (reader, mut sink, edge, writer) = pipe_sink(node);
            (&*writer).write_all(&[0; 1024]).expect("the zeros");
            let interrupter = crate::io::Interrupter::default();
            let adopted = interrupter.clone();
            let worker = std::thread::spawn(move || {
                adopted.adopt();
                sink.write_under(&scope, &[1; 4096])
            });
            // A write that waits shows more bytes than were there; else go on.
            let waits = || (pending_bytes(&reader).ok()? > 1024).then_some(());
            let _ = crate::test_helper::eventually(Duration::from_secs(1), waits);
            Self {
                reader,
                edge,
                interrupter,
                worker,
            }
        }

        /// Interrupt the write until it returns; what it said, and what the
        /// pipe then holds.
        fn interrupted(mut self, due: fn(&Scope) -> bool) -> (Result<(), WriteFault>, Vec<u8>) {
            while !self.worker.is_finished() {
                self.interrupter.interrupt(&self.worker, due);
                std::thread::sleep(crate::process::POLL_SLICE);
            }
            let mut held = Vec::new();
            let verdict = self.worker.join().unwrap();
            self.reader.read_to_end(&mut held).expect("the pipe's rest");
            (verdict, held)
        }
    }

    /// What `scope` makes of an abort that no cause called for.
    #[cfg(windows)]
    fn aborted_write(node: &ScopeNode, scope: Scope) -> Result<(), WriteFault> {
        let blocked = BlockedWrite::under(node, scope);
        blocked.edge.mark_dead();
        blocked.interrupted(|_| true).0
    }

    /// Interrupts as the collector sends them leave a cleanup's write alone.
    #[cfg(windows)]
    #[test]
    fn a_shielded_write_outlives_its_ancestors_strike_and_lands_once() {
        crate::isolated!(
            a_shielded_write_outlives_its_ancestors_strike_and_lands_once,
            || {
                let node = SessionScope::default().child();
                let mut blocked =
                    BlockedWrite::under(&node, node.shielded(Duration::from_hours(1)));
                node.cancel(CancelCause::Interrupted);
                for _ in 0..20 {
                    let struck = Scope::is_cancelled;
                    blocked.interrupter.interrupt(&blocked.worker, struck);
                    std::thread::sleep(crate::process::POLL_SLICE);
                }
                assert!(!blocked.worker.is_finished(), "nobody has read yet");
                let mut read = Vec::new();
                (blocked.reader.read_to_end(&mut read)).expect("the pipe, to its end");
                blocked.worker.join().unwrap().expect("the write lands");
                assert_eq!(read, [[0; 1024].as_slice(), &[1; 4096]].concat());
            }
        );
    }

    /// The abort may lose the write's bytes, but never sends one twice.
    #[cfg(windows)]
    #[test]
    fn a_shielded_write_is_stopped_by_the_end_of_its_grace_or_an_abort() {
        crate::isolated!(
            a_shielded_write_is_stopped_by_the_end_of_its_grace_or_an_abort,
            || {
                for (grace, cause) in [
                    (Duration::from_millis(200), CancelCause::Interrupted),
                    (Duration::from_hours(1), CancelCause::Aborted),
                ] {
                    let node = SessionScope::default().child();
                    let blocked = BlockedWrite::under(&node, node.shielded(grace));
                    node.cancel(cause);
                    let (verdict, held) = blocked.interrupted(Scope::is_cancelled);
                    assert_eq!(write_stopped(verdict.expect_err("stopped")).cause, cause);
                    let landed = held.strip_prefix(&[0; 1024]).expect("the zeros");
                    assert!(landed.len() <= 4096 && landed.iter().all(|&byte| byte == 1));
                }
            }
        );
    }

    #[cfg(windows)]
    #[test]
    fn an_aborted_write_under_a_cause_is_that_stop() {
        let node = SessionScope::default().child();
        let blocked = BlockedWrite::under(&node, Scope::clone(&node));
        node.cancel(CancelCause::Interrupted);
        let (verdict, _) = blocked.interrupted(|_| true);
        let stop = write_stopped(verdict.expect_err("stopped"));
        assert_eq!(stop.cause, CancelCause::Interrupted);
    }

    #[cfg(windows)]
    #[test]
    fn an_aborted_write_under_a_shield_is_an_error_not_a_retry() {
        let node = SessionScope::default().child();
        let current = node.child();
        current.cancel(CancelCause::Interrupted);
        let shielded = current.shielded(Duration::from_secs(30));
        assert!(matches!(
            aborted_write(&node, shielded),
            Err(WriteFault::Io(_))
        ));
        node.poll().expect("an aborted write must not strike");
    }
}
