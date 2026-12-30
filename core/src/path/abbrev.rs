//! The abbreviations a written word may open with: `~`, the home directory,
//! and `xdg:NAME`, an XDG base directory.
//!
//! Each stands alone or before a `/` (or a `\` under Windows); `~bob`, `a~b`
//! and `xdg:cofnig` are text, as is every string a program computes or reads.
//! The suffix is stored as written, separator byte and all, for
//! [`Abbrev::to_literal`] and the native expansion handed to the OS,
//! [`Abbrev::expand`]; what ral shows is `/`-separated whatever was written,
//! and on shown strings [`Abbrev::shown`] and [`abbreviate_home`] are inverses.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::lex::verbatim_joined;
use super::show::fold_for;
use super::{PathRules, XdgKind, resolve_xdg_in};
use crate::data::datum::Datum;
use crate::environ::EnvVars;

/// `~` or `xdg:NAME`, alone or with a subpath, the suffix stored with the
/// separator it was written with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Abbrev {
    pub base: Base,
    pub suffix: Option<String>,
}

/// The directory an [`Abbrev`] stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Datum)]
pub enum Base {
    Home,
    Xdg(XdgKind),
}

impl Base {
    /// The directory, as `env`, then the host, has it.
    pub(crate) fn dir(self, env: &EnvVars) -> Option<String> {
        let home = env.home();
        match self {
            Self::Home => home,
            Self::Xdg(kind) => resolve_xdg_in(|k| env.get_or_host(k), kind, home.as_deref())?
                .into_os_string()
                .into_string()
                .ok(),
        }
    }
}

/// `typed`, a path a person typed and no shell read, its abbreviation expanded.
pub fn expand_typed(typed: &str, env: &EnvVars) -> PathBuf {
    Abbrev::parse(typed)
        .and_then(|abbrev| Some(abbrev.expand(&abbrev.base.dir(env)?)))
        .unwrap_or_else(|| typed.into())
}

impl Abbrev {
    /// An abbreviated spelling; `None` for any other.
    pub fn parse(input: &str) -> Option<Self> {
        Self::parse_for(input, PathRules::HOST)
    }

    /// [`Self::parse`] under given rules.  The suffix keeps the separator byte
    /// it was written with: [`Self::to_literal`] returns the spelling.
    pub(crate) fn parse_for(input: &str, rules: PathRules) -> Option<Self> {
        let end = input.find(|c| rules.is_separator(c)).unwrap_or(input.len());
        let (head, rest) = input.split_at(end);
        let base = match head {
            "~" => Base::Home,
            _ => Base::Xdg(head.strip_prefix("xdg:")?.parse().ok()?),
        };
        Some(Self {
            base,
            suffix: (!rest.is_empty()).then(|| rest.to_owned()),
        })
    }

    /// The native expansion, as the OS takes it: exactly one separator stands
    /// between `dir` and the suffix, which keeps its written spelling, unless
    /// `dir` is exact verbatim, onto which the suffix folds as Win32 would read it
    /// ([`verbatim_joined`]).
    pub(crate) fn expand(&self, dir: &str) -> PathBuf {
        match self.suffix.as_deref() {
            None => PathBuf::from(dir),
            Some(suffix) => verbatim_joined(dir.as_bytes(), suffix.as_bytes(), PathRules::HOST)
                .map_or_else(
                    || {
                        let home = dir.trim_end_matches(|c| PathRules::HOST.is_separator(c));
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
    pub(crate) fn shown(&self, dir: &str) -> String {
        super::shown(self.expand(dir))
    }

    /// The spelling this parsed from.
    pub(crate) fn to_literal(&self) -> String {
        let suffix = self.suffix.as_deref().unwrap_or_default();
        match self.base {
            Base::Home => format!("~{suffix}"),
            Base::Xdg(kind) => format!("xdg:{}{suffix}", <&str>::from(kind)),
        }
    }
}

/// Fold a leading `home` prefix to `~` for display, inverting
/// [`Abbrev::shown`].
///
/// The match is on component boundaries, so home `/home/al` leaves
/// `/home/alex` alone where a `starts_with` on the raw string would clip it.
pub fn abbreviate_home(path: &str, home: Option<&str>) -> String {
    abbreviate_home_for(path, home, PathRules::HOST)
}

/// `p`, a path of this machine, for a person's eye alone: [`shown`](super::shown),
/// its home folded to `~`.  What a program, an agent or the log is given, and an
/// error, keep the whole path.
pub fn shown_at_home(p: impl AsRef<Path>) -> String {
    abbreviate_home(&super::shown(p), EnvVars::new().home().as_deref())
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
    let mut tail = super::lex::windows_head(path)
        .split(|c| PathRules::Windows.is_separator(c))
        .filter(|name| !name.is_empty());
    super::lex::windows_components(home.as_bytes())
        .all(|name| {
            tail.next()
                .is_some_and(|own| own.as_bytes().eq_ignore_ascii_case(name))
        })
        .then(|| tail.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tilde(suffix: Option<&str>) -> Abbrev {
        Abbrev {
            base: Base::Home,
            suffix: suffix.map(str::to_owned),
        }
    }

    #[test]
    fn a_path_within_the_home_is_shown_from_the_tilde() {
        let _env = crate::host::test_support::env_guard();
        let home = EnvVars::new().home().expect("a home");
        let dir = PathBuf::from(&home);
        let sibling = format!("{}andra", home.trim_end_matches(['/', '\\']));
        assert_eq!(shown_at_home(&dir), "~");
        assert_eq!(shown_at_home(dir.join("x")), "~/x");
        assert_eq!(shown_at_home(&sibling), super::super::shown(&sibling));
        assert_eq!(shown_at_home(dir.join("~")), "~/~");
    }

    #[test]
    fn parse_refuses_every_other_tilde() {
        for input in ["~bob", "~bob/x", "a~b", "~5", "x", "xdg:cofnig", "xdg:"] {
            assert_eq!(Abbrev::parse(input), None, "{input}");
        }
    }

    /// The name ends at one separator of the rules' own, and the subpath is
    /// the rest: under POSIX `\` is a byte of a name.
    #[test]
    fn an_xdg_name_ends_at_a_separator_of_its_rules() {
        for (input, posix, windows) in [
            ("xdg:config//etc", Some("//etc"), Some("//etc")),
            (r"xdg:config\x", None, Some(r"\x")),
        ] {
            for (rules, want) in [(PathRules::Posix, posix), (PathRules::Windows, windows)] {
                let want = want.map(|suffix| Abbrev {
                    base: Base::Xdg(XdgKind::Config),
                    suffix: Some(suffix.into()),
                });
                assert_eq!(Abbrev::parse_for(input, rules), want, "{input} {rules:?}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_typed_path_is_expanded_against_its_base() {
        let env = EnvVars::from_pairs([("HOME", "/h"), ("XDG_CACHE_HOME", "/c")]).unwrap();
        for (typed, want) in [
            ("~/x", "/h/x"),
            ("xdg:cache/x", "/c/x"),
            ("xdg:cofnig/x", "xdg:cofnig/x"),
        ] {
            assert_eq!(expand_typed(typed, &env), PathBuf::from(want), "{typed}");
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
        let parsed = Abbrev::parse_for(r"~\sub", PathRules::Windows);
        assert_eq!(parsed, Some(tilde(Some(r"\sub"))));
        assert_eq!(parsed.unwrap().to_literal(), r"~\sub");
        assert_eq!(Abbrev::parse_for(r"~\sub", PathRules::Posix), None);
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

    /// Forward-slash verbatim spellings match too, and `UNC` marks a share
    /// only after a verbatim prefix.
    #[test]
    fn a_home_prefix_is_matched_by_windows_display_identity() {
        for (path, home, within) in [
            (r"C:\WORK\sub", r"c:\work", true),
            (r"c:\Work\Sub", r"C:\WORK", true),
            (r"c:/work/sub", r"C:\work", true),
            (r"C:\work\sub", "c:/work", true),
            (r"\\?\C:\work\sub", r"C:\work", true),
            (r"C:\work\sub", r"\\?\C:\work", true),
            (r"\\?\C:\work\sub", r"\\?\c:\WORK", true),
            (r"\\?\UNC\server\share\sub", r"\\server\share", true),
            (r"//?/C:/work/sub", r"C:\work", true),
            (r"C:\work\sub", "//?/c:/work", true),
            (r"//?/C:/work/sub", r"\\?\c:\WORK", true),
            (r"//?\C:\work/sub", r"C:\work", true),
            ("//?/UNC/server/share/sub", r"\\server\share", true),
            (r"\\?\unc\srv\sh\x", r"\\srv\sh", true),
            (r"UNC\srv\x", r"\\srv", false),
            (r"C:\workshop", r"C:\work", false),
            (r"D:\work\sub", r"C:\work", false),
            (r"C:\w\éclair", r"C:\w\Éclair", false),
        ] {
            let shown = abbreviate_home_for(path, Some(home), PathRules::Windows);
            assert_eq!(shown.starts_with('~'), within, "{path} at {home}: {shown}");
        }
    }
}
