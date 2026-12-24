//! Platform-specific lexical path rules.

use crate::data::datum::Datum;

/// Platform rules for lexical path operations, independent of the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Datum)]
pub enum PathRules {
    Posix,
    Windows,
}

impl PathRules {
    pub(crate) const HOST: Self = if cfg!(windows) {
        Self::Windows
    } else {
        Self::Posix
    };

    /// Whether `c` separates path components: `/` under both rules, `\`
    /// under Windows alone; under Posix a backslash is a filename byte.
    pub(crate) fn is_separator(self, c: char) -> bool {
        c == '/' || (self == Self::Windows && c == '\\')
    }

    /// The separator names join with: `/` under Posix, `\` under Windows.
    pub(crate) const fn separator(self) -> u8 {
        match self {
            Self::Posix => b'/',
            Self::Windows => b'\\',
        }
    }
}
