//! A connection carries length-prefixed frames in either direction.
//!
//! Adopted VM sockets need not match the address family of [`WireStream`]:
//! channel operations use connected streams without inspecting addresses.

use super::Frame;
use super::frame;
use crate::fact::{FrameFailure, FrameTooLarge};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::time::Duration;

#[cfg(unix)]
type Socket = std::os::unix::net::UnixStream;
#[cfg(windows)]
type Socket = std::net::TcpStream;

/// An owned connected socket for [`WireChannel`]. Adopted VM sockets may use
/// another address family.
///
/// A type of its own, so that a shutdown through any clone ends every read.
#[derive(Debug)]
pub struct WireStream(Socket);

impl<S: Into<Socket>> From<S> for WireStream {
    fn from(socket: S) -> Self {
        Self(socket.into())
    }
}

impl WireStream {
    /// A second handle on the connection, which no process a run spawns receives.
    ///
    /// # Errors
    /// Returns the duplication error.
    pub fn try_clone(&self) -> io::Result<Self> {
        self.0.try_clone().map(Self)
    }

    /// End reads, writes or both, for every clone.
    ///
    /// # Errors
    /// Returns the socket error, as when the peer has already gone.
    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        self.0.shutdown(how)
    }

    /// Bound each read, for every clone.
    ///
    /// # Errors
    /// Returns the socket error if the timeout cannot be set.
    pub fn set_read_timeout(&self, limit: Option<Duration>) -> io::Result<()> {
        self.0.set_read_timeout(limit)
    }

    /// The bound on each read, if any.
    ///
    /// # Errors
    /// Returns the socket error if the timeout cannot be read.
    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        self.0.read_timeout()
    }

    /// Bound each write, for every clone.
    ///
    /// # Errors
    /// Returns the socket error if the timeout cannot be set.
    pub fn set_write_timeout(&self, limit: Option<Duration>) -> io::Result<()> {
        self.0.set_write_timeout(limit)
    }

    /// Wait for incoming bytes or a hangup; return `false` on timeout.
    /// `None` waits indefinitely.
    ///
    /// # Errors
    /// Returns the socket error.
    #[cfg(windows)]
    pub fn poll_readable(&self, timeout: Option<Duration>) -> io::Result<bool> {
        self.0.set_read_timeout(timeout)?;
        match self.0.peek(&mut [0]) {
            Ok(_) => Ok(true),
            Err(e) => match e.kind() {
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => Ok(false),
                _ => Err(e),
            },
        }
    }

    /// Wait for incoming bytes or a hangup; return `false` on timeout.
    /// `None` waits indefinitely. Unlike a read timeout, macOS allows it once
    /// the peer has gone.
    ///
    /// # Errors
    /// Returns the poll error.
    #[cfg(unix)]
    pub fn poll_readable(&self, timeout: Option<Duration>) -> io::Result<bool> {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        use rustix::io::Errno;
        use std::time::Instant;
        let deadline = timeout.map(|t| Instant::now() + t);
        loop {
            // An unrepresentable remainder waits indefinitely, as `None` does.
            let left = deadline
                .and_then(|d| Timespec::try_from(d.saturating_duration_since(Instant::now())).ok());
            let mut fds = [PollFd::new(&self.0, PollFlags::IN)];
            match poll(&mut fds, left.as_ref()) {
                Ok(ready) => return Ok(ready > 0),
                Err(Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}

impl Read for WireStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self).read(buf)
    }
}

impl Write for WireStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (&*self).write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        (&*self).flush()
    }
}

/// As the socket's own: one thread may read while another writes.
impl Read for &WireStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // On macOS a `read` that begins to wait can miss a shutdown landing just
        // then, and wait on; `poll` cannot.
        #[cfg(unix)]
        if cfg!(target_os = "macos") {
            // A shut socket may not tell its timeout, and needs none.
            let limit = self.read_timeout().unwrap_or_default();
            if !self.poll_readable(limit)? {
                return Err(io::ErrorKind::WouldBlock.into());
            }
        }
        (&self.0).read(buf)
    }
}

impl Write for &WireStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (&self.0).write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        (&self.0).flush()
    }
}

/// Reads a stream, telling after each wait of `tick` whether a byte came.
struct Attentive<'a, F> {
    stream: &'a mut WireStream,
    tick: Duration,
    tell: F,
    /// The bytes read so far.
    got: usize,
}

impl<F: FnMut(bool)> Read for Attentive<'_, F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.stream.poll_readable(Some(self.tick))? {
                let got = self.stream.read(buf)?;
                if got > 0 {
                    (self.tell)(true);
                }
                self.got += got;
                return Ok(got);
            }
            (self.tell)(false);
        }
    }
}

pub struct WireChannel {
    stream: WireStream,
}

impl WireChannel {
    /// Two ends of one connection, for a front-end and an engine that share a
    /// process tree.
    ///
    /// # Errors
    /// Returns the socket error if the pair cannot be made.
    #[cfg(all(unix, test))]
    pub(crate) fn pair() -> io::Result<(Self, Self)> {
        let (a, b) = crate::process::cloexec_socketpair()?;
        Ok((Self::from_stream(a), Self::from_stream(b)))
    }

    /// Two ends of one connection, for a front-end and an engine that share a
    /// process tree.
    ///
    /// On Windows this opens a TCP loopback pair with Nagle's algorithm disabled.
    ///
    /// # Errors
    /// Returns the socket error if the loopback pair cannot be established.
    #[cfg(all(windows, test))]
    pub(crate) fn pair() -> io::Result<(Self, Self)> {
        use crate::site::{Silent, site};
        let listener = site!(
            Silent::WirePairWindows,
            std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        )?;
        let a = site!(
            Silent::WirePairWindows,
            std::net::TcpStream::connect(listener.local_addr()?)
        )?;
        let (b, _peer) = listener.accept()?;
        a.set_nodelay(true)?;
        b.set_nodelay(true)?;
        Ok((Self::from_stream(a), Self::from_stream(b)))
    }

    /// Frame over an already-connected stream: one end of a `Self::pair`, or
    /// the virtual-socket connection into a guest VM — a backend's own
    /// `OwnedFd` or `OwnedSocket` converts straight in.
    pub(crate) fn from_stream(stream: impl Into<WireStream>) -> Self {
        Self {
            stream: stream.into(),
        }
    }

    /// Read one frame, and its size. After each wait of `tick`, between frames or inside one,
    /// `tell` whether a byte came. Nothing but the connection's end ends the wait, so `tell`
    /// may shut that.
    ///
    /// # Errors
    /// Returns the read or decode error.  `Ok(None)` is a clean EOF: the peer
    /// closed between frames.
    pub(crate) fn read_frame_at(
        &mut self,
        tick: Duration,
        tell: impl FnMut(bool),
    ) -> Result<Option<(Frame, usize)>, FrameFailure> {
        let mut reader = Attentive {
            stream: &mut self.stream,
            tick,
            tell,
            got: 0,
        };
        let frame = frame::read_frame(&mut reader)?;
        Ok(frame.map(|frame| (frame, reader.got)))
    }

    /// Read one frame, however long it takes.
    ///
    /// # Errors
    /// As [`Self::read_frame_at`].
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn read_frame(&mut self) -> Result<Option<Frame>, FrameFailure> {
        frame::read_frame(&mut self.stream)
    }

    /// Write one frame.
    ///
    /// # Errors
    /// Returns the encode or write error.
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn write_frame(&mut self, frame: Frame) -> Result<(), FrameWriteError> {
        let encoded = frame::encode(frame).map_err(FrameWriteError::Unencodable)?;
        self.put(&encoded).map_err(FrameWriteError::Io)
    }

    /// Write one already-encoded frame.
    ///
    /// # Errors
    /// Returns the write error: only failed I/O.
    pub(crate) fn put(&mut self, frame: &frame::Encoded) -> io::Result<()> {
        frame::put(&mut self.stream, frame)
    }

    /// Duplicate the socket so one channel reads while another writes the same
    /// connection.  The duplicate is uninheritable on both platforms, so no
    /// process a run spawns receives it.
    ///
    /// # Errors
    /// Returns the duplication error.
    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            stream: self.stream.try_clone()?,
        })
    }

    /// Wait for incoming bytes or a hangup; return `false` on timeout.
    /// `None` waits indefinitely.
    ///
    /// # Errors
    /// Returns the `poll(2)` error, with `EINTR` retried against the
    /// caller's own timeout.
    #[cfg(unix)]
    pub(crate) fn poll_readable(&self, timeout: Option<Duration>) -> io::Result<bool> {
        self.stream.poll_readable(timeout)
    }

    /// Shut down both directions and wake blocked reads and polls, including
    /// on cloned handles.
    pub(crate) fn shutdown(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    /// Bound how long a single `put` may block on this socket.
    ///
    /// `SO_SNDTIMEO` applies to writes from every clone of this socket.
    ///
    /// # Errors
    /// Returns the socket error if the timeout cannot be set.
    pub(crate) fn set_write_deadline(&self, d: Duration) -> io::Result<()> {
        self.stream.set_write_timeout(Some(d))
    }
}

/// Why a frame did not cross.
#[derive(Debug)]
pub(crate) enum WriteError {
    /// The frame cannot be encoded: the writer's fault, the wire untouched.
    #[cfg_attr(
        not(unix),
        allow(dead_code, reason = "only a Unix engine writes to a wire")
    )]
    Unencodable(FrameTooLarge),
    /// The write failed; the failure was recorded and the channel shut down.
    Disconnected,
}

/// Test-access writes keep encoding separate from stream I/O.
#[cfg(any(test, feature = "test-util"))]
#[derive(Debug)]
pub enum FrameWriteError {
    Unencodable(FrameTooLarge),
    Io(io::Error),
}

#[cfg(any(test, feature = "test-util"))]
impl std::fmt::Display for FrameWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unencodable(cause) => f.write_str(&cause.to_string()),
            Self::Io(cause) => std::fmt::Display::fmt(cause, f),
        }
    }
}

#[cfg(any(test, feature = "test-util"))]
impl std::error::Error for FrameWriteError {}

// ── Liveness ──────────────────────────────────────────────────────────

/// How long a front end bears a silent engine.
#[derive(Debug, Clone, Copy)]
pub struct Liveness {
    /// Between two pings. The deadline is counted in these.
    pub interval: Duration,
    /// After so long without a byte the engine is lost. A write may take as long.
    pub deadline: Duration,
    /// How long an attach or an end may take, and what a wait that nobody can stop bears.
    pub patience: Duration,
}

/// Whole ticks in `span`, clamped to `1..=u32::MAX`. A zero tick yields one.
pub(crate) fn ticks(span: Duration, tick: Duration) -> u32 {
    let count = span.as_nanos().checked_div(tick.as_nanos()).unwrap_or(1);
    u32::try_from(count).unwrap_or(u32::MAX).max(1)
}

impl Liveness {
    /// The deadline in intervals: a count excludes the time spent suspended.
    pub(crate) fn probes(self) -> u32 {
        ticks(self.deadline, self.interval)
    }
}

impl Default for Liveness {
    fn default() -> Self {
        let deadline = Duration::from_secs(25);
        Self {
            interval: Duration::from_secs(5),
            deadline,
            patience: deadline,
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    /// The shutdown lands before, while and after the reader begins to wait.
    #[cfg(unix)]
    #[test]
    fn a_shutdown_ends_a_read_whenever_it_lands() {
        use std::sync::mpsc;
        use std::time::Instant;
        let (hand, streams) = mpsc::channel::<WireStream>();
        let (reading, began) = mpsc::channel();
        let (ended, end) = mpsc::channel();
        std::thread::spawn(move || {
            for mut stream in streams {
                reading.send(()).unwrap();
                ended.send(stream.read(&mut [0])).unwrap();
            }
        });
        let start = Instant::now();
        for spins in (0..4096).step_by(61).cycle() {
            if start.elapsed() > Duration::from_millis(200) {
                break;
            }
            let (near, _peer) = WireChannel::pair().unwrap();
            hand.send(near.stream.try_clone().unwrap()).unwrap();
            began.recv().unwrap();
            (0..spins).for_each(|_| std::hint::spin_loop());
            near.shutdown();
            let read = end.recv_timeout(Duration::from_secs(5));
            assert_eq!(read.expect("the read missed the shutdown").unwrap(), 0);
        }
    }

    /// The bound that a guest's prologue is read under.
    #[test]
    fn a_read_ends_at_its_timeout() {
        let (channel, _peer) = WireChannel::pair().unwrap();
        let mut stream = channel.stream;
        let limit = Duration::from_millis(5);
        stream.set_read_timeout(Some(limit)).unwrap();
        let kind = stream.read(&mut [0]).unwrap_err().kind();
        assert!(matches!(
            kind,
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ));
    }

    #[cfg(unix)]
    #[test]
    fn poll_readable_tells_silence_from_traffic() {
        let (mut a, b) = WireChannel::pair().unwrap();
        let readable = |ms| b.poll_readable(Some(Duration::from_millis(ms))).unwrap();
        assert!(!readable(1), "an idle channel is not readable");
        a.write_frame(Frame::Ping(1)).unwrap();
        assert!(readable(5_000), "a channel carrying a frame is");
    }
}
