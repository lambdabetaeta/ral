//! The highlight-style vocabulary.
//!
//! [`STYLES`] is the single source of truth for the legal style names: each
//! row names a style and gives its ANSI escape.  The host validates a plugin's
//! spans against the same table via [`style_ansi`].

use ral_core::io::ansi;

/// One highlight style: its name and the ANSI escape the readline surface emits.
struct HighlightStyle {
    name: &'static str,
    ansi: &'static str,
}

const STYLES: &[HighlightStyle] = &[
    HighlightStyle {
        name: "command",
        ansi: ansi::BOLD_GREEN,
    },
    HighlightStyle {
        name: "builtin",
        ansi: ansi::BOLD_CYAN,
    },
    HighlightStyle {
        name: "prelude",
        ansi: ansi::BOLD_BLUE,
    },
    HighlightStyle {
        name: "argument",
        ansi: "",
    },
    HighlightStyle {
        name: "option",
        ansi: ansi::CYAN,
    },
    HighlightStyle {
        name: "path-exists",
        ansi: ansi::UNDERLINE,
    },
    HighlightStyle {
        name: "path-missing",
        ansi: ansi::UNDERLINE_RED,
    },
    HighlightStyle {
        name: "string",
        ansi: ansi::YELLOW,
    },
    HighlightStyle {
        name: "number",
        ansi: ansi::MAGENTA,
    },
    HighlightStyle {
        name: "comment",
        ansi: ansi::DIM,
    },
    HighlightStyle {
        name: "error",
        ansi: ansi::BOLD_RED,
    },
    HighlightStyle {
        name: "match",
        ansi: ansi::BOLD,
    },
    HighlightStyle {
        name: "bracket-1",
        ansi: ansi::CYAN,
    },
    HighlightStyle {
        name: "bracket-2",
        ansi: ansi::MAGENTA,
    },
    HighlightStyle {
        name: "bracket-3",
        ansi: ansi::YELLOW,
    },
];

pub(super) fn style_names() -> impl Iterator<Item = &'static str> {
    STYLES.iter().map(|style| style.name)
}

/// The ANSI escape for a highlight style name, or `None` if the name is not a
/// known style.  The legal style vocabulary lives in [`STYLES`].
pub(super) fn style_ansi(style: &str) -> Option<&'static str> {
    STYLES.iter().find(|s| s.name == style).map(|s| s.ansi)
}
