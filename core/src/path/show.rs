//! How ral shows a path: `/`-separated on every host.
//!
//! [`shown`] is for diagnostics and display, never identity or serialisation:
//! lossy on non-Unicode names, not byte-injective (`\` and `/` both render as
//! `/` on Windows), and host-dependent (`dunce` simplifies verbatim prefixes on
//! Windows alone, and `\` is folded only under Windows rules).  A path handed
//! back as a ral string is [`to_text`], which refuses what `shown` would lose.

use super::PathRules;
use super::lex::{NotUtf8, parse_bytes, utf8};
use super::site::Silent;
use crate::site::site;
use std::borrow::Cow;
use std::path::Path;

/// `p` as ral shows it.
pub fn shown(p: impl AsRef<Path>) -> String {
    fold_for(
        &site!(Silent::Shown, dunce::simplified(p.as_ref()) => to_string_lossy()),
        PathRules::HOST,
    )
    .into_owned()
}

/// `p` as a ral string using [`shown`], with non-UTF-8 paths rejected before
/// display conversion.
///
/// # Errors
/// [`NotUtf8`], naming `p`.
pub fn to_text(p: impl AsRef<Path>) -> Result<String, NotUtf8> {
    utf8(p.as_ref())?;
    Ok(shown(p))
}

/// `path` as a program's argument: its option parser would read a leading `-`.
pub(crate) fn as_argument(path: String) -> String {
    if path.starts_with('-') {
        format!("./{path}")
    } else {
        path
    }
}

/// The separator fold: a Windows path reads `/`-separated unless
/// [`parse_bytes`] finds it opening with a namespace head as the OS returns
/// one (`Parsed::has_os_namespace_head`), past which `/` is not a separator.
pub(crate) fn fold_for(s: &str, rules: PathRules) -> Cow<'_, str> {
    match rules {
        PathRules::Windows
            if !parse_bytes(s.as_bytes(), PathRules::Windows).has_os_namespace_head() =>
        {
            Cow::Owned(s.replace('\\', "/"))
        }
        _ => Cow::Borrowed(s),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(s: &str) -> Cow<'_, str> {
        fold_for(s, PathRules::Windows)
    }

    #[test]
    fn windows_paths_read_slash_separated() {
        assert_eq!(win(r"C:\a\b"), "C:/a/b");
        assert_eq!(win(r"\\srv\sh\x"), "//srv/sh/x");
        assert_eq!(win(r"C:a\b"), "C:a/b");
        assert_eq!(win(r"src\a.txt"), "src/a.txt");
    }

    #[test]
    fn verbatim_and_device_heads_stay_as_given() {
        for s in [
            r"\\?\UNC\srv\sh\x",
            r"\\?\C:\COM",
            r"\??\C:\x",
            r"\\.\pipe\x",
        ] {
            assert_eq!(win(s), s);
        }
    }

    #[test]
    fn posix_backslash_is_an_ordinary_byte() {
        assert_eq!(fold_for(r"a\b", PathRules::Posix), r"a\b");
    }
}
