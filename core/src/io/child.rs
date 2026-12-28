//! Connect shell streams to child descriptors and own their output drains.
//!
//! Installation transfers each writer to the launch and retains its reader
//! and destination for the drain.

use super::{PIPE_CHUNK, Sink, Source, WriteFault, pending_bytes};
use crate::fact::StandardStream;
use crate::process::{Launch, POLL_SLICE, Scope, StdioSpec};
use std::convert::Infallible;
#[cfg(all(unix, not(target_os = "linux")))]
use std::io::Write as _;
use std::io::{self, Read};
use std::ops::ControlFlow;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
#[cfg(windows)]
use {
    crate::sync::LockExt as _,
    std::sync::{
        Arc, Mutex, TryLockError,
        atomic::{AtomicBool, Ordering},
    },
};
#[cfg(target_os = "linux")]
use {
    rustix::event::{EventfdFlags, Timespec},
    std::os::fd::OwnedFd,
    std::panic::{AssertUnwindSafe, catch_unwind},
    std::sync::Arc,
};
#[cfg(unix)]
use {
    rustix::event::{PollFd, PollFlags, poll},
    rustix::io::Errno,
};

/// Prepared child endpoints and their output drains.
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

    /// Transfer child endpoints to the launch and return the drains.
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

#[cfg(unix)]
mod enclosed;

/// Duplicate a shell stream for a different child descriptor.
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
            _ => self.pipe(sink.clone(), fd),
        }
    }

    fn pipe(&mut self, sink: Sink, fd: OutFd) -> io::Result<StdioSpec> {
        let (reader, writer) = crate::process::cloexec_pipe()?;
        self.0.push(PendingDrain {
            reader,
            sink,
            stream: match fd {
                OutFd::Stdout => StandardStream::Stdout,
                OutFd::Stderr => StandardStream::Stderr,
            },
        });
        Ok(StdioSpec::from_owned(writer))
    }

    /// Start drains before spawning the child. On failure, drop the launch
    /// to close the writers and let any started drains reach EOF.
    pub(crate) fn start(self, scope: &Scope) -> io::Result<Drains> {
        self.0
            .into_iter()
            .map(|drain| drain.start(scope.clone()))
            .collect::<io::Result<Vec<_>>>()
            .map(Drains)
    }
}

const CHUNK: usize = 8 * 1024;

/// Why a program's output did not all arrive.
#[derive(Debug, thiserror::Error)]
pub(crate) enum DrainFailure {
    /// The run's output has lost its reader.
    #[error("the run's output has no reader")]
    Reader,
    /// Its pipe could not be read.
    #[error(transparent)]
    Source(#[from] io::Error),
    /// Where the stream goes refused some of it: the first refusal.
    #[error("{0}: {1}")]
    Sink(StandardStream, io::Error),
}

impl PendingDrain {
    fn start(self, scope: Scope) -> io::Result<DrainThread> {
        self.start_with(
            scope,
            #[cfg(test)]
            || {},
        )
    }

    fn start_with(
        self,
        scope: Scope,
        #[cfg(test)] setup: impl FnOnce() + Send + 'static,
    ) -> io::Result<DrainThread> {
        // Other files are given to the program itself.
        let for_terminal = matches!(self.sink, Sink::File(_));
        #[cfg(target_os = "linux")]
        let (wake, listener, disposition, requests) = {
            let wake = Arc::new(rustix::event::eventfd(0, EventfdFlags::CLOEXEC)?);
            let listener = Arc::clone(&wake);
            let (disposition, requests) = mpsc::channel();
            (wake, listener, disposition, requests)
        };
        #[cfg(all(unix, not(target_os = "linux")))]
        let (listener, wake) = crate::process::cloexec_pipe()?;
        #[cfg(windows)]
        let (cut, listener) = {
            let cut = Arc::new(ReadCut::default());
            let listener = Arc::clone(&cut);
            (cut, listener)
        };
        #[cfg(target_os = "linux")]
        let run = move || self.run_linux(scope, listener, requests);
        #[cfg(windows)]
        let interrupter = super::Interrupter::default();
        #[cfg(windows)]
        let run = {
            let adopted = interrupter.clone();
            move || {
                adopted.adopt();
                self.run_windows(&scope, &listener)
            }
        };
        #[cfg(all(unix, not(target_os = "linux")))]
        let run = move || {
            let Self {
                reader,
                mut sink,
                stream,
            } = self;
            deliver_unix(&reader, &listener, &mut sink, stream, &scope, || true)
        };
        #[cfg(test)]
        let run = move || {
            setup();
            run()
        };
        let (ending, ended) = mpsc::channel();
        let thread = thread::Builder::new().spawn(move || {
            // Outlives `run`, so `ended` disconnects only after the sink is gone.
            let _ending = ending;
            run()
        })?;
        Ok(DrainThread {
            thread,
            ended,
            for_terminal,
            #[cfg(unix)]
            wake,
            #[cfg(target_os = "linux")]
            disposition,
            #[cfg(windows)]
            cut,
            #[cfg(windows)]
            interrupter,
        })
    }

    #[cfg(target_os = "linux")]
    fn run_linux(
        self,
        scope: Scope,
        wake: Arc<OwnedFd>,
        requests: mpsc::Receiver<Disposition>,
    ) -> Result<(), DrainFailure> {
        let Self {
            reader,
            sink,
            stream,
        } = self;
        let receive = || {
            // One wake may stand for several requests: the last holds.
            let disposition = requests.try_iter().last()?;
            // A closed pipe has already received every byte it will hold.
            let closed = match &disposition {
                Disposition::HandOff(_) => hung_up(&reader),
                Disposition::Join | Disposition::Finish => Ok(true),
            };
            Some((disposition, closed))
        };
        let mut disposition = None;
        let delivery = catch_unwind(AssertUnwindSafe(|| {
            let mut sink = sink;
            deliver_unix(&reader, &*wake, &mut sink, stream, &scope, || {
                disposition = receive();
                matches!(
                    &disposition,
                    Some((Disposition::Finish | Disposition::HandOff(_), _))
                )
            })
        }));
        drop(scope);

        // A failed sink phase may precede disposition. Keep taking data so a
        // live writer can exit, but still listen for the disposition.
        let disposition = disposition.or_else(|| {
            let over =
                |end: &Result<(), DrainFailure>| !matches!(end, Err(DrainFailure::Source(_)));
            if delivery.as_ref().is_ok_and(over)
                || matches!(discard_until_request(&reader, &wake), Ok(false))
            {
                None
            } else {
                receive()
            }
        });
        drop((wake, requests));
        match disposition {
            Some((Disposition::HandOff(reply), closed)) => {
                let held = (!matches!(&closed, Ok(true))).then_some(stream);
                let probe = closed.map(|_| ()).map_err(DrainFailure::from);
                let delivery = delivery.map(|result| result.and(probe));
                let _ = reply.send((held, delivery));
                if held.is_some() {
                    let _ = io::copy(&mut &reader, &mut io::sink());
                }
                Ok(())
            }
            _ => delivery.unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
        }
    }

    #[cfg(windows)]
    fn run_windows(self, scope: &Scope, cut: &ReadCut) -> Result<(), DrainFailure> {
        let Self {
            reader,
            sink,
            stream,
        } = self;
        let mut window = cut.in_read_window.lock_ignore_poison();
        let mut sink = sink;
        let mut refused = Ok(());
        let mut buf = [0; CHUNK];
        let result = loop {
            if cut.requested.load(Ordering::Acquire) {
                break deliver_cut(&reader, &mut sink, &mut refused, scope, &mut buf);
            }
            *window = true;
            drop(window);
            let read = read_chunk(&mut &reader, scope, &mut buf);
            window = cut.in_read_window.lock_ignore_poison();
            *window = false;
            match read.map(|read| deliver(&mut sink, &mut refused, scope, &buf, read)) {
                Ok(ControlFlow::Continue(())) => {}
                Ok(ControlFlow::Break(end)) => break end,
                Err(error) => break Err(error.into()),
            }
        };
        drop(sink);
        drop(window);
        result.and_then(|()| refused.map_err(|e| DrainFailure::Sink(stream, e)))
    }
}

/// `None` means no bytes were consumed and control must be checked again.
fn read_chunk(reader: &mut impl Read, scope: &Scope, buf: &mut [u8]) -> io::Result<Option<usize>> {
    #[cfg(test)]
    tests::checkpoint(tests::Point::BeforeRead)?;
    let result = super::blocking(scope, || reader.read(buf));
    #[cfg(test)]
    tests::checkpoint(tests::Point::AfterRead)?;
    match result {
        Err(e) if e.kind() == io::ErrorKind::Interrupted => Ok(None),
        #[cfg(windows)]
        Err(e) if super::aborted(&e) => Ok(None),
        result => result.map(Some),
    }
}

/// Pass on what [`read_chunk`] read. `Break` ends the drain, at EOF or once the
/// destination has no reader: its pipe then closes, so the child hears of that
/// as if it wrote there itself, and ral does where it was the run's own output.
/// Any other fault is kept in `refused` and the drain reads on.
fn deliver(
    sink: &mut Sink,
    refused: &mut io::Result<()>,
    scope: &Scope,
    buf: &[u8],
    read: Option<usize>,
) -> ControlFlow<Result<(), DrainFailure>> {
    let mut keep = |fault| {
        if refused.is_ok() {
            *refused = Err(fault);
        }
    };
    match read {
        None => ControlFlow::Continue(()),
        Some(0) => ControlFlow::Break(Ok(())),
        // Each piece lands under a stop too, where it finds room.
        Some(n) => match (buf[..n].chunks(PIPE_CHUNK))
            .try_for_each(|piece| sink.write_under(scope, piece))
        {
            Err(WriteFault::BrokenPipe) if sink.is_stdout() => {
                ControlFlow::Break(Err(DrainFailure::Reader))
            }
            Err(WriteFault::BrokenPipe) => {
                // A redirect's FIFO: the program may have written its last.
                if sink.is_file() {
                    keep(io::ErrorKind::BrokenPipe.into());
                }
                ControlFlow::Break(Ok(()))
            }
            Err(WriteFault::Io(e)) => {
                keep(e);
                ControlFlow::Continue(())
            }
            // The scope tells of its own stop.
            Ok(()) | Err(WriteFault::Stopped(_)) => ControlFlow::Continue(()),
        },
    }
}

#[cfg(unix)]
fn deliver_unix(
    reader: &os_pipe::PipeReader,
    wake: &impl std::os::fd::AsFd,
    sink: &mut Sink,
    stream: StandardStream,
    scope: &Scope,
    on_wake: impl FnMut() -> bool,
) -> Result<(), DrainFailure> {
    let mut refused = Ok(());
    pass_on(reader, wake, sink, &mut refused, scope, on_wake)
        .and_then(|()| refused.map_err(|e| DrainFailure::Sink(stream, e)))
}

#[cfg(unix)]
fn pass_on(
    mut reader: &os_pipe::PipeReader,
    wake: &impl std::os::fd::AsFd,
    sink: &mut Sink,
    refused: &mut io::Result<()>,
    scope: &Scope,
    mut on_wake: impl FnMut() -> bool,
) -> Result<(), DrainFailure> {
    let mut buf = [0; CHUNK];
    let mut wake = Some(wake);
    loop {
        if cut_before_read(reader, &mut wake)? {
            if on_wake() {
                return deliver_cut(reader, sink, refused, scope, &mut buf);
            }
            // Poll again: the wake said nothing about the source.
            continue;
        }
        let read = read_chunk(&mut reader, scope, &mut buf)?;
        if let ControlFlow::Break(end) = deliver(sink, refused, scope, &buf, read) {
            return end;
        }
    }
}

#[cfg(unix)]
fn cut_before_read(
    reader: &os_pipe::PipeReader,
    wake: &mut Option<&impl std::os::fd::AsFd>,
) -> io::Result<bool> {
    while let Some(listener) = *wake {
        let mut fds = [
            PollFd::new(listener, PollFlags::IN),
            PollFd::new(reader, PollFlags::IN),
        ];
        match poll(&mut fds, None) {
            Ok(_) => {
                let events = fds[0].revents();
                if events.intersects(PollFlags::ERR | PollFlags::NVAL) {
                    return Err(io::Error::other("drain wake descriptor failed"));
                }
                if events.intersects(PollFlags::IN | PollFlags::HUP) {
                    // eventfd reads a u64; pipe readability can also be EOF.
                    let mut request = [0u8; if cfg!(target_os = "linux") { 8 } else { 1 }];
                    match rustix::io::read(listener, &mut request) {
                        Ok(0) => {
                            *wake = None;
                            break;
                        }
                        Ok(_) => return Ok(true),
                        Err(Errno::INTR) => continue,
                        Err(error) => return Err(error.into()),
                    }
                }
                let source = fds[1].revents();
                if source.intersects(PollFlags::ERR | PollFlags::NVAL) {
                    return Err(io::Error::other("drain source descriptor failed"));
                }
                if !source.is_empty() {
                    break;
                }
            }
            Err(Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(false)
}

fn deliver_cut(
    reader: &os_pipe::PipeReader,
    sink: &mut Sink,
    refused: &mut io::Result<()>,
    scope: &Scope,
    buf: &mut [u8],
) -> Result<(), DrainFailure> {
    #[cfg(test)]
    tests::checkpoint(tests::Point::BeforeCount)?;
    let mut prefix = reader.take(pending_bytes(reader)?);
    #[cfg(test)]
    tests::checkpoint(tests::Point::AfterCount)?;
    while prefix.limit() != 0 {
        let read = read_chunk(&mut prefix, scope, buf)?;
        if let ControlFlow::Break(end) = deliver(sink, refused, scope, buf, read) {
            return end;
        }
    }
    Ok(())
}

/// True on wake; false on EOF.
#[cfg(target_os = "linux")]
fn discard_until_request(mut reader: &os_pipe::PipeReader, wake: &OwnedFd) -> io::Result<bool> {
    let mut wake = Some(wake);
    let mut buf = [0; CHUNK];
    while !cut_before_read(reader, &mut wake)? {
        match reader.read(&mut buf) {
            Ok(0) => return Ok(false),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

#[cfg(target_os = "linux")]
fn hung_up(reader: &os_pipe::PipeReader) -> io::Result<bool> {
    let now = Timespec::default();
    loop {
        let mut fds = [PollFd::new(reader, PollFlags::IN)];
        match poll(&mut fds, Some(&now)) {
            Ok(_) => {
                let source = fds[0].revents();
                if source.intersects(PollFlags::ERR | PollFlags::NVAL) {
                    return Err(io::Error::other("drain source descriptor failed"));
                }
                return Ok(source.contains(PollFlags::HUP));
            }
            Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// Drain threads detach on drop because descendants may still hold the pipes.
#[derive(Debug, Default)]
pub(crate) struct Drains(Vec<DrainThread>);

type Delivery = thread::Result<Result<(), DrainFailure>>;

#[cfg(target_os = "linux")]
#[derive(Debug)]
enum Disposition {
    Join,
    Finish,
    HandOff(mpsc::Sender<(Option<StandardStream>, Delivery)>),
}

#[cfg(windows)]
#[derive(Debug, Default)]
struct ReadCut {
    requested: AtomicBool,
    in_read_window: Mutex<bool>,
}

#[derive(Debug)]
struct DrainThread {
    thread: JoinHandle<Result<(), DrainFailure>>,
    /// Disconnects when the thread returns or unwinds.
    ended: mpsc::Receiver<Infallible>,
    /// It stands for a terminal, whose holders nobody waits for.
    for_terminal: bool,
    #[cfg(target_os = "linux")]
    wake: Arc<OwnedFd>,
    #[cfg(target_os = "linux")]
    disposition: mpsc::Sender<Disposition>,
    #[cfg(all(unix, not(target_os = "linux")))]
    wake: os_pipe::PipeWriter,
    #[cfg(windows)]
    cut: Arc<ReadCut>,
    #[cfg(windows)]
    interrupter: super::Interrupter,
}

impl DrainThread {
    #[cfg(target_os = "linux")]
    fn request_finish(&self) {
        self.request(Disposition::Finish);
    }

    #[cfg(target_os = "linux")]
    fn request(&self, disposition: Disposition) {
        if self.disposition.send(disposition).is_err() {
            return;
        }
        loop {
            match rustix::io::write(&*self.wake, &1u64.to_ne_bytes()) {
                Err(Errno::INTR) => {}
                result => {
                    result.expect("an eventfd takes these few increments");
                    return;
                }
            }
        }
    }

    #[cfg(all(unix, not(target_os = "linux")))]
    fn request_finish(&self) {
        match (&self.wake).write_all(&[1]) {
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {}
            result => result.expect("a fresh wake pipe takes one byte"),
        }
    }

    #[cfg(windows)]
    fn request_finish(&self) {
        self.cut.requested.store(true, Ordering::Release);
    }

    #[cfg(windows)]
    fn interrupt(&self) {
        self.interrupter.interrupt(&self.thread, |_| true);
    }

    #[cfg(windows)]
    fn interrupt_read(&self) {
        let window = match self.cut.in_read_window.try_lock() {
            Ok(window) => window,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        if *window {
            self.interrupt();
        }
    }
}

/// The first panic, else a lost reader, which stops the run, else the first loss.
fn combine_delivery(first: Delivery, next: Delivery) -> Delivery {
    first.and_then(|first| {
        next.map(|next| match (first, next) {
            (Err(DrainFailure::Reader), _) | (_, Err(DrainFailure::Reader)) => {
                Err(DrainFailure::Reader)
            }
            (first, next) => first.and(next),
        })
    })
}

impl Drains {
    /// Wait for end of file; a pipe that stands for a terminal is only emptied.
    /// Once cancelled, kill once and take only what the pipes then hold: a
    /// process that left the group may never close them.
    pub(crate) fn join_under(self, scope: &Scope, kill: impl FnOnce()) -> Result<(), DrainFailure> {
        for drain in &self.0 {
            if drain.for_terminal {
                drain.request_finish();
            }
            #[cfg(target_os = "linux")]
            if !drain.for_terminal {
                drain.request(Disposition::Join);
            }
        }
        let held = self.0.iter().any(|drain| {
            loop {
                match drain.ended.recv_timeout(POLL_SLICE) {
                    Err(mpsc::RecvTimeoutError::Timeout) if scope.is_cancelled() => break true,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    _ => break false,
                }
            }
        });
        if held {
            // The count each drain takes is after the kill: nothing said before it is lost.
            kill();
            self.0.iter().for_each(DrainThread::request_finish);
            // Windows reads and sink writes block until interrupted.
            #[cfg(windows)]
            while self.0.iter().any(|drain| !drain.thread.is_finished()) {
                self.0.iter().for_each(DrainThread::interrupt);
                thread::sleep(POLL_SLICE);
            }
        }
        self.joined()
    }

    /// Deliver each pipe's finite prefix, release the sinks and close the readers.
    pub(crate) fn finish_cut(self) -> Result<(), DrainFailure> {
        for drain in &self.0 {
            drain.request_finish();
        }
        #[cfg(windows)]
        while self.0.iter().any(|drain| !drain.thread.is_finished()) {
            for drain in &self.0 {
                if !drain.thread.is_finished() {
                    drain.interrupt_read();
                }
            }
            thread::sleep(POLL_SLICE);
        }
        self.joined()
    }

    fn joined(self) -> Result<(), DrainFailure> {
        self.0
            .into_iter()
            .map(|drain| drain.thread.join())
            .fold(Ok(Ok(())), combine_delivery)
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }

    /// Cut sink delivery, leaving held pipes draining without their sinks.
    #[cfg(target_os = "linux")]
    pub(crate) fn hand_off(
        self,
    ) -> (
        Vec<StandardStream>,
        thread::Result<Result<(), DrainFailure>>,
    ) {
        let replies: Vec<_> = self
            .0
            .into_iter()
            .map(|drain| {
                let (reply, answer) = mpsc::channel();
                drain.request(Disposition::HandOff(reply));
                (drain.thread, answer)
            })
            .collect();
        let mut held = Vec::new();
        let delivery = replies
            .into_iter()
            .map(|(thread, answer)| {
                match answer.recv() {
                    Ok((stream, delivery)) => {
                        held.extend(stream);
                        delivery
                    }
                    // The worker finished before taking the request.
                    Err(_) => thread.join(),
                }
            })
            .fold(Ok(Ok(())), combine_delivery);
        (held, delivery)
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
