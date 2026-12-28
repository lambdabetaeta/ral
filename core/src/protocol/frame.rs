//! Frames for the engine connection in [`crate::protocol::channel`]: the protocol's
//! version, the body's length, and the body, a [`Datum`] in the transport spelling.

use crate::data::datum::Datum;
use crate::data::json;
use crate::fact::{FrameFailure, FramePart, FrameTooLarge};
use crate::protocol::PROTOCOL_VERSION;
use std::io::{self, Read, Write};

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

/// Only I/O can fail here.
pub(crate) fn put<W: Write + ?Sized>(w: &mut W, frame: &Encoded) -> io::Result<()> {
    let header = [PROTOCOL_VERSION, frame.len].map(u32::to_le_bytes);
    w.write_all(header.as_flattened())?;
    w.write_all(&frame.body)?;
    w.flush()
}

pub(crate) fn read_frame<R: Read + ?Sized, T: Datum>(
    reader: &mut R,
) -> Result<Option<T>, FrameFailure> {
    read_body(reader)?
        .map(|body| json::from_datum_slice(&body).map_err(FrameFailure::Json))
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

fn partial(part: FramePart, got: usize, expected: usize) -> FrameFailure {
    FrameFailure::Partial {
        part,
        got: got.into(),
        expected: expected.into(),
    }
}

/// `Ok(None)` is clean EOF between frames, not a truncated header or body.
///
/// A frame of another version is refused by that number alone. Its body is passed over first,
/// so that its sender hears why before it is cut off; but not past the fuse, where a peer
/// older than version 80, whose header was a length alone, shows its body's first bytes.
fn read_body<R: Read + ?Sized>(reader: &mut R) -> Result<Option<Vec<u8>>, FrameFailure> {
    let mut header = [[0; 4]; 2];
    match read_part(reader, header.as_flattened_mut())? {
        0 => return Ok(None),
        8 => {}
        got => return Err(partial(FramePart::Header, got, 8)),
    }
    let [version, len] = header.map(u32::from_le_bytes);
    let len = fuse(len as usize);
    if version != PROTOCOL_VERSION {
        if let Ok(len) = len {
            let _ = io::copy(&mut reader.take(len.into()), &mut io::sink());
        }
        return Err(FrameFailure::Version(version));
    }
    let len = len.map_err(FrameFailure::TooLarge)?;
    let mut body = vec![0; len as usize];
    let got = read_part(reader, &mut body)?;
    if got != body.len() {
        return Err(partial(FramePart::Body, got, body.len()));
    }
    Ok(Some(body))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::own::OwnDir;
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
    fn a_cut_oversized_or_foreign_frame_is_refused() {
        let read = |bytes: &[u8]| read_frame::<_, String>(&mut io::Cursor::new(bytes));
        assert_eq!(read(b"").unwrap(), None);
        let headed = |version: u32, len: u32, body: &[u8]| {
            [&version.to_le_bytes(), &len.to_le_bytes(), body].concat()
        };
        let too_large = fuse(MAX_FRAME_LEN as usize + 1).unwrap_err();
        assert_eq!(fuse(MAX_FRAME_LEN as usize), Ok(MAX_FRAME_LEN));
        for (bytes, cause) in [
            (b"\x02\0".to_vec(), partial(FramePart::Header, 2, 8)),
            (
                headed(PROTOCOL_VERSION, 8, b"abc"),
                partial(FramePart::Body, 3, 8),
            ),
            (
                headed(PROTOCOL_VERSION, MAX_FRAME_LEN + 1, b""),
                FrameFailure::TooLarge(too_large),
            ),
            (headed(7, 3, b"abc"), FrameFailure::Version(7)),
            (headed(7, 8, b"abc"), FrameFailure::Version(7)),
            // Version 79, whose header was the length alone.
            (
                [&9u32.to_le_bytes(), &br#"{"tag":1}"#[..]].concat(),
                FrameFailure::Version(9),
            ),
        ] {
            assert_eq!(read(&bytes).unwrap_err(), cause);
        }
    }

    #[test]
    fn a_deep_result_crosses_in_a_report_frame() {
        use crate::protocol::{DispatchId, Ending, Event, Frame, Report, RunResult};
        on_a_small_stack(|| {
            let frame = Frame::Event {
                id: DispatchId(1),
                event: Event::Report(Report::Ran(RunResult {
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

    #[test]
    fn a_refused_frame_leaves_no_file_and_quotes_no_other_field() {
        use crate::data::FOValue;
        use crate::protocol::{DispatchId, EnquiryId, Event, Frame};

        let secret = "hunter2-do-not-repeat";
        let frame = Frame::Event {
            id: DispatchId(7),
            event: Event::Enquiry {
                id: EnquiryId(41),
                request: FOValue::String {
                    value: secret.into(),
                },
            },
        };
        let text = String::from_utf8(json::to_datum_vec(frame)).unwrap();
        let spoilt = text.replace(r#"{"int":41}"#, r#"{"bool":true}"#);
        assert!(spoilt != text && spoilt.contains(secret), "{spoilt}");
        let len = fuse(spoilt.len()).unwrap();
        let mut bytes = Vec::new();
        let body = spoilt.into_bytes();
        put(&mut bytes, &Encoded { len, body }).unwrap();

        let state = OwnDir::for_test("frame-refused").unwrap();
        let base = crate::path::utf8(state.path()).unwrap();
        let refused = crate::host::test_support::with_var("XDG_STATE_HOME", Some(base), || {
            read_frame::<_, Frame>(&mut io::Cursor::new(bytes)).unwrap_err()
        });
        assert!(matches!(refused, FrameFailure::Json(_)));
        let description = refused.to_string();
        let path = r#"tag "event": field "event": tag "enquiry": field "id": "#;
        assert!(description.contains(path), "{description}");
        assert!(!description.contains(secret), "{description}");
        assert!(std::fs::read_dir(state.path()).unwrap().next().is_none());
    }
}
