//! A tunnel's bytes travel in frames, so that its carrier need only deliver bytes: no end of a
//! tunnel is a shutdown or a close.
//!
//! A frame is a little-endian `u16` and that many bytes. The length 0 is End: this direction is
//! whole. `u16::MAX` is Gone: the sender's last word, and it wants nothing more. After a frame that
//! fails nothing is sent, since it would be read as that frame's bytes.
//!
//! 1. Only End is an end. Gone before it, or an end of the carrier, is a loss.
//! 2. Each side says Gone once both directions have ended, or as soon as either is lost.
//! 3. It then reads until it hears Gone, for [`GRACE`] at most, and closes. A last word that finds
//!    no room waits, since the other side's application may only have paused.

use std::io::ErrorKind::{ConnectionReset, Interrupted, TimedOut, UnexpectedEof, WouldBlock};
use std::io::{self, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::panic::resume_unwind;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::sockopt::set_socket_linger;

/// A socket of either system.
pub use rustix::fd::OwnedFd;

const END: u16 = 0;
const GONE: u16 = u16::MAX;
const DATA: usize = 16 * 1024;
const GRACE: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });
/// How often a wait asks whether it is still wanted.
const LOOK: Duration = Duration::from_millis(500);
/// After a poll that said ready in vain: Windows may say so for as long as the peer has ended.
const PAUSE: Duration = Duration::from_millis(10);

/// A socket on which no thread blocks: Windows wakes none for a shutdown, and only a shutdown that
/// also sends an end wakes a write.
struct Socket {
    /// Of any address family.
    stream: TcpStream,
    stopped: Arc<AtomicBool>,
    born: Instant,
    /// How long it is waited for, and since when: milliseconds, the second from `born`.
    limit: AtomicU64,
    since: AtomicU64,
}

impl Socket {
    fn new(stream: TcpStream, stopped: Arc<AtomicBool>) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        Ok(Self {
            stream,
            stopped,
            born: Instant::now(),
            limit: AtomicU64::new(u64::MAX),
            since: AtomicU64::default(),
        })
    }

    /// Fails whatever waits for the socket longer than this from now.
    fn limit(&self, limit: Option<Duration>) {
        self.renew();
        self.limit.store(limit.map_or(u64::MAX, millis), SeqCst);
    }

    /// Counts the limit from now, if there is one.
    fn renew(&self) {
        self.since.store(millis(self.born.elapsed()), SeqCst);
    }

    fn when<T>(
        &self,
        ready: PollFlags,
        mut act: impl FnMut(&TcpStream) -> io::Result<T>,
    ) -> io::Result<T> {
        loop {
            let limit = Duration::from_millis(self.limit.load(SeqCst));
            let since = Duration::from_millis(self.since.load(SeqCst));
            let left = limit.saturating_sub(self.born.elapsed().saturating_sub(since));
            if left.is_zero() || self.stopped.load(SeqCst) {
                return Err(TimedOut.into());
            }
            let wait = Timespec::try_from(left.min(LOOK)).map_err(io::Error::other)?;
            match poll(&mut [PollFd::new(&self.stream, ready)], Some(&wait)) {
                Ok(0) | Err(Errno::INTR) => {}
                Ok(_) => match act(&self.stream) {
                    Err(e) if matches!(e.kind(), WouldBlock | Interrupted) => thread::sleep(PAUSE),
                    done => return done,
                },
                Err(e) => return Err(e.into()),
            }
        }
    }
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

impl Read for &Socket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // Not `IN`, which on Windows also tells of urgent data, that no read here takes.
        self.when(PollFlags::RDNORM, |mut stream| stream.read(buf))
    }
}

impl Write for &Socket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.when(PollFlags::OUT, |mut stream| stream.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The two directions of a fresh `carrier`, which fail soon after `stopped` is set.
///
/// # Errors
/// Returns the socket error.
pub fn split(
    carrier: impl Into<OwnedFd>,
    stopped: Arc<AtomicBool>,
) -> io::Result<(Inbound, Outbound)> {
    let socket = Arc::new(Socket::new(carrier.into().into(), stopped)?);
    let inbound = Inbound {
        carrier: BufReader::with_capacity(DATA + 2, Carrier(Arc::clone(&socket))),
        left: 0,
    };
    let outbound = Outbound {
        socket,
        torn: false,
    };
    Ok((inbound, outbound))
}

struct Carrier(Arc<Socket>);

impl Read for Carrier {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self.0).read(buf)
    }
}

/// What the other side says. A read gives 0 at its End alone, and fails for good once it is Gone.
pub struct Inbound {
    /// Holds a whole frame: a small one costs no poll of its own, and a full one leaves no tail.
    carrier: BufReader<Carrier>,
    /// Of the frame begun, or `GONE`.
    left: u16,
}

impl Inbound {
    /// Fails with `TimedOut` whatever waits for the carrier, either way, longer than this from now.
    pub fn limit(&self, limit: Option<Duration>) {
        self.socket().limit(limit);
    }

    #[must_use]
    pub fn is_stopped(&self) -> bool {
        self.socket().stopped.load(SeqCst)
    }

    fn socket(&self) -> &Arc<Socket> {
        &self.carrier.get_ref().0
    }
}

impl Read for Inbound {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == END {
            let mut length = [0; 2];
            self.carrier.read_exact(&mut length)?;
            self.left = u16::from_le_bytes(length);
            if self.left == END {
                return Ok(0);
            }
        }
        if self.left == GONE {
            return Err(ConnectionReset.into());
        }
        let most = buf.len().min(self.left.into());
        let n = self.carrier.read(&mut buf[..most])?;
        if n == 0 {
            return Err(UnexpectedEof.into());
        }
        self.left -= u16::try_from(n).expect("a read gives at most what is left");
        Ok(n)
    }
}

/// What this side says. Dropping it says Gone, on every way out.
pub struct Outbound {
    socket: Arc<Socket>,
    /// A frame failed, perhaps half written.
    torn: bool,
}

impl Outbound {
    /// # Errors
    /// Returns the carrier's error, after which nothing more can be said.
    pub fn send(&mut self, data: &[u8]) -> io::Result<()> {
        data.chunks(DATA).try_for_each(|chunk| {
            let length = u16::try_from(chunk.len()).map_err(io::Error::other)?;
            self.frame(length, chunk)
        })
    }

    /// Says that this direction is whole.
    ///
    /// # Errors
    /// Returns the carrier's error.
    pub fn end(&mut self) -> io::Result<()> {
        self.frame(END, &[])
    }

    fn frame(&mut self, length: u16, data: &[u8]) -> io::Result<()> {
        if self.torn {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let frame = [&length.to_le_bytes(), data].concat();
        let said = (&*self.socket).write_all(&frame);
        self.torn = said.is_err();
        said
    }
}

impl Drop for Outbound {
    fn drop(&mut self) {
        let _ = self.frame(GONE, &[]);
        // `OpenVMM`'s relay does not see a close alone.
        let _ = self.socket.stream.shutdown(Shutdown::Write);
    }
}

/// Joins a tunnel to `local`, giving the bytes that `local` took and those it sent.
///
/// The close of `local` resets it, unless all that was meant for it came whole. With `farewell`,
/// a `local` silent for so long after the other side's End is given up.
#[must_use]
pub fn carry(
    mut inbound: Inbound,
    mut outbound: Outbound,
    local: TcpStream,
    farewell: Option<Duration>,
) -> (u64, u64) {
    let carrier = Arc::clone(inbound.socket());
    let doomed = set_socket_linger(&local, Some(Duration::ZERO)).map_err(io::Error::from);
    let Ok(local) = doomed.and_then(|()| Socket::new(local, Arc::clone(&carrier.stopped))) else {
        return (0, 0);
    };
    let local = &local;
    let (tell, whole) = channel();
    thread::scope(|scope| {
        let up = thread::Builder::new().spawn_scoped(scope, move || {
            let sent = upload(&mut outbound, local, &whole);
            drop(outbound);
            carrier.limit(Some(GRACE));
            local.limit(Some(GRACE));
            sent
        });
        let Ok(up) = up else {
            return (0, 0);
        };
        let taken = download(&mut inbound, local, tell, farewell);
        // The other side is gone, and still hears our last word if there is room for it.
        inbound.limit(Some(GRACE));
        local.limit(Some(Duration::ZERO));
        let sent = up.join().unwrap_or_else(|panic| resume_unwind(panic));
        (taken, sent)
    })
}

/// Sends what `local` gives, and End if it ends. Returns once the other direction has ended too,
/// or at a loss.
fn upload(outbound: &mut Outbound, mut local: &Socket, whole: &Receiver<()>) -> u64 {
    let mut buf = [0; DATA];
    let mut sent = 0;
    loop {
        match local.read(&mut buf) {
            // Linux tells a reset once, perhaps to the download, and then an end. No peer is left
            // then, as when both directions have ended.
            Ok(0) if local.stream.peer_addr().is_ok() || whole.try_recv().is_ok() => break,
            Ok(n @ 1..) if outbound.send(&buf[..n]).is_ok() => sent += n as u64,
            _ => return sent,
        }
        local.renew();
    }
    if outbound.end().is_ok() {
        let _ = whole.recv();
    }
    sent
}

/// Passes on to `local` what comes, telling if it came whole, and then reads on until Gone, so
/// that the other side never writes to one that has stopped reading.
fn download(
    inbound: &mut Inbound,
    mut local: &Socket,
    tell: Sender<()>,
    farewell: Option<Duration>,
) -> u64 {
    let mut buf = [0; DATA];
    let mut taken = 0;
    let whole = loop {
        match inbound.read(&mut buf) {
            Ok(0) => break true,
            Ok(n) if local.write_all(&buf[..n]).is_ok() => taken += n as u64,
            _ => break false,
        }
    };
    if whole {
        // Told first: after the shutdown `local` may have no peer. No other line ends its writes.
        let _ = tell.send(());
        let _ = set_socket_linger(&local.stream, None);
        let _ = local.stream.shutdown(Shutdown::Write);
        local.limit(farewell);
    } else {
        local.limit(Some(Duration::ZERO));
    }
    drop(tell);
    while inbound.read(&mut buf).is_ok() {}
    taken
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
