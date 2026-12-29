//! The front-end's socket carrier: the engine runs across a duplex stream, frames
//! sent on a [`channel::Channel`] as length-prefixed JSON.

use std::io;
use std::sync::{Arc, Mutex};

use super::line::{Line, Session, small};
use crate::carrier::{
    ClientEndpoint, Disconnect, Host, ProbeError, Transport, WaitError, mint_dispatch_id,
};
use crate::carrier::{ControlRoute, ControlSender, DispatchLoss, forbid_reentry};
use crate::data::FOValue;
use crate::error::Error;
use crate::fact::{
    ConnectionClosed, ConnectionFailure, ConnectionFault, ConnectionOperation, FrameFailure,
    FrameKind, Probe, ProbeFailure, ProtocolFailure, ProtocolOperation, ProtocolPeer,
    ProtocolPhase, Reason,
};
use crate::process::Scope;
use crate::protocol::channel::{self, Liveness};
use crate::protocol::frame::encode;
use crate::protocol::{
    Attach, DispatchId, EnquiryId, Event, Fault, Frame, PROTOCOL_VERSION, Report, Run, SessionEvent,
};
use crate::shell::runtime::DeferredSink;
use crate::sync::LockExt;

/// Length-prefixed JSON transport over a duplex stream, including VM sockets and links to other
/// machines, which can fall silent without EOF. Any byte is a sign of life.
pub struct SocketTransport {
    endpoint: ClientEndpoint,
    line: Arc<Line>,
}

type Deferred = Arc<Mutex<Option<Arc<dyn DeferredSink>>>>;

/// Read until the connection ends, and say why; an end that was asked for has no cause.
fn read_from(
    line: &Line,
    mut channel: channel::Channel,
    deferred: &Deferred,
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
            Frame::Session(SessionEvent::DeferredSurface(batch)) => {
                let sink = deferred.lock_ignore_poison().clone();
                if let Some(sink) = sink {
                    let _ = sink.deliver(batch);
                }
            }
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
        let control = ControlSender::new(ControlRoute::Socket(Arc::downgrade(&line)));
        let endpoint = ClientEndpoint::new(control, disconnected);
        if let Err(e) = deadline {
            line.disconnect(Disconnect::Lost(ConnectionFailure::Closed(no_deadline(&e))));
        }
        let (reading, deferred) = (Arc::clone(&line), Arc::clone(&endpoint.deferred_sink));
        std::thread::Builder::new().spawn(move || {
            let _end = RecordEnd(&reading);
            if let Some(cause) = read_from(&reading, reader, &deferred) {
                reading.disconnect(cause);
            }
        })?;
        // Dropping it on the next refusal shuts the stream, which ends the reader.
        let transport = Self { endpoint, line };
        let writing = Arc::clone(&transport.line);
        std::thread::Builder::new().spawn(move || writing.write_to(writer))?;

        Ok(transport)
    }

    /// Tell `watch` whether the engine is silent, and from then on whenever it falls silent or
    /// is heard again.
    ///
    /// # Panics
    /// If the connection has a watcher.
    pub fn watch_silence(&self, watch: impl Fn(bool) + Send + Sync + 'static) {
        let watch = Box::new(watch);
        watch(self.line.silence().is_some());
        let first = self.line.watch.set(watch).is_ok();
        assert!(first, "one watcher hears a connection's silence");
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

    /// End the remote session and await proof that its workers have torn down.
    ///
    /// # Errors
    /// As [`Self::await_attached`].
    pub fn end(&self, within: Option<&Scope>) -> Result<(), WaitError> {
        forbid_reentry(self);
        if self.line.session() != Session::Ended {
            self.line.send(small(Frame::Detach));
        }
        // Which outlives the connection.
        (self.line).wait(within, |state| {
            (state.session == Session::Ended).then_some(())
        })
    }
}

impl Drop for SocketTransport {
    /// The session's end: the engine reads EOF.
    fn drop(&mut self) {
        self.line
            .disconnect(Disconnect::Lost(ConnectionFailure::Closed(
                ConnectionClosed::TransportDropped,
            )));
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
        within: Option<&Scope>,
    ) -> Result<Report, DispatchLoss> {
        let run = Box::new(run);
        let frame = match encode(Frame::Dispatch { id, run }) {
            Ok(frame) => frame,
            Err(e) => return Ok(Report::refused(unencodable(ProtocolOperation::Dispatch, e))),
        };
        let mut request =
            (self.line.ask(id, true, frame, within)).map_err(DispatchLoss::NotSent)?;
        loop {
            match request.next().map_err(DispatchLoss::InFlight)? {
                Event::Surface(value) => host.surface(&value),
                Event::Enquiry { id, request: asked } => {
                    let answer = answering(id, host.enquire(asked));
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
            (self.line.ask(id, false, frame, within)).map_err(ProbeError::Unanswered)?;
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
