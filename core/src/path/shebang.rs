//! The `#!` line of an executable: the interpreter the kernel forwards to.

use super::is_absolute;
use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

/// The absolute interpreter `file`'s first line names, read as the host's
/// kernel reads it.
pub(crate) fn shebang(file: File) -> Option<PathBuf> {
    const LIMIT: u64 = if cfg!(target_os = "macos") { 512 } else { 256 };
    let mut head = Vec::new();
    file.take(LIMIT).read_to_end(&mut head).ok()?;
    let line = head.strip_prefix(b"#!")?;
    let ends = |&b: &u8| b == b'\n' || (cfg!(target_os = "macos") && b == b'#');
    // To Linux the end of the file ends the line too.
    let whole = cfg!(target_os = "linux") && (head.len() as u64) < LIMIT;
    let end = (line.iter().position(ends)).or_else(|| whole.then_some(line.len()))?;
    let blank = |b: &u8| *b == b' ' || *b == b'\t';
    let interpreter = line[..end].split(blank).find(|word| !word.is_empty())?;
    let interpreter = PathBuf::from(OsStr::from_bytes(interpreter));
    is_absolute(&interpreter).then_some(interpreter)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    fn shebang_of(body: &str) -> Option<PathBuf> {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("script");
        std::fs::write(&path, body).expect("write");
        shebang(File::open(path).expect("open"))
    }

    #[test]
    fn a_shebang_is_a_whole_line_naming_an_absolute_interpreter() {
        for none in ["#!sh\n", "#!\n", "#! \t \n", "#!"] {
            assert_eq!(shebang_of(none), None, "{none:?}");
        }
        let spaced = shebang_of("#! \t/bin/sh -e\n");
        assert_eq!(spaced, Some(PathBuf::from("/bin/sh")));
    }

    #[test]
    fn the_files_end_ends_the_line_only_on_linux() {
        let unended = shebang_of("#!/bin/sh -e");
        assert_eq!(unended.is_some(), cfg!(target_os = "linux"));
        assert_eq!(shebang_of(&format!("#!/{}", "x".repeat(600))), None);
    }

    /// macOS ends the `#!` line at a `#`; Linux reads it as part of the name.
    #[test]
    fn a_hash_ends_the_interpreter_only_on_macos() {
        let expected = if cfg!(target_os = "macos") {
            "/bin/sh"
        } else {
            "/bin/sh#x"
        };
        assert_eq!(shebang_of("#!/bin/sh#x\n"), Some(PathBuf::from(expected)));
    }
}
