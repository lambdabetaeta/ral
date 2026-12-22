//! `~`, the current user's home directory.
//!
//! It stands alone or before a `/` (or a `\` under Windows); any other `~` is
//! an ordinary character, so `~bob` and `a~b` are plain text.
//! The suffix is stored as written, separator byte and all, for
//! [`TildePath::to_literal`] and the native expansion handed to the OS,
//! [`TildePath::expand`]; what ral shows is `/`-separated whatever was
//! written, and on shown strings [`TildePath::shown`] and [`abbreviate_home`]
//! are inverses.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::PathRules;
use super::lex::verbatim_joined;
use super::show::fold_for;

/// `~` or `~/sub`, the suffix stored with the separator it was written with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TildePath {
    pub suffix: Option<String>,
}

impl TildePath {
    /// `~` or `~/rest`; `None` for any other spelling.
    pub fn parse(input: &str) -> Option<Self> {
        Self::parse_for(input, PathRules::HOST)
    }

    /// [`Self::parse`] under given rules.  The suffix keeps the separator byte
    /// it was written with: [`Self::to_literal`] returns the spelling.
    pub(crate) fn parse_for(input: &str, rules: PathRules) -> Option<Self> {
        let rest = input.strip_prefix('~')?;
        if rest.is_empty() {
            return Some(Self { suffix: None });
        }
        rest.starts_with(|c| rules.is_separator(c)).then(|| Self {
            suffix: Some(rest.to_string()),
        })
    }

    /// The native expansion, as the OS takes it, lifted to a path and never
    /// read for a sigil again: exactly one separator stands between `home`
    /// and the suffix, which keeps its written spelling, unless `home` is
    /// exact verbatim, onto which the suffix folds as Win32 would read it
    /// ([`verbatim_joined`]).
    pub(crate) fn expand(&self, home: &str) -> PathBuf {
        match self.suffix.as_deref() {
            None => PathBuf::from(home),
            Some(suffix) => verbatim_joined(home.as_bytes(), suffix.as_bytes(), PathRules::HOST)
                .map_or_else(
                    || {
                        let home = home.trim_end_matches(|c| PathRules::HOST.is_separator(c));
                        format!("{home}{suffix}")
                    },
                    |joined| {
                        String::from_utf8(joined)
                            .expect("a verbatim join cuts UTF-8 only at ASCII separators")
                    },
                )
                .into(),
        }
    }

    /// The expanded path displayed with `/` separators.
    pub(crate) fn shown(&self, home: &str) -> String {
        super::shown(self.expand(home))
    }

    /// The spelling this parsed from.
    pub(crate) fn to_literal(&self) -> String {
        format!("~{}", self.suffix.as_deref().unwrap_or_default())
    }
}

/// Fold a leading `home` prefix to `~` for display, inverting
/// [`TildePath::shown`].
///
/// The match is on component boundaries, so home `/home/al` leaves
/// `/home/alex` alone where a `starts_with` on the raw string would clip it.
pub fn abbreviate_home(path: &str, home: Option<&str>) -> String {
    abbreviate_home_for(path, home, PathRules::HOST)
}

/// [`abbreviate_home`] on strings, under given rules, read alike from any
/// host.
///
/// Where `home` is a prefix of `path`, the names past it follow `~/`,
/// `/`-separated, in `path`'s own spelling; elsewhere `path` is folded as
/// [`super::show::fold_for`] folds it.  Display only.
fn abbreviate_home_for(path: &str, home: Option<&str>, rules: PathRules) -> String {
    let tail = home.and_then(|home| match rules {
        PathRules::Posix => posix_home_tail(path, home),
        PathRules::Windows => windows_home_tail(path, home),
    });
    match tail {
        None => fold_for(path, rules).into_owned(),
        Some(tail) if tail.is_empty() => "~".to_string(),
        Some(tail) => format!("~/{}", tail.join("/")),
    }
}

/// The names of `path` past `home` under Posix rules, if `home` is a prefix
/// of it on component boundaries, so home `/h/al` is no prefix of
/// `/h/alex`.  Names compare byte for byte, as POSIX names them: `\` is a
/// byte of one, and an empty or `.` name, of a doubled or trailing `/`,
/// none.
fn posix_home_tail<'a>(path: &'a str, home: &str) -> Option<Vec<&'a str>> {
    fn names(s: &str) -> impl Iterator<Item = &str> {
        s.split('/').filter(|name| !matches!(*name, "" | "."))
    }
    if path.starts_with('/') != home.starts_with('/') {
        return None;
    }
    let mut tail = names(path);
    names(home)
        .all(|name| tail.next() == Some(name))
        .then(|| tail.collect())
}

/// Match the home prefix under Windows display identity. The tail keeps
/// the case of the original path.
fn windows_home_tail<'a>(path: &'a str, home: &str) -> Option<Vec<&'a str>> {
    if !super::identity::starts_with_identity(path, home, PathRules::Windows) {
        return None;
    }
    let home_depth = super::lex::windows_components(home.as_bytes()).count();
    // The head fold without the case fold: the displayed tail must keep
    // `path`'s own casing, not `home`'s.
    let head = super::lex::windows_head(path);
    Some(
        head.split(|c| PathRules::Windows.is_separator(c))
            .filter(|c| !c.is_empty())
            .skip(home_depth)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tilde(suffix: Option<&str>) -> TildePath {
        TildePath {
            suffix: suffix.map(str::to_owned),
        }
    }

    #[test]
    fn parse_refuses_every_other_tilde() {
        for input in ["~bob", "~bob/x", "a~b", "~5", "x"] {
            assert_eq!(TildePath::parse(input), None, "{input}");
        }
    }

    /// A home that ends in a separator, `/` alone included, gains none: `//`
    /// would open a UNC head under Windows rules.  A lone `~` is `home` as is.
    #[test]
    fn expansion_puts_one_separator_between_home_and_suffix() {
        for (suffix, home, want) in [
            (Some("/bin/tool"), "/", "/bin/tool"),
            (Some("/bin/tool"), "/h/", "/h/bin/tool"),
            (Some("/bin/tool"), "/h", "/h/bin/tool"),
            (Some("/"), "/", "/"),
            (Some("/"), "/h", "/h/"),
            (Some("/"), "/h/", "/h/"),
            (None, "/", "/"),
        ] {
            assert_eq!(
                tilde(suffix).expand(home),
                PathBuf::from(want),
                "{suffix:?} {home}"
            );
        }
    }

    #[test]
    fn backslash_separates_on_windows_and_round_trips() {
        let parsed = TildePath::parse_for(r"~\sub", PathRules::Windows);
        assert_eq!(parsed, Some(tilde(Some(r"\sub"))));
        assert_eq!(parsed.unwrap().to_literal(), r"~\sub");
        assert_eq!(TildePath::parse_for(r"~\sub", PathRules::Posix), None);
    }

    /// `shown` reads [`PathRules::HOST`], so this one is pinned on Windows
    /// alone: the suffix folds with the home, and the fold inverts it.
    #[cfg(windows)]
    #[test]
    fn shown_folds_a_backslash_suffix_and_abbreviation_inverts_it() {
        let home = r"C:\Users\u";
        let shown = tilde(Some(r"\sub")).shown(home);
        assert_eq!(shown, "C:/Users/u/sub");
        assert_eq!(abbreviate_home(&shown, Some(home)), "~/sub");
    }

    /// `expand` reads [`PathRules::HOST`], so this is pinned on Windows
    /// alone: past a verbatim home the kernel reads `/` and `..` as names,
    /// so the suffix folds onto it as Win32 would read it.
    #[cfg(windows)]
    #[test]
    fn expansion_onto_a_verbatim_home_is_read_as_win32_reads_it() {
        for (suffix, want) in [
            ("/ral/plugins/p.ral", r"\\?\C:\h\ral\plugins\p.ral"),
            (r"\..\p.ral", r"\\?\C:\p.ral"),
            ("/", r"\\?\C:\h\"),
        ] {
            assert_eq!(
                tilde(Some(suffix)).expand(r"\\?\C:\h"),
                PathBuf::from(want),
                "{suffix}"
            );
        }
    }

    /// Under Windows rules separators fold and the prefix is found past case, a
    /// verbatim head and either separator, the tail keeping its own case; under
    /// POSIX rules `\` is a byte of a name and the prefix is exact.
    #[test]
    fn abbreviation_reads_the_home_prefix_by_the_given_rules() {
        use PathRules::{Posix, Windows};
        for (rules, home, path, want) in [
            (Posix, None, "/a/b", "/a/b"),
            (Posix, Some("/h"), "/h", "~"),
            (Posix, Some("/h/"), "/h/x", "~/x"),
            (Posix, Some("/h"), r"/h/we\ird", r"~/we\ird"),
            (Posix, Some("/home/al"), "/home/alex", "/home/alex"),
            (Posix, Some("/H/Users"), "/h/users/x", "/h/users/x"),
            (Posix, Some(r"C:\al"), r"C:\al\x", r"C:\al\x"),
            (Windows, Some("/h"), r"/h/projects\ral", "~/projects/ral"),
            (
                Windows,
                Some("/H/Users"),
                "/h/users/MyProject",
                "~/MyProject",
            ),
            (
                Windows,
                Some(r"c:\users\al"),
                r"\\?\C:\Users\Al\Work",
                "~/Work",
            ),
            (Windows, Some(r"C:\Users\al"), r"D:\work\x", "D:/work/x"),
        ] {
            let shown = abbreviate_home_for(path, home, rules);
            assert_eq!(shown, want, "{path} at home {home:?} under {rules:?}");
        }
    }
}
