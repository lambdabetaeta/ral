//! The init wire: engine serial prologues on `CONTROL`/`FACTORY`, and host engine-reap and
//! machine-halt requests to guest PID 1 on `ports::INIT`.

use std::fmt;
use std::io::{self, Read, Write};
use std::time::Duration;

use crate::codec::{Cursor, put_text};
use crate::packet;

/// How long an ended session's processes get to die before guest init reports remnants.
pub const SESSION_GRACE: Duration = Duration::from_secs(2);
/// How long guest init waits on `Request::Reap` for an engine and its session to finish burial.
pub const REAP_PATIENCE: Duration = Duration::from_secs(5);
/// How long the host waits on a `ports::INIT` `Request::Reap` exchange.
pub const HOST_REAP_TIMEOUT: Duration = Duration::from_secs(8);

const _: () = assert!(
    SESSION_GRACE.as_nanos() < REAP_PATIENCE.as_nanos()
        && REAP_PATIENCE.as_nanos() < HOST_REAP_TIMEOUT.as_nanos()
);

const REAP: u8 = 0;
const HALT: u8 = 1;

const REAPED: u8 = 0;
const UNKNOWN: u8 = 1;
const TIMED_OUT: u8 = 2;
const REMNANTS: u8 = 3;

/// Monotonic engine identifier written by guest PID 1 as an 8-byte little-endian prologue before
/// handing the wire to the engine (`Serial(0)` on `CONTROL`, `Serial(1..)` on `FACTORY`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Serial(pub u64);

impl fmt::Display for Serial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl Serial {
    /// # Errors
    /// Returns any I/O failure writing the 8-byte little-endian prologue.
    pub fn write_prologue(&self, mut w: impl Write) -> io::Result<()> {
        w.write_all(&self.0.to_le_bytes())
    }

    /// # Errors
    /// Returns any I/O failure (including `UnexpectedEof`) reading the 8-byte little-endian prologue.
    pub fn read_prologue(mut r: impl Read) -> io::Result<Self> {
        let mut bytes = [0u8; 8];
        r.read_exact(&mut bytes)?;
        Ok(Self(u64::from_le_bytes(bytes)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Kill the engine's process group and empty its session cgroup, answering with [`Answer`].
    Reap(Serial),
    /// One-way graceful guest power-off request; PID 1 sends no answer frame.
    Halt,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Reaped,
    NotReaped(NotReaped),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotReaped {
    Unknown(Serial),
    TimedOut,
    Remnants(String),
}

impl fmt::Display for NotReaped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(serial) => {
                write!(f, "guest init has never minted engine serial {serial}")
            }
            Self::TimedOut => write!(
                f,
                "guest init could not certify that the engine and its session stopped: they \
                 outlasted its {} s patience, or the machine began to stop first",
                REAP_PATIENCE.as_secs()
            ),
            Self::Remnants(why) => write!(
                f,
                "guest init could not certify that the engine left no remnants: {why}"
            ),
        }
    }
}

impl Request {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Reap(serial) => [[REAP].as_slice(), &serial.0.to_le_bytes()].concat(),
            Self::Halt => vec![HALT],
        }
    }

    /// # Errors
    /// Refuses a malformed frame, naming the field and its byte offset.
    pub fn decode(frame: &[u8]) -> Result<Self, String> {
        let mut cursor = Cursor::new("init", "request", frame);
        let request = match cursor.byte("kind")? {
            REAP => Self::Reap(Serial(cursor.u64("serial")?)),
            HALT => Self::Halt,
            other => {
                return Err(cursor.bad(
                    0,
                    "kind",
                    format_args!("is {other}, not 0 (Reap) or 1 (Halt)"),
                ));
            }
        };
        cursor.end(request)
    }
}

impl Answer {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Reaped => vec![REAPED],
            Self::NotReaped(NotReaped::Unknown(serial)) => {
                [[UNKNOWN].as_slice(), &serial.0.to_le_bytes()].concat()
            }
            Self::NotReaped(NotReaped::TimedOut) => vec![TIMED_OUT],
            Self::NotReaped(NotReaped::Remnants(why)) => {
                let mut frame = vec![REMNANTS];
                put_text(&mut frame, why);
                frame
            }
        }
    }

    /// # Errors
    /// Refuses a malformed frame, naming the field and its byte offset.
    pub fn decode(frame: &[u8]) -> Result<Self, String> {
        let mut cursor = Cursor::new("init", "answer", frame);
        let answer = match cursor.byte("kind")? {
            REAPED => Self::Reaped,
            UNKNOWN => Self::NotReaped(NotReaped::Unknown(Serial(cursor.u64("serial")?))),
            TIMED_OUT => Self::NotReaped(NotReaped::TimedOut),
            REMNANTS => Self::NotReaped(NotReaped::Remnants(cursor.text("remnants")?.to_owned())),
            other => {
                return Err(cursor.bad(
                    0,
                    "kind",
                    format_args!(
                        "is {other}, not 0 (Reaped), 1 (Unknown), 2 (TimedOut) or 3 (Remnants)"
                    ),
                ));
            }
        };
        cursor.end(answer)
    }
}

#[derive(Debug)]
pub enum ReadError {
    Frame(packet::Error),
    Malformed(String),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Frame(err) => fmt::Display::fmt(err, f),
            Self::Malformed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for ReadError {}

impl From<packet::Error> for ReadError {
    fn from(err: packet::Error) -> Self {
        Self::Frame(err)
    }
}

/// # Errors
/// Returns any framing or I/O failure writing the request frame.
pub fn write_request(w: &mut impl Write, request: &Request) -> Result<(), packet::Error> {
    packet::write_frame(w, &request.encode())
}

/// # Errors
/// Returns any framing, I/O, or payload-decoding failure reading a request frame.
pub fn read_request(r: &mut impl Read) -> Result<Request, ReadError> {
    let frame = packet::read_frame(r)?;
    Request::decode(&frame).map_err(ReadError::Malformed)
}

/// # Errors
/// Returns any framing or I/O failure writing the answer frame.
pub fn write_answer(w: &mut impl Write, answer: &Answer) -> Result<(), packet::Error> {
    packet::write_frame(w, &answer.encode())
}

/// # Errors
/// Returns any framing, I/O, or payload-decoding failure reading an answer frame.
pub fn read_answer(r: &mut impl Read) -> Result<Answer, ReadError> {
    let frame = packet::read_frame(r)?;
    Answer::decode(&frame).map_err(ReadError::Malformed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serial_prologue_round_trips_in_little_endian() {
        let serial = Serial(0x0102_0304_0506_0708);
        let mut wire = Vec::new();
        serial.write_prologue(&mut wire).unwrap();
        assert_eq!(wire, [8, 7, 6, 5, 4, 3, 2, 1]);
        assert_eq!(Serial::read_prologue(wire.as_slice()).unwrap(), serial);
    }

    #[test]
    fn every_frame_round_trips() {
        for request in [Request::Reap(Serial(u64::MAX)), Request::Halt] {
            let mut wire = Vec::new();
            write_request(&mut wire, &request).unwrap();
            assert_eq!(read_request(&mut wire.as_slice()).unwrap(), request);
        }
        for answer in [
            Answer::Reaped,
            Answer::NotReaped(NotReaped::Unknown(Serial(99))),
            Answer::NotReaped(NotReaped::TimedOut),
            Answer::NotReaped(NotReaped::Remnants("pids 7, 8 remain".to_owned())),
        ] {
            let mut wire = Vec::new();
            write_answer(&mut wire, &answer).unwrap();
            assert_eq!(read_answer(&mut wire.as_slice()).unwrap(), answer);
        }
    }

    #[test]
    fn malformed_frames_are_refused() {
        let request = Request::decode(&[2]).unwrap_err();
        assert!(
            request.contains("byte 0") && request.contains("`kind` is 2"),
            "{request}"
        );
        let answer = Answer::decode(&[4]).unwrap_err();
        assert!(
            answer.contains("byte 0") && answer.contains("`kind` is 4"),
            "{answer}"
        );
        let reap = Request::Reap(Serial(7)).encode();
        assert!((0..reap.len()).all(|len| Request::decode(&reap[..len]).is_err()));
    }
}
