//! Frames on the `mounts` and `init` connections: `<u32 LE length> <packet>`, with no prologue.
//! Lengths outside `1..=LIMIT` are refused before payload allocation or I/O.

use std::fmt;
use std::io::{self, Read, Write};

pub const LIMIT: usize = 1500;

/// Any framing or I/O error terminates the link; recovery cannot guess a frame boundary.
#[derive(Debug)]
pub enum Error {
    Empty,
    Oversize { len: u32, limit: usize },
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("the peer sent a zero-length frame"),
            Self::Oversize { len, limit } => {
                write!(
                    f,
                    "the peer claimed {len} bytes, over the {limit}-byte limit"
                )
            }
            Self::Io(err) => write!(f, "the connection failed: {err}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

fn read_u32(r: &mut impl Read) -> Result<u32, Error> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    Ok(u32::from_le_bytes(len))
}

/// No `BufReader`: read-ahead bytes would be lost when the descriptor changes owners.
/// # Errors
/// Refuses lengths outside `1..=LIMIT`, short reads or other I/O failures.
pub fn read_frame(r: &mut impl Read) -> Result<Vec<u8>, Error> {
    let len = read_u32(r)?;
    match len {
        0 => Err(Error::Empty),
        n if n as usize > LIMIT => Err(Error::Oversize {
            len: n,
            limit: LIMIT,
        }),
        n => {
            let mut packet = vec![0u8; n as usize];
            r.read_exact(&mut packet)?;
            Ok(packet)
        }
    }
}

/// # Errors
/// Refuses lengths outside `1..=LIMIT` or I/O failures.
/// # Panics
/// Panics if an admitted packet length does not fit in a `u32`.
pub fn write_frame(w: &mut impl Write, packet: &[u8]) -> Result<(), Error> {
    match packet.len() {
        0 => Err(Error::Empty),
        n if n > LIMIT => Err(Error::Oversize {
            len: u32::try_from(n).unwrap_or(u32::MAX),
            limit: LIMIT,
        }),
        n => {
            let len = u32::try_from(n).expect("n <= LIMIT, which fits in a u32");
            w.write_all(&len.to_le_bytes())?;
            w.write_all(packet)?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_is_a_little_endian_length_then_the_packet() {
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &[0xAA, 0xBB, 0xCC]).unwrap();
        assert_eq!(bytes, [3, 0, 0, 0, 0xAA, 0xBB, 0xCC]);
        let largest = vec![7u8; LIMIT];
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &largest).unwrap();
        assert_eq!(read_frame(&mut bytes.as_slice()).unwrap(), largest);
    }

    #[test]
    fn an_empty_oversize_or_short_frame_is_refused() {
        let bytes = &mut Vec::new();
        assert!(matches!(write_frame(bytes, &[]), Err(Error::Empty)));
        let oversize = write_frame(bytes, &vec![0; LIMIT + 1]);
        assert!(matches!(oversize, Err(Error::Oversize { .. })));

        let read = |length: usize, packet: &[u8]| {
            let length = u32::try_from(length).unwrap().to_le_bytes();
            read_frame(&mut [&length, packet].concat().as_slice())
        };
        assert!(matches!(read(0, &[]), Err(Error::Empty)));
        // Nothing follows the length, so it is refused by that alone.
        assert!(matches!(read(LIMIT + 1, &[]), Err(Error::Oversize { .. })));
        assert!(matches!(read(10, &[1, 2, 3]), Err(Error::Io(_))));
    }
}
