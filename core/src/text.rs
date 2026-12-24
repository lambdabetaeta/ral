//! Text primitives the whole tree shares.
//!
//! Byte↔char conversion, plurals, near-name suggestions, and fuzzy ranking.

use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::sync::Arc;

/// Byte offset to character offset — ariadne and the REPL frontends index by char.
pub fn byte_to_char(source: &str, byte_offset: usize) -> usize {
    source[..source.floor_char_boundary(byte_offset)]
        .chars()
        .count()
}

/// Inverse of [`byte_to_char`]; a `cursor` at or past the character count yields
/// `text.len()`, so the result is always a valid slice boundary.
pub fn char_to_byte(text: &str, cursor: usize) -> usize {
    text.char_indices()
        .nth(cursor)
        .map_or(text.len(), |(i, _)| i)
}

/// Up to `limit` of `candidates` within edit distance 2 of `name`, nearest
/// first, each once: the likely intents of a misspelling.
pub fn near_names<'a>(
    name: &str,
    candidates: impl IntoIterator<Item = &'a str>,
    limit: usize,
) -> Vec<&'a str> {
    let mut near: Vec<_> = candidates
        .into_iter()
        .map(|c| (strsim::damerau_levenshtein(name, c), c))
        .filter(|(d, _)| *d <= 2)
        .collect();
    near.sort_unstable();
    near.dedup();
    near.into_iter().take(limit).map(|(_, c)| c).collect()
}

/// `n` followed by `noun`, with number agreement.
pub fn plural<N: std::fmt::Display + PartialEq + From<u8> + Copy>(n: N, noun: &str) -> String {
    if n == N::from(1) {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// `items` as a sentence lists them: "a, b and c".
pub fn listed(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [only] => only.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// The word for a place in an order that starts at 1.
pub fn ordinal(n: usize) -> String {
    const WORDS: [&str; 6] = ["first", "second", "third", "fourth", "fifth", "sixth"];
    if let Some(&word) = n.checked_sub(1).and_then(|n| WORDS.get(n)) {
        return word.into();
    }
    let ending = match n % 10 {
        _ if (11..=13).contains(&(n % 100)) => "th",
        1 => "st",
        2 => "nd",
        3 => "rd",
        _ => "th",
    };
    format!("{n}{ending}")
}

/// The names of `params` as a sentence lists them, if there are any and each
/// has its own.
pub fn named(params: &[Option<Arc<str>>]) -> Option<String> {
    let names: Option<Vec<_>> = (params.iter())
        .map(|name| name.as_deref().map(code))
        .collect();
    names
        .filter(|names| !names.is_empty())
        .map(|names| listed(&names))
}

/// Those of `params` from the `from`th on, by their names or else their places.
pub fn which(params: &[Option<Arc<str>>], from: usize, noun: &str) -> String {
    named(&params[from..]).unwrap_or_else(|| {
        let places: Vec<_> = (from + 1..=params.len()).map(ordinal).collect();
        let s = if places.len() == 1 { "" } else { "s" };
        format!("the {} {noun}{s}", listed(&places))
    })
}

/// A duration to the nanosecond: `1.000000250 seconds`.
pub fn precise_seconds(duration: std::time::Duration) -> String {
    format!(
        "{}.{:09} seconds",
        duration.as_secs(),
        duration.subsec_nanos()
    )
}

/// `noun` with its indefinite article, judged by spelling.
pub fn indefinite(noun: &str) -> String {
    let a = if noun.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "an"
    } else {
        "a"
    };
    format!("{a} {noun}")
}

/// Fuzzy-rank `items` against `needle`, best first, dropping non-matches.
///
/// An empty needle matches everything. Ties break alphabetically, then by
/// input order.
pub fn rank<T: AsRef<str>>(needle: &str, items: impl IntoIterator<Item = T>) -> Vec<T> {
    rank_by(needle, items, |item: &T| item.as_ref())
}

/// As [`rank`], using the borrowed text returned by `haystack`.
pub fn rank_by<T>(
    needle: &str,
    items: impl IntoIterator<Item = T>,
    haystack: impl Fn(&T) -> &str,
) -> Vec<T> {
    let mut matcher = Matcher::new(Config::DEFAULT);
    // Search operators such as `'` and `^` are literal; whitespace splits atoms.
    let pattern = Pattern::new(
        needle,
        CaseMatching::Smart,
        Normalization::Smart,
        AtomKind::Fuzzy,
    );
    let mut buf = Vec::new();
    let mut scored: Vec<(T, u32)> = items
        .into_iter()
        .filter_map(|item| {
            let score = pattern.score(Utf32Str::new(haystack(&item), &mut buf), &mut matcher)?;
            Some((item, score))
        })
        .collect();
    // A stable sort, so items sharing a haystack keep the order they came in.
    scored.sort_by(|(a, sa), (b, sb)| sb.cmp(sa).then_with(|| haystack(a).cmp(haystack(b))));
    scored.into_iter().map(|(item, _)| item).collect()
}

/// A quoted diagnostic spelling, preserving native units without path normalization.
#[allow(
    clippy::unnecessary_debug_formatting,
    reason = "native names need lossless escaping, not lossy Display"
)]
pub fn quote_native(name: &std::ffi::OsStr) -> String {
    format!("{name:?}")
}

/// `src` as a code span that pastes back as ral: doubled around a tag's backtick.
pub fn code(src: &str) -> String {
    if src.contains('`') {
        format!("`` {src} ``")
    } else {
        format!("`{src}`")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinals_past_the_words_end_as_they_are_read() {
        let read = [1, 6, 7, 11, 21, 22, 112, 123].map(ordinal);
        assert_eq!(
            read,
            [
                "first", "sixth", "7th", "11th", "21st", "22nd", "112th", "123rd"
            ]
        );
    }

    #[test]
    fn char_byte_round_trip_unicode() {
        let s = "héllo🦀world";
        let nchars = s.chars().count();
        for n in 0..=nchars {
            assert_eq!(byte_to_char(s, char_to_byte(s, n)), n);
        }
    }

    #[test]
    fn char_to_byte_past_end_clamps() {
        let s = "héllo";
        assert_eq!(char_to_byte(s, 9999), s.len());
    }

    /// Two items may share a haystack — two providers listing one model name.
    /// Both survive, in the order they came in: the sort is stable, so the
    /// alphabetical tie-break cannot collapse them onto one another.
    #[test]
    fn identical_haystacks_both_survive_in_input_order() {
        let ranked = rank_by("x", vec![(1, "x"), (2, "x")], |item: &(i32, &str)| item.1);
        assert_eq!(ranked, vec![(1, "x"), (2, "x")]);
    }

    #[test]
    fn near_names_ranks_dedups_and_caps() {
        let pool = ["lenght", "length", "length", "lengths", "xyz", "len"];
        assert_eq!(
            near_names("lenght", pool, 3),
            ["lenght", "length", "lengths"]
        );
        assert_eq!(near_names("lenght", pool, 1), ["lenght"]);
        assert_eq!(near_names("qqqqq", pool, 3), Vec::<&str>::new());
    }
}
