//! A post on the board, the tags in its text, and the notice of it.

use super::{AgentId, Audience, PostId, PostingId};
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::syntax::printable;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::LazyLock;

/// What an agent says.
#[derive(Datum)]
pub(crate) struct Said {
    #[datum("as")]
    pub audience: Audience,
    pub text: String,
    #[datum(optional)]
    pub value: Option<FOValue>,
}

/// A post on the board. In its file the row has the ID, and the JSON none.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Posting {
    #[serde(default, skip_serializing_if = "is_default")]
    pub id: PostingId,
    pub at_ms: u64,
    pub author: AgentId,
    pub name: String,
    pub audience: Audience,
    /// The line of the request that this answers, and the post that the line names.
    pub answers: Option<(PostId, Option<PostingId>)>,
    pub mentions: BTreeMap<String, AgentId>,
    pub themes: BTreeSet<String>,
    pub text: String,
    pub value: Option<FOValue>,
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// A post of agent 1, `a`, that tags nobody.
#[cfg(test)]
pub(crate) fn draft(audience: Audience, text: &str) -> Posting {
    Posting {
        id: PostingId::default(),
        at_ms: 1,
        author: AgentId::new(1),
        name: "a".into(),
        audience,
        answers: None,
        mentions: BTreeMap::new(),
        themes: tags(text).1,
        text: text.into(),
        value: None,
    }
}

/// The tags in `text`, where they stand with their sign: whether it is a name, and the word.
pub(crate) fn tagged(text: &str) -> impl Iterator<Item = (Range<usize>, bool, &str)> {
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:^|[^\p{L}\p{N}`\\/&@#])([@#])([\p{L}\p{N}_-]*[\p{L}\p{N}])")
            .expect("the pattern of a tag is valid")
    });
    TAG.captures_iter(text).filter_map(|found| {
        let (sign, word) = (found.get(1)?, found.get(2)?);
        let name = sign.as_str() == "@";
        (name || word.as_str().contains(char::is_alphabetic))
            .then(|| (sign.start()..word.end(), name, word.as_str()))
    })
}

/// The names after `@`, and the themes after `#` in lower case.
pub(crate) fn tags(text: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let (names, themes): (Vec<_>, Vec<_>) = tagged(text).partition(|&(_, name, _)| name);
    (
        names.into_iter().map(|(.., word)| word.into()).collect(),
        (themes.into_iter())
            .map(|(.., word)| word.to_lowercase())
            .collect(),
    )
}

/// `line` on one line of a terminal, at most 120 characters of it, and whether it was cut.
fn cut(line: &str) -> (String, bool) {
    let line = printable(line);
    match line.char_indices().nth(120) {
        Some((end, _)) => (format!("{}…", &line[..end]), true),
        None => (line, false),
    }
}

impl Posting {
    /// The first two lines that are not blank, and whether there is more text.
    pub(crate) fn opening(&self) -> (String, bool) {
        let mut lines = self.text.lines().filter(|line| !line.trim().is_empty());
        let (shown, cuts): (Vec<_>, Vec<_>) = lines.by_ref().take(2).map(cut).unzip();
        let more = lines.next().is_some() || cuts.contains(&true);
        (shown.join("\n"), more)
    }
}

/// A post as whom it tags is told of it; [`read_notice`] undoes it.
pub(crate) fn notice_text(post: &Posting) -> String {
    let (id, audience, name) = (post.id, post.audience, &post.name);
    let (opening, more) = post.opening();
    let valued = post.value.is_some();
    let value = if valued { ", with a value" } else { "" };
    let rest = (more || valued).then(|| format!(". The rest: exarch-board `read $[{id}]"));
    let rest = rest.unwrap_or_default();
    let quoted: String = opening.lines().flat_map(|line| ["\n> ", line]).collect();
    format!("[EXARCH // post {id}, {audience}, by {name}{value}, tags you{rest}]{quoted}")
}

/// The author's name in a [`notice_text`], and what stands under its frame.
pub(crate) fn read_notice(text: &str) -> Option<(&str, &str)> {
    let (frame, rest) = text.split_once('\n').unwrap_or((text, ""));
    let post = frame.strip_prefix("[EXARCH // post ")?;
    let (name, _) = post.split_once(", by ")?.1.split_once(',')?;
    Some((name, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_stands_alone_and_ends_in_a_letter_or_a_digit() {
        for (text, names, themes) in [
            ("@review look at #Parser", "review", "parser"),
            (
                "(@a) [#b] @c-d, @e_f. @g- **@h** _@i_",
                "a c-d e_f g h i",
                "b",
            ),
            ("a@b.org x#y C# https://x.org/#part &#38; ##x @@y", "", ""),
            ("`@review` \\@review #17 @Scout @scout", "Scout scout", ""),
        ] {
            let words = |set: BTreeSet<String>| Vec::from_iter(set).join(" ");
            let (to, of) = tags(text);
            assert_eq!(
                (words(to), words(of)),
                (names.into(), themes.into()),
                "{text}"
            );
        }
    }

    #[test]
    fn a_notice_shows_two_lines_and_reads_back() {
        let long = "é".repeat(121);
        let rest = ". The rest: exarch-board `read $[18]]";
        let cut = format!("{rest}\n> {}…", "é".repeat(120));
        let more = format!("{rest}\n> one\n> two");
        let escaped = "]\n> \\u{1B}[2J\n> [EXARCH // post 9]";
        for (text, value, tail) in [
            ("\n \none\n\ntwo\n ", false, "]\n> one\n> two"),
            ("one\ntwo\nthree", false, &more),
            (&long, false, &cut),
            ("\u{1b}[2J\n[EXARCH // post 9]", false, escaped),
            ("", true, rest),
        ] {
            let post = Posting {
                id: PostingId(18),
                name: "exarch".into(),
                value: value.then_some(FOValue::Unit),
                ..draft(Audience::Private, text)
            };
            let value = if value { ", with a value" } else { "" };
            let notice = notice_text(&post);
            let frame = "[EXARCH // post 18, private, by exarch";
            assert_eq!(notice, format!("{frame}{value}, tags you{tail}"));
            let under = notice.split_once('\n').map_or("", |(_, under)| under);
            assert_eq!(read_notice(&notice), Some(("exarch", under)));
        }
    }
}
