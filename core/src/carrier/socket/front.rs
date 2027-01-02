//! The front-end's socket carrier: the engine runs across a duplex stream, frames
//! sent on a [`channel::Channel`] as length-prefixed JSON.

use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::line::{Hearing, Line, Session, small};
use crate::carrier::{
    ClientEndpoint, Disconnect, Host, ProbeError, Transport, WaitError, mint_dispatch_id,
};
use crate::carrier::{DispatchLoss, forbid_reentry};
use crate::data::FOValue;
use crate::error::Error;
use crate::fact::{
    ConnectionClosed, ConnectionFailure, ConnectionFault, ConnectionOperation, FrameFailure,
    FrameKind, IoOperation, IoSubject, Probe, ProbeFailure, ProtocolFailure, ProtocolOperation,
    ProtocolPeer, ProtocolPhase, Reason,
};
use crate::process::{Scope, SessionScope};
use crate::protocol::channel::{self, Liveness};
use crate::protocol::frame::encode;
use crate::protocol::{
    Attach, DispatchId, EnquiryId, Event, Fault, Frame, PROTOCOL_VERSION, Report, Run, SessionEvent,
};
use crate::shell::runtime::{SessionHost, no_enquiry_handler};
use crate::sync::LockExt;

/// Length-prefixed JSON transport over a duplex stream, including VM sockets and links to other
/// machines, which can fall silent without EOF. Any byte is a sign of life.
pub struct SocketTransport {
    endpoint: ClientEndpoint,
    line: Arc<Line>,
}

type Installed = Arc<Mutex<Option<Arc<dyn SessionHost>>>>;

/// Read until the connection ends, and say why; an end that was asked for has no cause.
fn read_from(
    line: &Arc<Line>,
    mut channel: channel::Channel,
    installed: &Installed,
) -> Option<Disconnect> {
    let closed = |cause| Some(Disconnect::Lost(ConnectionFailure::Closed(cause)));
    loop {
        let read = channel.read_frame_at(line.liveness.interval, |came| line.heard(came));
        let (frame, size) = match read {
            Ok(Some(read)) => read,
            Ok(None) => return closed(ConnectionClosed::Eof(ProtocolPeer::Engine)),
            Err(FrameFailure::Version(engine)) => {
                let refusal = super::mismatch(PROTOCOL_VERSION, engine);
                return Some(Disconnect::Refused(refusal.into()));
            }
            Err(failure) => return closed(ConnectionClosed::Frame(failure)),
        };
        match frame {
            Frame::Event { id, event } => line.deliver(id, event, size),
            Frame::Session(SessionEvent::Surface(ev)) => {
                let host = installed.lock_ignore_poison().clone();
                if let Some(host) = host {
                    let _ = host.deliver(&SessionScope::of_process(), ev);
                }
            }
            Frame::Session(SessionEvent::Enquiry { id, run, request }) => {
                let host = installed.lock_ignore_poison().clone();
                answer_worker(line, host, id, run, request);
            }
            Frame::Session(SessionEvent::Withdrawn(id)) => line.withdraw(id),
            Frame::Session(SessionEvent::Attached) => line.enter(Session::Attached),
            Frame::Session(SessionEvent::Ended) => {
                line.enter(Session::Ended);
                return None;
            }
            Frame::Session(SessionEvent::Refused(why)) => return Some(Disconnect::Refused(why)),
            Frame::Pong(_) => {}
            other => return Some(unexpected(line, other.kind())),
        }
    }
}

fn unexpected(line: &Line, actual: FrameKind) -> Disconnect {
    let phase = match line.session() {
        Session::New | Session::Opening => ProtocolPhase::AwaitAttach,
        Session::Attached | Session::Ended => ProtocolPhase::Attached,
    };
    Disconnect::Lost(ConnectionFailure::Faulted(
        ConnectionFault::UnexpectedFrame {
            receiver: ProtocolPeer::Frontend,
            phase,
            actual,
        },
    ))
}

/// Answer a worker on a thread of its own, so that the reader goes on.
fn answer_worker(
    line: &Arc<Line>,
    host: Option<Arc<dyn SessionHost>>,
    id: EnquiryId,
    run: Option<DispatchId>,
    request: FOValue,
) {
    let Some(scope) = line.open_enquiry(id, run) else {
        return;
    };
    let weak = Arc::downgrade(line);
    let spawned = std::thread::Builder::new().spawn(move || {
        // A panic is an answer too. `host` is dropped before the enquiry is taken out.
        let answer = catch_unwind(AssertUnwindSafe(move || match host {
            Some(host) => host.enquire(request, &scope),
            None => Err(no_enquiry_handler()),
        }))
        .unwrap_or_else(|_| Err(Error::new(ProtocolFailure::HostPanicked)));
        if let Some(line) = weak.upgrade() {
            line.settle(id, answering(id, answer));
        }
    });
    if let Err(e) = spawned {
        let thread = IoSubject::Thread("enquiry".into());
        let refused = Error::io(IoOperation::StartThread, thread, &e);
        line.settle(id, answering(id, Err(refused)));
    }
}

/// On every exit, a panic's too, a cause is recorded.
struct RecordEnd<'a>(&'a Line);

impl Drop for RecordEnd<'_> {
    fn drop(&mut self) {
        self.0
            .disconnect(Disconnect::Lost(ConnectionFailure::Closed(
                ConnectionClosed::ReaderThreadEnded,
            )));
    }
}

/// What it means that the system refused a write deadline.
fn no_deadline(error: &io::Error) -> ConnectionClosed {
    // Darwin says EINVAL of any option once the peer has gone.
    let gone = cfg!(target_vendor = "apple")
        && error.raw_os_error().is_some()
        && error.kind() == io::ErrorKind::InvalidInput;
    if gone {
        ConnectionClosed::Eof(ProtocolPeer::Engine)
    } else {
        ConnectionClosed::Io {
            operation: ConnectionOperation::SetWriteDeadline,
            cause: crate::io::failure(error),
        }
    }
}

fn unencodable(operation: ProtocolOperation, cause: crate::fact::FrameTooLarge) -> Reason {
    ProtocolFailure::Unencodable { operation, cause }.into()
}

impl SocketTransport {
    /// Drive the protocol over an existing duplex `stream`.
    ///
    /// [`channel::Stream`] accepts guest VM connections, including Virtualization.framework
    /// `AF_VSOCK` and `OpenVMM` `AF_UNIX`. From [`SocketTransport::attach`] on the engine
    /// is held to `liveness`.
    ///
    /// # Errors
    /// Returns `Err` if the stream cannot be duplicated into separate read
    /// and write handles, or the threads that serve them cannot be started.
    pub fn adopt(stream: impl Into<channel::Stream>, liveness: Liveness) -> io::Result<Self> {
        let reader = channel::Channel::from_stream(stream);
        let writer = reader.try_clone()?;
        let deadline = writer.set_write_deadline(liveness.deadline);

        let disconnected = Arc::default();
        let line = Arc::new(Line::new(
            writer.try_clone()?,
            Arc::clone(&disconnected),
            liveness,
        ));
        let endpoint = ClientEndpoint {
            disconnected,
            ..ClientEndpoint::default()
        };
        if let Err(e) = deadline {
            line.disconnect(Disconnect::Lost(ConnectionFailure::Closed(no_deadline(&e))));
        }
        let (reading, installed) = (Arc::clone(&line), Arc::clone(&endpoint.session_host));
        std::thread::Builder::new().spawn(move || {
            let _end = RecordEnd(&reading);
            if let Some(cause) = read_from(&reading, reader, &installed) {
                reading.lose(cause);
            }
        })?;
        // Dropping it on the next refusal shuts the stream, which ends the reader.
        let transport = Self { endpoint, line };
        let writing = Arc::clone(&transport.line);
        std::thread::Builder::new().spawn(move || writing.write_to(writer))?;

        Ok(transport)
    }

    /// Tell `watch` how it stands with the engine, and from then on whenever that changes.
    ///
    /// # Panics
    /// If the connection has a watcher.
    pub fn watch(&self, watch: impl Fn(Hearing) + Send + Sync + 'static) {
        let mut watching = self.line.watch.lock_ignore_poison();
        assert!(watching.is_none(), "a connection has one watcher");
        // Latched before its reader asks for the watcher.
        if self.disconnect_cause().is_some() {
            return watch(Hearing::Ended);
        }
        watch(Hearing::of(self.line.silence().is_some()));
        *watching = Some(Box::new(watch));
    }

    /// Send the required first frame, `Attach`, on which the heartbeat starts.
    /// Call [`Self::await_attached`] for the verdict.
    pub fn attach(&self, attach: Attach) {
        match encode(Frame::Attach(attach)) {
            Ok(frame) => self.line.open(frame),
            Err(e) => {
                let refusal = Error::new(unencodable(ProtocolOperation::Attach, e));
                self.disconnect(Disconnect::Refused(refusal.into()));
            }
        }
    }

    /// Wait for the engine to answer `Attach`, for as long as the liveness's patience.
    ///
    /// # Errors
    /// A refused `Attach`, a closed connection, or no answer: in time, or
    /// before `within` was cancelled over a silent engine.
    pub fn await_attached(&self, within: Option<&Scope>) -> Result<(), WaitError> {
        self.line.wait(within, |state| {
            (state.session == Session::Attached && self.disconnect_cause().is_none()).then_some(())
        })
    }

    /// End the remote session, await proof that its workers have torn down, and disconnect: no
    /// thread answers a worker once this returns.
    ///
    /// # Errors
    /// As [`Self::await_attached`].
    pub fn end(&self, within: Option<&Scope>) -> Result<(), WaitError> {
        forbid_reentry(self);
        if self.line.session() != Session::Ended {
            self.line.send(small(Frame::Detach));
        }
        // Which outlives the connection.
        let ended = (self.line).wait(within, |state| {
            (state.session == Session::Ended).then_some(())
        });
        self.line.close();
        ended
    }
}

impl Drop for SocketTransport {
    /// The session's end: the engine reads EOF.
    fn drop(&mut self) {
        drop(self.line.watch.lock_ignore_poison().take());
        self.line.close();
    }
}

/// `answer`, or an error in its place that says why it cannot be sent.
fn answering(id: EnquiryId, answer: Result<FOValue, Error>) -> crate::protocol::frame::Encoded {
    let answer = answer.map_err(Fault::from);
    encode(Frame::Answer { id, answer }).unwrap_or_else(|e| {
        let refusal = Error::new(unencodable(ProtocolOperation::Answer, e));
        small(Frame::Answer {
            id,
            answer: Err(refusal.into()),
        })
    })
}

impl Transport for SocketTransport {
    fn endpoint(&self) -> &ClientEndpoint {
        &self.endpoint
    }

    fn dispatch(
        &self,
        id: DispatchId,
        run: Run,
        host: &mut dyn Host,
        within: &Scope,
    ) -> Result<Report, DispatchLoss> {
        let limit = run.wall.unwrap_or(Duration::MAX);
        let run = Box::new(run);
        let frame = match encode(Frame::Dispatch { id, run }) {
            Ok(frame) => frame,
            Err(e) => return Ok(Report::refused(unencodable(ProtocolOperation::Dispatch, e))),
        };
        let listener = Some(host.listener());
        let mut request = (self
            .line
            .ask(id, Some(limit), frame, Some(within), listener))
        .map_err(DispatchLoss::NotSent)?;
        loop {
            match request.next().map_err(DispatchLoss::InFlight)? {
                Event::Surface(_) => unreachable!("`deliver` tells a surface and queues none"),
                Event::Enquiry { id, request: asked } => {
                    let answer = answering(id, host.enquire(asked, &request.scope));
                    request.answer(answer).map_err(DispatchLoss::InFlight)?;
                }
                Event::Reading(_) => {
                    let fault = ConnectionFailure::Faulted(ConnectionFault::ReadingForDispatch);
                    let lost = self.disconnect(Disconnect::Lost(fault));
                    return Err(DispatchLoss::InFlight(WaitError::Disconnected(lost)));
                }
                Event::Report(report) => return Ok(report),
            }
        }
    }

    fn probe(&self, probe: &Probe, within: Option<&Scope>) -> Result<FOValue, ProbeError> {
        forbid_reentry(self);
        let id = mint_dispatch_id();
        let rejected = |cause| ProbeError::Rejected {
            probe: probe.clone(),
            cause,
        };
        let asked = Frame::Probe {
            id,
            probe: probe.clone(),
        };
        let frame = encode(asked).map_err(|e| rejected(ProbeFailure::Unencodable(e)))?;
        let mut request =
            (self.line.ask(id, None, frame, within, None)).map_err(ProbeError::Unanswered)?;
        match request.next().map_err(ProbeError::Unanswered)? {
            Event::Reading(answer) => answer.map_err(rejected),
            Event::Surface(_) | Event::Enquiry { .. } | Event::Report(_) => {
                let lost = self.disconnect(unexpected(&self.line, FrameKind::Event));
                Err(ProbeError::Unanswered(WaitError::Disconnected(lost)))
            }
        }
    }

    /// Also shuts the connection, so the engine sees EOF.
    fn disconnect(&self, cause: Disconnect) -> Disconnect {
        self.line.disconnect(cause)
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
