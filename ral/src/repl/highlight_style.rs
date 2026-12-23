//! How each highlight style is painted.

use ral_core::io::ansi;
use ral_core::shell::runtime::Style;

pub(super) fn escape(style: Style) -> &'static str {
    match style {
        Style::Command => ansi::BOLD_GREEN,
        Style::Builtin => ansi::BOLD_CYAN,
        Style::Prelude => ansi::BOLD_BLUE,
        Style::Argument => "",
        Style::Option | Style::Bracket1 => ansi::CYAN,
        Style::PathExists => ansi::UNDERLINE,
        Style::PathMissing => ansi::UNDERLINE_RED,
        Style::String | Style::Bracket3 => ansi::YELLOW,
        Style::Number | Style::Bracket2 => ansi::MAGENTA,
        Style::Comment => ansi::DIM,
        Style::Error => ansi::BOLD_RED,
        Style::Match => ansi::BOLD,
    }
}
