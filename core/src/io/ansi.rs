//! ANSI escape constants, OSC sequence builders, and escape scanning.

use crate::syntax::is_hidden;

// ── Constants ─────────────────────────────────────────────────────────────

pub const RESET: &str = "\x1b[0m";
pub const BOLD: &str = "\x1b[1m";
pub const DIM: &str = "\x1b[2m";
pub const UNDERLINE: &str = "\x1b[4m";
pub const REVERSE: &str = "\x1b[7m";

pub(crate) const BLACK: &str = "\x1b[0;30m";
pub(crate) const RED: &str = "\x1b[0;31m";
pub(crate) const GREEN: &str = "\x1b[0;32m";
pub const YELLOW: &str = "\x1b[0;33m";
pub(crate) const BLUE: &str = "\x1b[0;34m";
pub const MAGENTA: &str = "\x1b[0;35m";
pub const CYAN: &str = "\x1b[0;36m";
pub(crate) const WHITE: &str = "\x1b[0;37m";

pub const BOLD_RED: &str = "\x1b[1;31m";
pub const BOLD_GREEN: &str = "\x1b[1;32m";
pub const BOLD_YELLOW: &str = "\x1b[1;33m";
pub const BOLD_BLUE: &str = "\x1b[1;34m";
pub const BOLD_CYAN: &str = "\x1b[1;36m";

pub const UNDERLINE_RED: &str = "\x1b[4;31m";

/// SGR escape for an ASCII case-insensitive standard color name, or `None`.
pub fn named_color(name: &str) -> Option<&'static str> {
    [
        ("black", BLACK),
        ("red", RED),
        ("green", GREEN),
        ("yellow", YELLOW),
        ("blue", BLUE),
        ("magenta", MAGENTA),
        ("cyan", CYAN),
        ("white", WHITE),
    ]
    .into_iter()
    .find_map(|(key, code)| name.eq_ignore_ascii_case(key).then_some(code))
}

// ── OSC sequence builders ────────────────────────────────────────────────

/// `payload` without control characters (C0, DEL, C1), any of which can end
/// an OSC string early, or characters that change the reading direction.
fn osc_payload(payload: &str) -> String {
    payload
        .chars()
        .filter(|&c| !c.is_control() && !is_hidden(c))
        .collect()
}

/// OSC 0 — set the terminal's window and icon title.
///
/// Drops hidden characters from `title` and terminates the sequence with BEL.
pub fn osc_set_title(title: &str) -> String {
    format!("\x1b]0;{}\x07", osc_payload(title))
}

/// OSC 8 — wrap `text` in a hyperlink to `uri`, closed by an empty-URI OSC 8.
///
/// Hidden characters are dropped from `uri`; `text` is printed as given.
pub fn osc8_link(uri: &str, text: &str) -> String {
    format!("\x1b]8;;{}\x1b\\{text}\x1b]8;;\x1b\\", osc_payload(uri))
}

// ── Escape-sequence scanning ───────────────────────────────────────────────

const ESC: u8 = 0x1b;

/// Byte length of the escape sequence at `bytes[at]`, which must be `ESC`.
///
/// Covers CSI, OSC/DCS/SOS/PM/APC (BEL or ST), and two-byte escapes.
/// A trailing `ESC` or `ESC` before non-ASCII text consumes one byte to
/// preserve UTF-8 boundaries.
pub fn escape_seq_len(bytes: &[u8], at: usize) -> usize {
    debug_assert_eq!(bytes[at], ESC);
    match bytes.get(at + 1) {
        Some(b'[') => {
            let mut i = at + 2;
            while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                i += 1;
            }
            i += usize::from(i < bytes.len());
            i - at
        }
        Some(b']' | b'P' | b'X' | b'^' | b'_') => {
            let mut i = at + 2;
            while i < bytes.len() {
                if bytes[i] == 0x07 {
                    i += 1;
                    break;
                }
                if bytes[i] == ESC && bytes.get(i + 1) == Some(&b'\\') {
                    i += 2;
                    break;
                }
                i += 1;
            }
            i - at
        }
        Some(b) if b.is_ascii() => 2,
        _ => 1,
    }
}

/// Drop every ANSI escape sequence from `s`, leaving the visible text.
///
/// Preserves carriage returns and backspaces. See [`visible`] for cursor motion.
pub fn strip(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == ESC {
            i += escape_seq_len(bytes, i);
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i] != ESC {
            i += 1;
        }
        out.push_str(&s[start..i]);
    }
    out
}

/// Reduce `s` to what a terminal would leave on screen.
///
/// Drops escape sequences. Carriage return rewinds to column zero; backspace
/// rewinds one cell. Each cell holds one `char`, regardless of display width.
pub fn visible(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut line: Vec<char> = Vec::new();
    let mut col = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            ESC => i += escape_seq_len(bytes, i),
            b'\n' => {
                #[allow(
                    clippy::iter_with_drain,
                    reason = "line buffer capacity must survive across lines"
                )]
                out.extend(line.drain(..));
                out.push('\n');
                col = 0;
                i += 1;
            }
            b'\r' => {
                col = 0;
                i += 1;
            }
            0x08 => {
                col = col.saturating_sub(1);
                i += 1;
            }
            _ => {
                // `i` is a char boundary below `len`, so this is never `None`.
                let Some(ch) = s[i..].chars().next() else {
                    break;
                };
                if col < line.len() {
                    line[col] = ch;
                } else {
                    line.push(ch);
                }
                col += 1;
                i += ch.len_utf8();
            }
        }
    }
    out.extend(line);
    out
}

/// `code` when `enabled`, the empty string otherwise.
pub fn when(enabled: bool, code: &'static str) -> &'static str {
    if enabled { code } else { "" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_cannot_end_its_own_sequence() {
        assert_eq!(
            osc_set_title("a\x07\x1b]52;c;eA==\x07b\u{9c}"),
            "\x1b]0;a]52;c;eA==b\x07"
        );
    }

    #[test]
    fn a_title_reads_in_the_order_it_is_written() {
        assert_eq!(osc_set_title("a\u{202E}b שלום"), "\x1b]0;ab שלום\x07");
    }

    #[test]
    fn a_link_uri_cannot_end_its_own_sequence() {
        assert_eq!(
            osc8_link("u\x07\x1b]52;c;eA==\x1b\\v\u{9c}", "text"),
            "\x1b]8;;u]52;c;eA==\\v\x1b\\text\x1b]8;;\x1b\\"
        );
    }

    #[test]
    fn strip_drops_sgr_and_other_csi() {
        assert_eq!(strip("\x1b[31mred\x1b[0m $ "), "red $ ");
        assert_eq!(strip("ab\x1b[2Kcd"), "abcd");
        assert_eq!(strip("\x1b[1Gprompt"), "prompt");
    }

    #[test]
    fn strip_drops_string_sequences() {
        assert_eq!(strip("pre\x1b]0;title\x07post"), "prepost");
        assert_eq!(strip("a\x1b]8;;https://x\x1b\\b"), "ab");
        assert_eq!(strip("a\x1bPq…data…\x1b\\b"), "ab");
        assert_eq!(strip("a\x1b_payload\x07b"), "ab");
    }

    #[test]
    fn visible_keeps_multibyte_char_after_bare_esc() {
        assert_eq!(visible("\x1bλ tail"), "λ tail");
    }

    #[test]
    fn visible_collapses_carriage_return_to_final_frame() {
        assert_eq!(visible("0%\r50%\r100%\n"), "100%\n");
        assert_eq!(visible("alpha\r\nbeta\r\n"), "alpha\nbeta\n");
        // Carriage return preserves cells that are not overwritten.
        assert_eq!(visible("loading\rdone"), "doneing");
    }

    #[test]
    fn visible_backspace_overstrike_keeps_last_glyph() {
        // nroff bold (b BS b) and underline (_ BS x); a backspace at column
        // zero is inert.
        assert_eq!(visible("b\u{8}bo\u{8}o000"), "bo000");
        assert_eq!(visible("_\u{8}x"), "x");
        assert_eq!(visible("\u{8}a"), "a");
    }

    #[test]
    fn escape_seq_len_measures_each_introducer() {
        assert_eq!(escape_seq_len(b"\x1b[0m", 0), 4);
        assert_eq!(escape_seq_len(b"\x1b]0;t\x07", 0), 6);
        assert_eq!(escape_seq_len(b"\x1bX", 0), 2);
        assert_eq!(escape_seq_len(b"\x1b", 0), 1);
        assert_eq!(escape_seq_len("\x1bλ".as_bytes(), 0), 1);
    }
}
