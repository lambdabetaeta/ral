//! Reading a stream whose size is not trusted.

use std::io::{self, Read};

/// Read up to `limit + 1` bytes. Return `None` if the stream exceeds `limit`.
///
/// # Errors
/// Returns an error if the read fails.
pub fn read_bounded(reader: impl Read, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    reader.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    Ok((bytes.len() <= limit).then_some(bytes))
}

/// The most that ral reads of a source, a profile or another file of text whole.
pub const TEXT_LIMIT: usize = 64 << 20;

/// Read a whole file of up to [`TEXT_LIMIT`] bytes: a file with holes may be of
/// any size.
///
/// # Errors
/// `FileTooLarge` past the limit; the read's.
pub fn read_whole(reader: impl Read) -> io::Result<Vec<u8>> {
    read_bounded(reader, TEXT_LIMIT)?.ok_or_else(too_large)
}

/// [`read_whole`] as UTF-8 text.
///
/// # Errors
/// As [`read_whole`]; `InvalidData` for other bytes.
pub(crate) fn read_text(reader: impl Read) -> io::Result<String> {
    io::read_to_string(&*read_whole(reader)?)
}

pub(crate) fn too_large() -> io::Error {
    io::Error::new(
        io::ErrorKind::FileTooLarge,
        crate::fact::PathIoLeaf::TooLarge,
    )
}

#[cfg(test)]
mod tests {
    use super::read_bounded;

    #[test]
    fn reads_up_to_the_limit_and_refuses_one_byte_more() {
        assert_eq!(read_bounded(&b"abc"[..], 3).unwrap(), Some(b"abc".to_vec()));
        assert_eq!(read_bounded(&b""[..], 0).unwrap(), Some(Vec::new()));
        assert_eq!(read_bounded(&b"abcd"[..], 3).unwrap(), None);
    }

    #[test]
    fn an_oversized_stream_is_read_only_one_byte_past_the_limit() {
        let mut stream = std::io::Cursor::new(vec![0; 100]);
        assert_eq!(read_bounded(&mut stream, 10).unwrap(), None);
        assert_eq!(stream.position(), 11);
    }
}
