//! Connect shell streams to child descriptors and own their output drains.
//!
//! A connection owns both ends of every drain pipe: installation gives the
//! writer to the launch and retains the reader with its destination. Starting
//! drains therefore needs no access to the child or its standard streams.

use super::{Sink, Source};
use crate::process::{Launch, POLL_SLICE, Scope, StdioSpec};
use std::io::{self, Read};
use std::thread::JoinHandle;
#[cfg(target_os = "linux")]
use {
    crate::fact::StandardStream,
    rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, poll},
    rustix::io::Errno,
    std::os::fd::OwnedFd,
    std::sync::{Arc, mpsc},
};

/// Prepared child endpoints and the drains belonging to exactly those endpoints.
pub(crate) struct Connection {
    stdin: StdioSpec,
    stdout: StdioSpec,
    stderr: Stderr,
    drains: PendingDrains,
}

/// Stderr either has its own endpoint or aliases the final stdout endpoint.
enum Stderr {
    Separate(StdioSpec),
    Stdout,
}

#[derive(Clone, Copy)]
enum OutFd {
    Stdout,
    Stderr,
}

impl Connection {
    /// Borrow the shell's streams, merging outputs that share a destination.
    pub(crate) fn new(stdin: &Source, stdout: &Sink, stderr: &Sink) -> io::Result<Self> {
        let stdin = stdin.child_stdio()?;
        let mut drains = PendingDrains::default();
        let out = drains.bind(stdout, OutFd::Stdout)?;
        let stderr = if stderr.same_destination(stdout) {
            Stderr::Stdout
        } else {
            Stderr::Separate(drains.bind(stderr, OutFd::Stderr)?)
        };
        Ok(Self {
            stdin,
            stdout: out,
            stderr,
            drains,
        })
    }

    /// Consume a downstream pipe; only stderr can require a drain.
    pub(crate) fn to_pipe(
        stdin: &Source,
        stdout: os_pipe::PipeWriter,
        stderr: &Sink,
    ) -> io::Result<Self> {
        let stdin = stdin.child_stdio()?;
        let mut drains = PendingDrains::default();
        let stderr = Stderr::Separate(drains.bind(stderr, OutFd::Stderr)?);
        Ok(Self {
            stdin,
            stdout: StdioSpec::from_owned(stdout),
            stderr,
            drains,
        })
    }

    /// Transfer child-only endpoints to the launch. All preparation that can
    /// fail is complete; the caller keeps the launch and drains together.
    pub(crate) fn install(self, launch: &mut Launch) -> PendingDrains {
        launch.stdin(self.stdin).stdout(self.stdout);
        match self.stderr {
            Stderr::Separate(stderr) => {
                launch.stderr(stderr);
            }
            Stderr::Stdout => launch.dup_stdout_to_stderr(),
        }
        self.drains
    }
}

/// Lend the shell's own standard stream, so a child writing to the other
/// one reaches it directly, as inheritance would.
#[cfg(unix)]
fn lend(stream: &impl std::os::fd::AsFd) -> io::Result<StdioSpec> {
    stream
        .as_fd()
        .try_clone_to_owned()
        .map(StdioSpec::from_owned)
}

#[cfg(windows)]
fn lend(stream: &impl std::os::windows::io::AsHandle) -> io::Result<StdioSpec> {
    stream
        .as_handle()
        .try_clone_to_owned()
        .map(StdioSpec::from_owned)
}

/// Readers paired with their destinations before any drain thread exists.
#[derive(Default)]
pub(crate) struct PendingDrains(Vec<PendingDrain>);

struct PendingDrain {
    reader: os_pipe::PipeReader,
    sink: Sink,
    /// The stream this pipe serves; a merged stderr shares stdout's.
    #[cfg(target_os = "linux")]
    stream: StandardStream,
}

impl PendingDrains {
    /// Inherit the matching standard stream, lend the other standard stream,
    /// files and pipes, and drain all other destinations through an
    /// explicitly owned pipe.
    fn bind(&mut self, sink: &Sink, fd: OutFd) -> io::Result<StdioSpec> {
        match (sink, fd) {
            (Sink::Stdout, OutFd::Stdout) | (Sink::Stderr, OutFd::Stderr) => Ok(StdioSpec::Inherit),
            (Sink::Stdout, OutFd::Stderr) => lend(&io::stdout()),
            (Sink::Stderr, OutFd::Stdout) => lend(&io::stderr()),
            (Sink::File(file), _) => Ok(StdioSpec::from_owned(file.try_clone()?)),
            (Sink::Pipe { writer, .. }, _) => Ok(StdioSpec::from_owned(writer.try_clone()?)),
            _ => {
                let (reader, writer) = crate::process::cloexec_pipe()?;
                self.0.push(PendingDrain {
                    reader,
                    sink: sink.clone(),
                    #[cfg(target_os = "linux")]
                    stream: match fd {
                        OutFd::Stdout => StandardStream::Stdout,
                        OutFd::Stderr => StandardStream::Stderr,
                    },
                });
                Ok(StdioSpec::from_owned(writer))
            }
        }
    }

    /// Start every drain under the launching computation's scope, before
    /// its child exists. If a drain cannot start, dropping the launch
    /// closes every writer: the drains already started end at EOF, having
    /// carried nothing, and no child is left to tear down.
    pub(crate) fn start(self, scope: &Scope) -> io::Result<Drains> {
        self.0
            .into_iter()
            .map(|drain| drain.start(scope.clone()))
            .collect::<io::Result<Vec<_>>>()
            .map(Drains)
    }
}

const CHUNK: usize = 8 * 1024;

impl PendingDrain {
    #[cfg(target_os = "linux")]
    fn start(self, scope: Scope) -> io::Result<Running> {
        let cut = Arc::new(rustix::event::eventfd(0, EventfdFlags::CLOEXEC)?);
        let (answer, held) = mpsc::channel();
        let ours = Arc::clone(&cut);
        std::thread::Builder::new()
            .spawn(move || self.run(scope, ours, answer))
            .map(|thread| Running { thread, cut, held })
    }

    #[cfg(not(target_os = "linux"))]
    fn start(self, scope: Scope) -> io::Result<Running> {
        std::thread::Builder::new()
            .spawn(move || self.run(&scope))
            .map(|thread| Running { thread })
    }

    /// Drain until EOF or the cut. At the cut, deliver exactly what the pipe
    /// holds, flush watch tails, let the sink go, and answer with the stream
    /// if a writer still holds it. Then discard to EOF, holding nothing else:
    /// closing the pipe under a remnant would kill it with `EPIPE`.
    #[cfg(target_os = "linux")]
    fn run(self, scope: Scope, cut: Arc<OwnedFd>, answer: mpsc::Sender<StandardStream>) {
        let Self {
            reader,
            mut sink,
            stream,
        } = self;
        let mut buf = [0u8; CHUNK];
        let held = loop {
            match cut_before_read(&reader, &cut) {
                Ok(false) if carry(&mut &reader, &mut sink, &scope, &mut buf) => {}
                Ok(false) | Err(_) => break false,
                Ok(true) => break deliver_cut(&reader, &mut sink, &scope, &mut buf),
            }
        };
        sink.flush_pending();
        drop((sink, scope, cut));
        if held {
            let _ = answer.send(stream);
        }
        drop(answer);
        let _ = io::copy(&mut &reader, &mut io::sink());
    }

    /// Drain to EOF. Windows teardown may interrupt either a read or a write.
    #[cfg(not(target_os = "linux"))]
    fn run(self, scope: &Scope) {
        let Self { reader, mut sink } = self;
        let mut buf = [0u8; CHUNK];
        while carry(&mut &reader, &mut sink, scope, &mut buf) {}
        sink.flush_pending();
    }
}

/// Carry one read to the sink: `false` at EOF or on a failed read. A failed
/// or stopped write is not fatal: closing the pipe under the child would
/// change its ending.
fn carry(reader: &mut impl Read, sink: &mut Sink, scope: &Scope, buf: &mut [u8]) -> bool {
    match reader.read(buf) {
        Ok(0) => false,
        Ok(n) => {
            let _ = sink.write_under(scope, &buf[..n]);
            true
        }
        Err(e) if e.kind() == io::ErrorKind::Interrupted => true,
        #[cfg(windows)]
        Err(e) if super::aborted(&e) => true,
        Err(_) => false,
    }
}

/// Block until the reader is ready or the drain is cut: `true` on the cut.
#[cfg(target_os = "linux")]
fn cut_before_read(reader: &os_pipe::PipeReader, cut: &OwnedFd) -> io::Result<bool> {
    loop {
        let mut fds = [
            PollFd::new(cut, PollFlags::IN),
            PollFd::new(reader, PollFlags::IN),
        ];
        match poll(&mut fds, None) {
            Ok(_) => return Ok(!fds[0].revents().is_empty()),
            Err(Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
}

/// Deliver the bytes the pipe holds at the cut: `true` if a writer still
/// holds it. Hang-up is read before the count, so a pipe seen closed has
/// already received every byte it will hold.
#[cfg(target_os = "linux")]
fn deliver_cut(
    reader: &os_pipe::PipeReader,
    sink: &mut Sink,
    scope: &Scope,
    buf: &mut [u8],
) -> bool {
    let held = !hung_up(reader);
    let mut owed = reader.take(rustix::io::ioctl_fionread(reader).unwrap_or(0));
    while carry(&mut owed, sink, scope, buf) {}
    held
}

/// Whether every writer has closed the pipe. A failed check says no: the
/// stream is then reported held, never silently dropped.
#[cfg(target_os = "linux")]
fn hung_up(reader: &os_pipe::PipeReader) -> bool {
    let now = Timespec::default();
    loop {
        let mut fds = [PollFd::new(reader, PollFlags::IN)];
        match poll(&mut fds, Some(&now)) {
            Ok(_) => return fds[0].revents().contains(PollFlags::HUP),
            Err(Errno::INTR) => {}
            Err(_) => return false,
        }
    }
}

/// Running drains. Ordinary settlement joins them after owner teardown and
/// before reporting success or failure, including a failed start; an adopted
/// command's settlement hands them off instead.
/// Dropping stays non-blocking for unwinding: it detaches rather than waiting
/// for descendants that may still hold a pipe.
#[derive(Debug, Default)]
pub(crate) struct Drains(Vec<Running>);

/// A drain's thread; on Linux also the eventfd that cuts it and the channel
/// on which it answers the cut.
#[derive(Debug)]
struct Running {
    thread: JoinHandle<()>,
    #[cfg(target_os = "linux")]
    cut: Arc<OwnedFd>,
    #[cfg(target_os = "linux")]
    held: mpsc::Receiver<StandardStream>,
}

impl Drains {
    /// On cancellation, kill once to release writers. Windows also needs
    /// repeated interruption of drains blocked writing to an undrained edge.
    pub(crate) fn join_under(self, scope: &Scope, kill: impl FnOnce()) {
        let mut kill = Some(kill);
        while !self.0.iter().all(|drain| drain.thread.is_finished()) {
            if scope.is_cancelled() {
                if let Some(kill) = kill.take() {
                    kill();
                }
                #[cfg(windows)]
                self.0
                    .iter()
                    .for_each(|drain| super::interrupt(&drain.thread));
            }
            std::thread::sleep(POLL_SLICE);
        }
        for drain in self.0 {
            let _ = drain.thread.join();
        }
    }

    /// Deliver what each pipe holds now, then discard to EOF holding no sink.
    /// Returns the streams still open at the cut. Waits for each drain's
    /// delivery, never for EOF: a remnant's discarding drain ends on its own.
    #[cfg(target_os = "linux")]
    pub(crate) fn hand_off(self) -> Vec<StandardStream> {
        for drain in &self.0 {
            rustix::io::write(&*drain.cut, &1u64.to_ne_bytes())
                .expect("a fresh eventfd takes one increment");
        }
        self.0
            .into_iter()
            .filter_map(|drain| drain.held.recv().ok())
            .collect()
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
