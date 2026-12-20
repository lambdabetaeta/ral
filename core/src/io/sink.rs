//! Byte output for a pipeline stage.

use super::Streams;
use super::edge::Edge;
use crate::data::datum::{Datum, exact_keys, field, record_map};
use crate::data::{Bytes, FOValue};
use crate::fact::{Count, DecodeCause, DecodeFailure};
use crate::process::{CancelCause, Cancellation, Scope, ScopeNode};
use crate::sync::LockExt as _;
use std::io::{self, Write};
use std::sync::{Arc, Mutex};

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
        }
    }

    /// Copy the retained prefix without draining it. Successive peeks overlap.
    pub(crate) fn peek(&self) -> Vec<u8> {
        self.bytes.lock_ignore_poison().bytes.clone()
    }

    /// Count every byte; retain the first `cap`.
    pub(crate) fn append(&self, bytes: &[u8]) {
        let mut g = self.bytes.lock_ignore_poison();
        g.total += bytes.len() as u64;
        let keep = bytes.len().min(self.cap.saturating_sub(g.bytes.len()));
        g.bytes.extend_from_slice(&bytes[..keep]);
    }
}

/// What a capture kept of a stream: an exact prefix, and how many bytes were
/// written in all.  The prefix is whole iff its length is the total.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Retained {
    pub bytes: Vec<u8>,
    pub total: u64,
}

impl Datum for Retained {
    fn encode(self) -> FOValue {
        record_map(vec![
            ("bytes".into(), FOValue::Bytes { value: self.bytes }),
            ("total".into(), Count::from(self.total).encode()),
        ])
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["bytes", "total"])?;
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
}

/// The byte streams captured under [`RunIo::Capture`](super::RunIo::Capture), carried onto
/// the protocol [`Report`](crate::protocol::Report) with their totals.
pub type Captured = Streams<Retained>;
crate::record!(Captured {
    stdout: "stdout",
    stderr: "stderr",
});

/// Shared between writers and their eventual reader: writers run on pump and
/// worker threads, the reader on the eval thread after they join.
pub type ByteBuffer = Arc<CapturedBytes>;

/// What a `Sink::Watch` hands each whole line of its stream.
pub type LineFn = Arc<dyn Fn(&[u8]) + Send + Sync>;

/// Where a pipeline stage's byte output goes.
pub enum Sink {
    /// The inherited fd 1.
    Stdout,
    /// The inherited fd 2, and the default `Io::stderr`.
    Stderr,
    /// Redirect target. Clones share the file offset.
    File(Arc<std::fs::File>),
    /// In-memory capture, as under `let x = cmd` or a spawned handle.
    Buffer(ByteBuffer),
    /// Both branches in order; a failure on the first skips the second.
    Tee(Box<Self>, Box<Self>),
    /// A watched worker's stream: each whole line, terminator cut, is handed
    /// to `line`. `pending` holds the partial line `flush_pending` later emits.
    Watch { line: LineFn, pending: Vec<u8> },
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

/// Poll the current scope before each chunk. Check for a dead edge after
/// each attempt so the sentinel can receive the write. On Windows an aborted
/// write may have delivered an unknown prefix: report cancellation or error
/// without retrying.
fn write_sliced(
    w: &os_pipe::PipeWriter,
    edge: &Edge,
    stage: &ScopeNode,
    scope: &Scope,
    mut bytes: &[u8],
) -> Result<(), WriteFault> {
    while !bytes.is_empty() {
        scope.poll()?;
        match try_chunk(w, bytes) {
            Ok(Some(n)) => bytes = &bytes[n..],
            Ok(None) => {}
            #[cfg(windows)]
            Err(e) if super::aborted(&e) => {
                scope.poll()?;
                return Err(WriteFault::Io(io::Error::other(crate::fact::IoCause::new(
                    crate::fact::IoLeaf::WriteAbortedUnknownPrefix((&e).into()),
                ))));
            }
            Err(e) => return Err(e.into()),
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

/// Write one `PIPE_BUF` chunk if the pipe takes it within a slice; `None` if
/// the slice ends first, or a signal cuts the write.  A hung-up reader is a
/// broken pipe.
#[cfg(unix)]
fn try_chunk(w: &os_pipe::PipeWriter, bytes: &[u8]) -> io::Result<Option<usize>> {
    use rustix::event::PollFlags;
    let Some(revents) = super::poll_slice(w, PollFlags::OUT)? else {
        return Ok(None);
    };
    if revents.intersects(PollFlags::ERR | PollFlags::HUP) {
        return Err(io::ErrorKind::BrokenPipe.into());
    }
    match (&*w).write(&bytes[..bytes.len().min(libc::PIPE_BUF)]) {
        Err(e) if e.kind() == io::ErrorKind::Interrupted => Ok(None),
        r => r.map(Some),
    }
}

/// `CreatePipe`'s default buffer: a chunk fits a drained pipe whole, so the
/// sentinel's one read lands it.
#[cfg(windows)]
const PIPE_CHUNK: usize = 4096;

/// Write one chunk, blocking until it lands; an `interrupt` aborts it as an
/// error [`aborted`](super::aborted) recognises.
#[cfg(windows)]
fn try_chunk(w: &os_pipe::PipeWriter, bytes: &[u8]) -> io::Result<Option<usize>> {
    (&*w).write(&bytes[..bytes.len().min(PIPE_CHUNK)]).map(Some)
}

impl Sink {
    /// At EOF, emit each `Watch`'s unterminated line through any `Tee` branches.
    pub(crate) fn flush_pending(&mut self) {
        match self {
            Self::Watch { line, pending } if !pending.is_empty() => {
                line(&std::mem::take(pending));
            }
            Self::Tee(a, b) => {
                a.flush_pending();
                b.flush_pending();
            }
            _ => {}
        }
    }

    /// Do both sinks deliver to one destination?  Decides whether a child's
    /// two streams may share a single descriptor.
    pub(crate) fn same_destination(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Stdout, Self::Stdout) | (Self::Stderr, Self::Stderr) => true,
            (Self::File(a), Self::File(b)) => Arc::ptr_eq(a, b),
            (Self::Buffer(a), Self::Buffer(b)) => Arc::ptr_eq(a, b),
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
                | Self::Tee(..)
                | Self::Watch { .. }
                | Self::Pipe { .. },
                _,
            ) => false,
        }
    }

    /// Write all of `bytes`, or error; no variant reports a short write.  A
    /// `Pipe` blocked on a full edge reads `scope` between slices, through
    /// `Tee`.
    pub(crate) fn write_under(&mut self, scope: &Scope, bytes: &[u8]) -> Result<(), WriteFault> {
        match self {
            Self::Stdout => Ok(io::stdout().write_all(bytes)?),
            Self::Stderr => Ok(io::stderr().write_all(bytes)?),
            Self::File(f) => Ok((&**f).write_all(bytes)?),
            Self::Buffer(b) => {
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
                for segment in bytes.split_inclusive(|&b| b == b'\n') {
                    pending.extend_from_slice(segment);
                    if segment.last() == Some(&b'\n') {
                        let whole = std::mem::take(pending);
                        line(without_terminator(&whole));
                    }
                }
                Ok(())
            }
        }
    }

    /// Flush streams without completing partial `Watch` lines. Use
    /// [`Sink::flush_pending`] at EOF.
    pub(crate) fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Stdout => io::stdout().flush(),
            Self::Stderr => io::stderr().flush(),
            Self::File(f) => (&**f).flush(),
            Self::Tee(a, b) => {
                a.flush()?;
                b.flush()
            }
            _ => Ok(()),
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

impl Clone for Sink {
    /// Clone with shared destinations and independent partial lines.
    fn clone(&self) -> Self {
        match self {
            Self::Stdout => Self::Stdout,
            Self::Stderr => Self::Stderr,
            Self::File(f) => Self::File(f.clone()),
            Self::Buffer(b) => Self::Buffer(b.clone()),
            Self::Tee(a, b) => Self::Tee(Box::new((**a).clone()), Box::new((**b).clone())),
            Self::Watch { line, .. } => Self::Watch {
                line: line.clone(),
                // Each clone carries its own partial line: sharing `pending`
                // would let two threads interleave halves of one.
                pending: Vec::new(),
            },
            Self::Pipe {
                writer,
                edge,
                stage,
            } => Self::Pipe {
                writer: writer.clone(),
                edge: edge.clone(),
                stage: stage.clone(),
            },
        }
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
        CapturedBytes, Edge, Retained, Sink, WriteFault, tee_with_buffer, without_terminator,
    };
    #[cfg(unix)]
    use crate::io::{Source, child::Connection};
    use crate::process::cancel::TestClock;
    use crate::process::{CancelCause, Cancellation, ScopeNode, SessionScope};
    use std::io::{Read as _, Write as _};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    #[test]
    fn a_full_buffer_keeps_an_exact_prefix_and_counts_the_rest() {
        let buf = CapturedBytes::new(4);
        buf.append(b"abcd");
        assert_eq!(buf.peek(), b"abcd");
        buf.append(b"ef");
        buf.append(b"gh");
        assert_eq!(buf.peek(), b"abcd", "a peek drains nothing");
        let cut = buf.take();
        assert_eq!(
            cut,
            Retained {
                bytes: b"abcd".to_vec(),
                total: 8
            }
        );
        assert_eq!(cut.dropped(), 4);
        assert!(!cut.is_whole());
        let drained = buf.take();
        assert_eq!((drained.bytes.len(), drained.total), (0, 8));
    }

    #[test]
    fn a_buffer_at_its_cap_is_whole() {
        let buf = CapturedBytes::new(4);
        buf.append(b"ab");
        buf.append(b"cd");
        assert!(buf.take().is_whole());
    }

    #[test]
    fn without_terminator_is_the_one_line_rule() {
        let cases: [(&[u8], &[u8]); 11] = [
            (b"", b""),
            (b"hi", b"hi"),
            (b"hi\n", b"hi"),
            (b"\n", b""),
            (b"hi\r\n", b"hi"),
            (b"\r\n", b""),
            (b"hi\r", b"hi\r"),
            (b"\r", b"\r"),
            (b"hi\r\r\n", b"hi\r"),
            (b"hi\n\n", b"hi\n"),
            (b"hi\r\n\r\n", b"hi\r\n"),
        ];
        for (input, rest) in cases {
            assert_eq!(
                without_terminator(input),
                rest,
                "on b\"{}\"",
                input.escape_ascii()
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
        std::thread::sleep(Duration::from_millis(50));
        assert!(!blocked.is_finished(), "a shielded write should wait");
        reader.read_exact(&mut [0; libc::PIPE_BUF]).expect("drain");
        blocked.join().expect("writer").expect("ok once drained");
    }

    #[cfg(unix)]
    #[test]
    fn an_always_ready_pipe_still_polls_per_chunk() {
        let (node, scope) = (
            SessionScope::default().child(),
            SessionScope::default().child(),
        );
        let (mut reader, mut sink, ..) = pipe_sink(&node);
        let drain = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while reader.read(&mut buf).expect("read") > 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        let writer_scope = scope.clone();
        let writer = std::thread::spawn(move || sink.write_under(&writer_scope, &vec![0; 1 << 20]));
        std::thread::sleep(Duration::from_millis(30));
        scope.cancel(CancelCause::Interrupted);
        let start = Instant::now();
        let stop = write_stopped(writer.join().expect("writer").expect_err("stopped"));
        assert_eq!(stop.cause, CancelCause::Interrupted);
        assert!(start.elapsed() < crate::test_helper::NEVER_RETURNS);
        drain.join().expect("drain");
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
        let (mut reader, writer) = crate::process::cloexec_pipe().expect("pipe");
        let writer = Arc::new(writer);
        let sink = Sink::Pipe {
            writer: writer.clone(),
            edge: Edge::new(),
            stage: SessionScope::default().child(),
        };
        let io = Connection::new(&Source::Empty, &sink, &Sink::Stderr).expect("stdio");

        let mut launch = crate::process::Launch::new("/bin/echo");
        launch.arg("hi");
        let _drains = io.install(&mut launch);
        let mut child = launch
            .spawn(
                crate::process::Placement::Inherit,
                &SessionScope::default().child(),
            )
            .expect("spawn")
            .child;
        child.reap().expect("reap");

        let handle = std::thread::spawn(move || {
            let mut buf = Vec::new();
            reader.read_to_end(&mut buf).expect("read");
            buf
        });
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !handle.is_finished(),
            "reader saw EOF while the sink still held its edge"
        );

        drop(sink);
        drop(writer);
        assert_eq!(handle.join().expect("join"), b"hi\n");
    }

    #[test]
    fn a_watch_hands_over_each_whole_line_and_then_the_tail() {
        let seen = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
        let log = seen.clone();
        let mut sink = Sink::Watch {
            line: Arc::new(move |line| log.lock().unwrap().push(line.to_vec())),
            pending: Vec::new(),
        };
        // Empty flush before any bytes is a no-op.
        sink.flush_pending();
        sink.write_under(&SessionScope::default().child(), b"one\r\ntw")
            .unwrap();
        sink.write_under(&SessionScope::default().child(), b"o\nthree\nfour\r\nfive")
            .unwrap();
        sink.flush_pending();
        // Second flush after tail was already taken is a no-op.
        sink.flush_pending();
        let seen = seen.lock().unwrap();
        assert_eq!(
            *seen,
            [
                b"one".to_vec(),
                b"two".to_vec(),
                b"three".to_vec(),
                b"four".to_vec(),
                b"five".to_vec(),
            ]
        );
    }

    #[test]
    fn a_watch_callback_panic_discards_remaining_segments_and_does_not_retry() {
        let seen = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
        let log = seen.clone();
        let mut sink = Sink::Watch {
            line: Arc::new(move |line| {
                log.lock().unwrap().push(line.to_vec());
                assert!(line != b"a", "watch line panic");
            }),
            pending: Vec::new(),
        };
        let node = SessionScope::default().child();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            sink.write_under(&node, b"a\nb\nc")
        }));
        assert!(res.is_err(), "the first line's callback must panic");
        // Final flushing must neither retry `a` nor deliver `b\nc` as a tail.
        sink.flush_pending();
        assert_eq!(*seen.lock().unwrap(), [b"a".to_vec()]);
    }

    #[test]
    fn a_watch_partial_tail_panic_does_not_retry_on_second_flush() {
        let seen = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
        let log = seen.clone();
        let mut sink = Sink::Watch {
            line: Arc::new(move |line| {
                log.lock().unwrap().push(line.to_vec());
                panic!("watch tail panic");
            }),
            pending: Vec::new(),
        };
        let node = SessionScope::default().child();
        sink.write_under(&node, b"tail").unwrap();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            sink.flush_pending();
        }));
        assert!(res.is_err(), "tail flush must panic");
        // The pending buffer was taken before the callback, so a second flush is a no-op.
        sink.flush_pending();
        assert_eq!(*seen.lock().unwrap(), [b"tail".to_vec()]);
    }

    /// Block a write of one chunk on a pipe already holding a prefix's worth,
    /// then `interrupt` it until it returns: what `scope` makes of the abort.
    #[cfg(windows)]
    fn aborted_write(node: &ScopeNode, scope: crate::process::Scope) -> Result<(), WriteFault> {
        let (_reader, mut sink, edge, writer) = pipe_sink(node);
        (&*writer).write_all(&[0; 1024]).expect("a prefix's worth");
        edge.mark_dead();
        let (send, receive) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            send.send(sink.write_under(&scope, &[1; 4096])).unwrap();
        });
        std::thread::sleep(Duration::from_millis(50));
        let verdict = loop {
            crate::io::interrupt(&worker);
            if let Ok(verdict) = receive.recv_timeout(Duration::from_millis(50)) {
                break verdict;
            }
        };
        worker.join().unwrap();
        verdict
    }

    #[cfg(windows)]
    #[test]
    fn an_aborted_write_under_a_cause_is_that_stop() {
        let node = SessionScope::default().child();
        let canceller = {
            let node = node.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(25));
                node.cancel(crate::process::CancelCause::Interrupted);
            })
        };
        let verdict = aborted_write(&node, crate::process::Scope::clone(&node));
        canceller.join().unwrap();
        assert!(matches!(
            verdict,
            Err(super::WriteFault::Stopped(stop)) if stop.cause == crate::process::CancelCause::Interrupted
        ));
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
