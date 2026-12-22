//! Length-prefixed frames for the engine wire in [`crate::protocol::channel`]:
//! each body a [`Datum`] in the transport spelling.

use crate::data::datum::Datum;
use crate::data::json;
use crate::fact::{FrameFailure, FramePart, FrameTooLarge};
use crate::own::OwnDir;
use crate::path::{Visibility, XdgKind, shown};
use std::fmt;
use std::io::{self, Read, Write};
use std::path::PathBuf;

/// Maximum frame body size. Check the length before allocating the buffer.
const MAX_FRAME_LEN: u32 = 256 * 1024 * 1024;

fn fuse(len: usize) -> Result<u32, FrameTooLarge> {
    match u32::try_from(len) {
        Ok(len) if len <= MAX_FRAME_LEN => Ok(len),
        _ => Err(FrameTooLarge {
            actual: len.into(),
            limit: u64::from(MAX_FRAME_LEN).into(),
        }),
    }
}

pub(crate) struct Encoded {
    len: u32,
    body: Vec<u8>,
}

pub(crate) fn encode<T: Datum>(value: T) -> Result<Encoded, FrameTooLarge> {
    let body = json::to_datum_vec(value);
    let len = fuse(body.len())?;
    Ok(Encoded { len, body })
}

/// Length prefix, body, flush: only I/O can fail here.
pub(crate) fn put<W: Write + ?Sized>(w: &mut W, frame: &Encoded) -> io::Result<()> {
    w.write_all(&frame.len.to_le_bytes())?;
    w.write_all(&frame.body)?;
    w.flush()
}

/// Raw-dump evidence is report-only, separate from the frame's portable cause.
#[derive(Debug)]
pub enum FrameDump {
    Written(PathBuf),
    Failed(io::Error),
}

/// Portable framing failure with separate, report-only raw-dump evidence.
#[derive(Debug)]
pub struct FrameReadError {
    pub cause: FrameFailure,
    pub dump: Option<FrameDump>,
}

impl From<FrameFailure> for FrameReadError {
    fn from(cause: FrameFailure) -> Self {
        Self { cause, dump: None }
    }
}

impl fmt::Display for FrameReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.cause.describe())?;
        match &self.dump {
            None => Ok(()),
            Some(FrameDump::Written(path)) => write!(f, " (raw frame written to {})", shown(path)),
            Some(FrameDump::Failed(error)) => write!(f, " (raw frame not kept: {error})"),
        }
    }
}
impl std::error::Error for FrameReadError {}

pub(crate) fn read_frame<R: Read + ?Sized, T: Datum>(
    reader: &mut R,
) -> Result<Option<T>, FrameReadError> {
    read_body(reader)?
        .map(|body| decode_body(&body))
        .transpose()
}

/// Retry interrupted reads and count the bytes before EOF explicitly.
fn read_part<R: Read + ?Sized>(reader: &mut R, bytes: &mut [u8]) -> Result<usize, FrameFailure> {
    let mut got = 0;
    while got < bytes.len() {
        match reader.read(&mut bytes[got..]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(FrameFailure::Io(crate::io::failure(&error))),
            Ok(0) => break,
            Ok(count) => got += count,
        }
    }
    Ok(got)
}

fn partial(part: FramePart, got: usize, expected: usize) -> FrameReadError {
    FrameFailure::Partial {
        part,
        got: got.into(),
        expected: expected.into(),
    }
    .into()
}

/// `Ok(None)` is clean EOF between frames, not a truncated prefix or body.
fn read_body<R: Read + ?Sized>(reader: &mut R) -> Result<Option<Vec<u8>>, FrameReadError> {
    let mut prefix = [0; 4];
    match read_part(reader, &mut prefix)? {
        0 => return Ok(None),
        4 => {}
        got => return Err(partial(FramePart::Length, got, 4)),
    }
    let len = fuse(u32::from_le_bytes(prefix) as usize).map_err(FrameFailure::TooLarge)?;
    let mut body = vec![0; len as usize];
    let got = read_part(reader, &mut body)?;
    if got != body.len() {
        return Err(partial(FramePart::Body, got, body.len()));
    }
    Ok(Some(body))
}

fn decode_body<T: Datum>(body: &[u8]) -> Result<T, FrameReadError> {
    json::from_datum_slice(body).map_err(|cause| FrameReadError {
        cause: FrameFailure::Json(cause),
        dump: Some(match dump_frame(body) {
            Ok(path) => FrameDump::Written(path),
            Err(error) => FrameDump::Failed(error),
        }),
    })
}

/// Save the unredacted body to a fresh, owner-only file in the state directory.
fn dump_frame(body: &[u8]) -> io::Result<PathBuf> {
    let state = OwnDir::xdg("ral", XdgKind::State)?;
    let (name, mut file) = state.create_fresh("frame-", ".json", Visibility::Secret)?;
    file.write_all(body)?;
    Ok(state.path().join(name))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::test_helper::deep::{DEPTH, deep_mixed, on_a_small_stack};

    fn framed<T: Datum>(value: T) -> Vec<u8> {
        let mut bytes = Vec::new();
        put(&mut bytes, &encode(value).unwrap()).unwrap();
        bytes
    }

    /// Interrupts every other read, and gives one byte to the rest.
    struct Halting {
        bytes: io::Cursor<Vec<u8>>,
        interrupt: bool,
    }

    impl Read for Halting {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.interrupt = !self.interrupt;
            if self.interrupt {
                return Err(io::ErrorKind::Interrupted.into());
            }
            self.bytes.read(&mut buf[..1])
        }
    }

    #[test]
    fn a_frame_is_read_across_interrupted_and_short_reads() {
        let mut reader = Halting {
            bytes: io::Cursor::new(framed("hello".to_owned())),
            interrupt: false,
        };
        let value: Option<String> = read_frame(&mut reader).unwrap();
        assert_eq!(value.as_deref(), Some("hello"));
    }

    /// Only an end between frames is orderly; a length past the fuse is
    /// refused before its body is allocated, as the sender refuses to send it.
    #[test]
    fn a_cut_or_oversized_frame_is_refused() {
        let read = |bytes: &[u8]| read_frame::<_, String>(&mut io::Cursor::new(bytes));
        assert_eq!(read(b"").unwrap(), None);
        let partial = |part, got: usize, expected: usize| FrameFailure::Partial {
            part,
            got: got.into(),
            expected: expected.into(),
        };
        let too_large = fuse(MAX_FRAME_LEN as usize + 1).unwrap_err();
        assert_eq!(fuse(MAX_FRAME_LEN as usize), Ok(MAX_FRAME_LEN));
        for (bytes, cause) in [
            (&b"\x02\0"[..], partial(FramePart::Length, 2, 4)),
            (b"\x08\0\0\0abc", partial(FramePart::Body, 3, 8)),
            (
                &(MAX_FRAME_LEN + 1).to_le_bytes(),
                FrameFailure::TooLarge(too_large),
            ),
        ] {
            let refused = read(bytes).unwrap_err();
            assert_eq!(refused.cause, cause);
            assert!(refused.dump.is_none());
        }
    }

    #[test]
    fn a_deep_result_crosses_in_a_report_frame() {
        use crate::protocol::{DispatchId, Ending, Event, Frame, Ran, Report};
        on_a_small_stack(|| {
            let frame = Frame::Event {
                id: DispatchId(1),
                event: Event::Report(Report::Ran(Ran {
                    ending: Ending::Ok(deep_mixed(DEPTH)),
                    rendered: String::new(),
                    single_command: false,
                    captured: None,
                    trail: Vec::new(),
                })),
            };
            let mut bytes = io::Cursor::new(framed(frame.clone()));
            let back: Option<Frame> = read_frame(&mut bytes).unwrap();
            assert!(back == Some(frame), "a deep result crosses intact");
        });
    }

    #[cfg(unix)]
    #[test]
    fn decode_failure_dump_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let state = OwnDir::for_test("frame-dump").unwrap();
        let base = crate::path::utf8(state.path()).unwrap();
        let bytes = framed("not a number".to_owned());
        let refused = crate::host::test_support::with_var("XDG_STATE_HOME", Some(base), || {
            read_frame::<_, u32>(&mut io::Cursor::new(bytes)).unwrap_err()
        });
        assert!(matches!(refused.cause, FrameFailure::Json(_)));
        let Some(FrameDump::Written(path)) = refused.dump else {
            panic!("the dump is kept")
        };
        assert!(path.starts_with(state.path()));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
