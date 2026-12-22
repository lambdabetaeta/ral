//! A connection carries length-prefixed frames in either direction.
//!
//! Adopted VM sockets need not match the address family of [`WireStream`]:
//! channel operations use connected streams without inspecting addresses.

use super::Frame;
use super::frame::{self, FrameReadError};
use crate::fact::FrameTooLarge;
use crate::sync::LockExt as _;
use std::io;
use std::sync::Mutex;
use std::time::Duration;

/// An owned connected socket for [`WireChannel`]. Adopted VM sockets may use
/// another address family.
#[cfg(unix)]
pub type WireStream = std::os::unix::net::UnixStream;

/// An owned connected socket for [`WireChannel`]. Adopted VM sockets may use
/// another address family.
#[cfg(windows)]
pub type WireStream = std::net::TcpStream;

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
        Ok((Self { stream: a }, Self { stream: b }))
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
        Ok((Self { stream: a }, Self { stream: b }))
    }

    /// Frame over an already-connected stream: one end of a `Self::pair`, or
    /// the virtual-socket connection into a guest VM — a backend's own
    /// `OwnedFd` or `OwnedSocket` converts straight in.
    pub(crate) fn from_stream(stream: impl Into<WireStream>) -> Self {
        Self {
            stream: stream.into(),
        }
    }

    /// Read one frame.
    ///
    /// # Errors
    /// Returns the read or decode error.  `Ok(None)` is a clean EOF: the peer
    /// closed between frames.
    pub(crate) fn read_frame(&mut self) -> Result<Option<Frame>, FrameReadError> {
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
    /// `None` waits indefinitely. The timeout bounds the wait for arrival,
    /// not the subsequent frame read.
    ///
    /// # Errors
    /// Returns the `poll(2)` error, with `EINTR` retried against the
    /// caller's own timeout.
    #[cfg(unix)]
    pub(crate) fn poll_readable(&self, timeout: Option<Duration>) -> io::Result<bool> {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        use rustix::io::Errno;
        use std::time::Instant;
        let deadline = timeout.map(|t| Instant::now() + t);
        loop {
            // An unrepresentable remainder waits indefinitely, as `None` does.
            let left = deadline
                .and_then(|d| Timespec::try_from(d.saturating_duration_since(Instant::now())).ok());
            let mut fds = [PollFd::new(&self.stream, PollFlags::IN)];
            match poll(&mut fds, left.as_ref()) {
                Ok(ready) => return Ok(ready > 0),
                Err(Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Shut down both directions and wake blocked reads and polls, including
    /// on cloned handles.
    pub(crate) fn shutdown(&self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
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
            Self::Unencodable(cause) => f.write_str(&cause.describe()),
            Self::Io(cause) => std::fmt::Display::fmt(cause, f),
        }
    }
}

#[cfg(any(test, feature = "test-util"))]
impl std::error::Error for FrameWriteError {}

/// A failed write records the cause and shuts down the socket under the write
/// lock. A poisoned lock may hide a partial write and must stay poisoned.
///
/// # Errors
/// [`WriteError::Unencodable`] leaves the socket intact;
/// [`WriteError::Disconnected`] follows a failed write and shutdown.
pub(crate) fn write_or_disconnect(
    ch: &Mutex<WireChannel>,
    frame: Frame,
    record: impl FnOnce(&io::Error),
) -> Result<(), WriteError> {
    let encoded = frame::encode(frame).map_err(WriteError::Unencodable)?;
    let mut guard = ch
        .lock_strict()
        .expect("a poisoned wire channel stays poisoned");
    guard.put(&encoded).map_err(|e| {
        record(&e);
        guard.shutdown();
        WriteError::Disconnected
    })
}

// ── Liveness ──────────────────────────────────────────────────────────

/// How often a front-end pings by default.
const PING_INTERVAL: Duration = Duration::from_secs(5);

/// The engine's silence deadline after the first ping.
#[cfg(unix)]
pub(crate) const HOST_SILENCE_DEADLINE: Duration = PING_INTERVAL.saturating_mul(6);

/// Heartbeat interval and silence deadline.
///
/// Any received frame resets the count of unanswered pings. Allow several
/// intervals per deadline. It also bounds stalled writes via
/// [`WireChannel::set_write_deadline`].
#[derive(Debug, Clone, Copy)]
pub struct Liveness {
    pub interval: Duration,
    pub deadline: Duration,
}

/// Whole ticks in `span`, clamped to `1..=u32::MAX`. A zero tick yields one.
pub(crate) fn ticks(span: Duration, tick: Duration) -> u32 {
    let count = span.as_nanos().checked_div(tick.as_nanos()).unwrap_or(1);
    u32::try_from(count).unwrap_or(u32::MAX).max(1)
}

impl Liveness {
    /// Number of unanswered `Ping`s that trigger the deadline. Counting sent
    /// probes excludes time spent suspended.
    pub(crate) fn probes(self) -> u32 {
        ticks(self.deadline, self.interval)
    }
}

impl Default for Liveness {
    fn default() -> Self {
        Self {
            interval: PING_INTERVAL,
            deadline: Duration::from_secs(25),
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    #[test]
    fn a_failed_write_is_recorded_once_and_shuts_the_channel() {
        let (channel, _peer) = WireChannel::pair().unwrap();
        channel.stream.shutdown(std::net::Shutdown::Write).unwrap();
        let writer = Mutex::new(channel);
        let recorded = std::cell::Cell::new(0);
        let error = write_or_disconnect(&writer, Frame::Ping(7), |_| {
            recorded.set(recorded.get() + 1);
        });
        assert!(matches!(error, Err(WriteError::Disconnected)));
        assert_eq!(recorded.get(), 1);
        let next = frame::encode(Frame::Ping(8)).unwrap();
        assert!(writer.lock().unwrap().put(&next).is_err());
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
