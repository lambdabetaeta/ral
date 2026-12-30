//! The path half of completing a typed word: where it splits into the
//! directory to list and the needle to match, which of that directory's
//! entries it offers, and how a chosen entry is spelled back.
//!
//! The directory listed is handed to the OS, so its `~` or `xdg:` expands natively
//! ([`Abbrev::expand`]).  The spelling is a path ral shows
//! ([`super::shown`]): the typed directory `/`-separated, its `~` kept as
//! typed, and expanded only on request — by [`Abbrev::shown`], the inverse
//! of [`abbreviate_home`](super::abbreviate_home) — for a word that must be
//! quoted, where either would be text.

use std::path::PathBuf;

use super::{Abbrev, Base, PathRules};

/// A typed word as a path being completed: its directory part, as typed, and
/// the needle after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartialPath<'a> {
    dir: &'a str,
    needle: &'a str,
    /// What the `~` or `xdg:` that opens `dir` stands for, where one does.
    base: Option<String>,
}

impl<'a> PartialPath<'a> {
    /// Split `word` after its last separator, every character plain, as inside
    /// quotes.
    pub fn literal(word: &'a str) -> Self {
        let cut = word
            .rfind(|c| PathRules::HOST.is_separator(c))
            .map_or(0, |at| at + 1);
        let (dir, needle) = word.split_at(cut);
        Self {
            dir,
            needle,
            base: None,
        }
    }

    /// [`literal`](Self::literal), but that a `~` or `xdg:` opening the
    /// directory stands for what `base_dir` says, and a lone `~` is `~/`.
    /// `None` where `base_dir` knows no such directory.
    pub fn of(word: &'a str, base_dir: impl FnOnce(Base) -> Option<String>) -> Option<Self> {
        let split = Self::literal(if word == "~" { "~/" } else { word });
        let base = match Abbrev::parse(split.dir) {
            Some(abbrev) => Some(base_dir(abbrev.base)?),
            None => None,
        };
        Some(Self { base, ..split })
    }

    /// What the directory's entries are matched against.
    pub fn needle(&self) -> &'a str {
        self.needle
    }

    /// Whether the word has no directory part: a needle alone.
    pub fn is_bare(&self) -> bool {
        self.dir.is_empty()
    }

    /// `./` for a bare word; otherwise the typed directory with its `~` or
    /// `xdg:` expanded natively. The lister anchors relative directories.
    pub fn listing(&self) -> PathBuf {
        let dir = if self.is_bare() { "./" } else { self.dir };
        self.expand_by(dir, PathBuf::from, Abbrev::expand)
    }

    /// Whether a `~` or `xdg:` opens the directory.
    pub fn is_abbreviated(&self) -> bool {
        self.base.is_some()
    }

    /// Whether the entry `name` is offered: a dotfile only to a needle that
    /// itself starts with `.`.  Matching it against the needle is the
    /// caller's.
    pub fn offers(&self, name: &str) -> bool {
        self.needle.starts_with('.') || !name.starts_with('.')
    }

    /// The word completing to `entry` (a [`spell_entry`] spelling): the typed
    /// directory as ral shows it, then the entry, never an option.
    pub fn completed(&self, entry: &str) -> String {
        super::as_argument(super::shown(self.dir) + entry)
    }

    /// `word`, a spelling this partial path [`completed`](Self::completed),
    /// with its `~` or `xdg:` expanded as ral shows the expansion.
    pub fn expand(&self, word: &str) -> String {
        self.expand_by(word, str::to_owned, Abbrev::shown)
    }

    /// `word` with its `~` or `xdg:` expanded by `expand`, or taken `as_typed`
    /// when it has none to expand, a bare word's being part of an entry's name.
    fn expand_by<'w, T>(
        &self,
        word: &'w str,
        as_typed: impl FnOnce(&'w str) -> T,
        expand: impl FnOnce(&Abbrev, &str) -> T,
    ) -> T {
        match (&self.base, Abbrev::parse(word)) {
            (Some(dir), Some(abbrev)) => expand(&abbrev, dir),
            _ => as_typed(word),
        }
    }
}

/// A directory entry `name` as completion spells it: a directory with `/`
/// after it.
pub fn spell_entry(name: &str, is_dir: bool) -> String {
    if is_dir {
        format!("{name}/")
    } else {
        name.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(word: &str) -> PartialPath<'_> {
        PartialPath::of(word, |_| Some("/home/al".into())).unwrap()
    }

    #[test]
    fn the_word_splits_after_its_last_separator() {
        let p = typed("src/path/wa");
        assert_eq!((p.needle(), p.is_bare()), ("wa", false));
        assert_eq!(p.listing(), PathBuf::from("src/path/"));
        assert_eq!(
            p.completed(&spell_entry("walk.rs", false)),
            "src/path/walk.rs"
        );
        let bare = typed("wa");
        assert_eq!((bare.needle(), bare.is_bare()), ("wa", true));
        assert_eq!(bare.listing(), PathBuf::from("./"));
        assert_eq!(typed("-").completed("-rf"), "./-rf");
    }

    #[test]
    fn a_lone_tilde_is_home_as_a_directory_unless_literal() {
        let p = typed("~");
        assert_eq!((p.needle(), p.listing()), ("", PathBuf::from("/home/al/")));
        assert_eq!(p.completed(&spell_entry("src", true)), "~/src/");
        let literal = PartialPath::literal("~");
        assert_eq!((literal.needle(), literal.is_bare()), ("~", true));
    }

    #[test]
    fn a_tilde_expands_only_against_a_known_home() {
        let p = typed("~/a b");
        assert_eq!(p.expand("~/a b.txt"), "/home/al/a b.txt");
        assert_eq!(typed("").expand("~"), "~", "an entry's name");
        assert_eq!(PartialPath::of("~/x", |_| None), None);
        assert!(PartialPath::of("x", |_| None).is_some());
        let quoted = PartialPath::literal("~/x");
        assert_eq!(quoted.listing(), PathBuf::from("~/"));
    }
}
