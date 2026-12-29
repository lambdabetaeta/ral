//! File names: the discard sink, and the names no file may take.

use super::lex::{HeadKind, parse_bytes};
use super::{PathRules, extension};
use crate::syntax::is_hidden;

/// Matches `/dev/null` under POSIX rules or `\\.\NUL` under Windows rules
/// (case-insensitive, with either separator). Other reserved names are
/// rejected by [`reserved_device_refusal`].
pub(crate) fn is_discard_device(path: &[u8], rules: PathRules) -> bool {
    match rules {
        PathRules::Posix => path == b"/dev/null",
        PathRules::Windows => {
            let parsed = parse_bytes(path, PathRules::Windows);
            parsed.kind == HeadKind::Device
                && parsed
                    .namespace_tail()
                    .is_some_and(|n| n.eq_ignore_ascii_case(b"nul"))
        }
    }
}

/// The refusal owed `path` under Windows rules when its last component is a
/// DOS reserved device name (`NUL`, `CON`, `PRN`, `AUX`, `COM1`-`COM9`,
/// `LPT1`-`LPT9`, and `COM`/`LPT` with a superscript `¹`, `²` or `³`, which
/// Windows reads as digits; in any case, with or without an extension,
/// trailing dots and blanks as Win32 trims them), and `None` for every other
/// path, the discard device's own spelling included.
pub(crate) fn reserved_device_refusal(path: &[u8], rules: PathRules) -> Option<String> {
    if rules == PathRules::Posix || is_discard_device(path, rules) {
        return None;
    }
    let last = path
        .rsplit(|&b| rules.is_separator(char::from(b)))
        .find(|c| !c.is_empty())?;
    if !is_reserved_device_stem(dos_stem(last)) {
        return None;
    }
    Some(String::from_utf8_lossy(last).into_owned())
}

/// Whether `name`, one component, is `NUL` as Win32 matches device names.
pub(crate) fn is_dos_nul(name: &str) -> bool {
    dos_stem(name.as_bytes()).eq_ignore_ascii_case(b"nul")
}

/// Whether `name` is a file name that is good on every system.
///
/// # Errors
/// Why not, without the name, which may be hostile.
pub fn portable_name(name: &str) -> Result<(), &'static str> {
    let why = if name.is_empty() {
        "it is empty"
    } else if name.len() > 200 {
        "it is longer than 200 bytes"
    } else if name.starts_with('.') {
        "it starts with a dot"
    } else if win32_trimmed(name.as_bytes()).len() < name.len() {
        "it ends in a dot or a blank, which Windows drops"
    } else if name.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*']) {
        "it holds one of < > : \" / \\ | ? *, which some systems refuse"
    } else if name.chars().any(|c| c.is_control() || is_hidden(c)) {
        "it holds a control or hidden character"
    } else if is_reserved_device_stem(dos_stem(name.as_bytes())) {
        "Windows keeps it for a device, with any extension"
    } else if acts_when_shown(name) {
        "Windows acts on such a file when its folder is merely shown: \
         give it inside an archive or under another name"
    } else {
        return Ok(());
    };
    Err(why)
}

/// Whether Windows acts on a file `name` when its folder is merely shown.
fn acts_when_shown(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let ending = extension(&name).unwrap_or_default();
    name == "desktop.ini"
        || matches!(ending, "lnk" | "url" | "scf" | "local")
        || matches!(ending, "library-ms" | "searchconnector-ms" | "search-ms")
}

/// What Win32 matches device names against: `name` before its first `.`.
fn dos_stem(name: &[u8]) -> &[u8] {
    let stem = win32_trimmed(name).split(|&b| b == b'.').next();
    // The stem holds no `.`, so trimming it drops the blanks before one.
    win32_trimmed(stem.unwrap_or_default())
}

/// Drops trailing dots and blanks as Win32 does before lookup.
pub(crate) fn win32_trimmed(mut name: &[u8]) -> &[u8] {
    while let [rest @ .., b'.' | b' '] = name {
        name = rest;
    }
    name
}

fn is_reserved_device_stem(stem: &[u8]) -> bool {
    [b"NUL", b"CON", b"PRN", b"AUX"]
        .into_iter()
        .any(|name| stem.eq_ignore_ascii_case(name))
        || stem
            .split_first_chunk::<3>()
            .is_some_and(|(prefix, digit)| {
                (prefix.eq_ignore_ascii_case(b"COM") || prefix.eq_ignore_ascii_case(b"LPT"))
                    && is_port_digit(digit)
            })
}

/// A port number Windows reserves: one digit `1`-`9`, or one of the
/// ISO 8859-1 superscripts `¹`, `²`, `³`, which it reads as digits.  The
/// superscripts are the two UTF-8 bytes `C2 B9`, `C2 B2` and `C2 B3`.
fn is_port_digit(n: &[u8]) -> bool {
    matches!(n, [b'1'..=b'9'] | [0xC2, 0xB9 | 0xB2 | 0xB3])
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: PathRules = PathRules::Windows;
    const P: PathRules = PathRules::Posix;

    // Only the device-namespace spelling is the discard under Windows rules;
    // both tables are pinned on every host.
    #[test]
    fn discard_device_table() {
        for p in [r"\\.\NUL", r"\\.\nul", "//./NUL", r"\/.\Nul"] {
            assert!(is_discard_device(p.as_bytes(), W), "{p}");
        }
        for p in [
            "NUL",
            "nul",
            "nul.txt",
            "NULL",
            r"C:\denied\nul.txt",
            r"\\?\C:\denied\nul.txt",
            r"C:\x\NUL",
            r"\\?\C:\x\nul",
            r"\\?\NUL",
            r"\\.\NUL\x",
            r"\\.\NUL.txt",
            "/dev/null",
        ] {
            assert!(!is_discard_device(p.as_bytes(), W), "{p}");
        }
        assert!(is_discard_device(b"/dev/null", P));
        for p in ["/dev/null/x", "/tmp/nul", "NUL", r"\\.\NUL"] {
            assert!(!is_discard_device(p.as_bytes(), P), "{p}");
        }
    }

    #[test]
    fn reserved_device_names_are_refused_under_windows_rules() {
        for p in [
            "NUL",
            "nul",
            "NUL.txt",
            "con",
            "COM1.log",
            "LPT9",
            "COM\u{b9}",
            "com\u{b2}.txt",
            "LPT\u{b3}",
            "C:\\x\\lpt\u{b9} .log",
            "prn.",
            "AUX ",
            r"C:\x\NUL",
            r"C:\x\nul .txt",
            "C:/x/aux",
            r"\\?\C:\denied\nul.txt",
        ] {
            assert!(reserved_device_refusal(p.as_bytes(), W).is_some(), "{p}");
        }
        let named = reserved_device_refusal(br"\\?\C:\denied\nul.txt", W);
        assert_eq!(named.as_deref(), Some("nul.txt"));
    }

    #[test]
    fn a_portable_name_is_good_on_every_system() {
        let long = "x".repeat(200);
        for name in [
            "r\u{e9}sum\u{e9} (final).tar.gz",
            "Poster 2",
            "COM10",
            &long,
        ] {
            assert_eq!(portable_name(name), Ok(()), "{name}");
        }
        let longer = "x".repeat(201);
        for name in [
            "",
            ".zq",
            "zq.",
            "zq ",
            "con",
            "NUL.txt",
            "lpt\u{b9}.log",
            "Desktop.INI",
            &longer,
        ] {
            assert!(portable_name(name).is_err(), "{name}");
        }
        for end in "LNK url Scf library-ms searchconnector-ms search-ms local".split(' ') {
            assert!(portable_name(&format!("zq.pdf.{end}")).is_err(), "{end}");
        }
        for c in "/\\<>:\"|?*\n\t\u{1b}\u{202e}\u{2028}".chars() {
            assert!(portable_name(&format!("z{c}q")).is_err(), "{c:?}");
        }
    }

    #[test]
    fn ordinary_names_and_the_discard_are_not_refused() {
        for p in [
            r"\\.\NUL",
            "//./nul",
            "null",
            "nullable.txt",
            "CONFIG",
            "COM10",
            "COM0",
            "LPT0",
            "LPTA",
            "COM\u{2074}",
            "LPT\u{2070}",
            "COM\u{b9}\u{b2}",
            r"C:\x\nul\file",
            r"\\.\NUL\test-agent",
            r"C:\",
            "...",
            "",
        ] {
            assert_eq!(reserved_device_refusal(p.as_bytes(), W), None, "{p}");
        }
    }
}
