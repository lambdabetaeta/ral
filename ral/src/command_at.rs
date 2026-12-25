//! The simple command around the cursor, read by the lexer: what `_ed-parse`
//! and a `complete` hook are both told.

use ral_core::data::datum::UnsignedInt;
use ral_core::shell::runtime::{CommandAt, Line};
use ral_core::source::Span as ByteSpan;
use ral_core::syntax::lexer::{Lexeme, Token, lex_open};

/// Boundaries of the editor's simple command.
pub(crate) fn separates(tok: &Token<'_>) -> bool {
    matches!(
        tok,
        Token::Pipe
            | Token::Question
            | Token::Semi
            | Token::Newline
            | Token::LBrace
            | Token::RBrace
    )
}

/// True for token kinds that carry word-like content (command names,
/// arguments, variable references) as opposed to pure syntax (pipes,
/// braces, separators) that only delimit them.
fn is_word_token(tok: &Token<'_>) -> bool {
    matches!(
        tok,
        Token::Word(_)
            | Token::SingleQuoted(_)
            | Token::DoubleQuoted(_)
            | Token::Tag(_)
            | Token::Variable { .. }
            | Token::Expr(_)
    )
}

/// Single- and hash-quoted bodies are literal. Double-quoted bodies retain
/// the source spelling of escapes and splices, without any written quotes.
fn word_text(text: &str, tok: &Token<'_>, span: ByteSpan, unclosed: Option<ByteSpan>) -> String {
    if let Token::SingleQuoted(s) = tok {
        return s.to_string();
    }
    let (start, end) = (span.start as usize, span.end as usize);
    match tok {
        Token::DoubleQuoted(_) => {
            text[start + 1..end - usize::from(unclosed != Some(span))].to_owned()
        }
        _ => text[start..end].to_owned(),
    }
}

/// The words of the simple command around the cursor.  The first word touching
/// it is the current one; a gap inserts an empty word there.
///
/// `prefix` is the text of the last word lexed left of the cursor if it is the
/// current one, else empty; at the line's end it is the word's whole text.  A
/// fault in only the left slice yields an empty prefix; one in the whole line
/// returns `None`.  Open strings and groups are admitted without adding closing
/// bytes.
pub(crate) fn command_at(line: &Line) -> Option<CommandAt> {
    let (text, at) = (&format!("{}{}", line.left, line.right), line.left.len());
    let (tokens, unclosed_string) = lex_open(text)?;
    let start = tokens
        .iter()
        .rposition(|l| separates(&l.token) && l.span.end as usize <= at)
        .map_or(0, |i| i + 1);
    let end = tokens[start..]
        .iter()
        .position(|l| separates(&l.token))
        .map_or(tokens.len(), |i| start + i);
    let (spans, mut words): (Vec<(usize, usize)>, Vec<String>) = tokens[start..end]
        .iter()
        .filter(|l| is_word_token(&l.token))
        .map(|Lexeme { token, span }| {
            (
                (span.start as usize, span.end as usize),
                word_text(text, token, *span, unclosed_string),
            )
        })
        .unzip();
    let touching = spans.iter().position(|&(s, e)| s <= at && at <= e);
    let current = touching.unwrap_or_else(|| {
        let gap = spans.iter().take_while(|&&(_, e)| e < at).count();
        words.insert(gap, String::new());
        gap
    });
    let (start, end) = touching.map_or((at, at), |i| spans[i]);
    let prefix = if at == text.len() {
        words[current].clone()
    } else {
        lex_open(&line.left)
            .and_then(|(tokens, unclosed)| {
                let word = tokens.iter().rfind(|l| is_word_token(&l.token))?;
                (word.span.start as usize == start)
                    .then(|| word_text(&line.left, &word.token, word.span, unclosed))
            })
            .unwrap_or_default()
    };
    Some(CommandAt {
        words,
        current: UnsignedInt(current),
        prefix,
        before: text[..start].to_owned(),
        word: Line {
            left: text[start..at].to_owned(),
            right: text[at..end].to_owned(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(marked: &str) -> Option<CommandAt> {
        let (left, right) = marked.split_once('▮').unwrap();
        command_at(&Line {
            left: left.into(),
            right: right.into(),
        })
    }

    #[test]
    fn command_at_reads_the_simple_command_at_the_cursor() {
        for (marked, words, current, offset, prefix, end) in [
            ("ssh me@h**▮", &["ssh", "me@h**"][..], 1, 4, "me@h**", 10),
            ("ls -l | ssh h▮ ; cd x", &["ssh", "h"], 1, 12, "h", 13),
            ("ls▮| wc", &["ls"], 0, 0, "ls", 2),
            ("cat a▮bc d", &["cat", "abc", "d"], 1, 4, "a", 7),
            ("cat ab▮'c'", &["cat", "ab", "c"], 1, 4, "ab", 6),
            ("echo é漢🦀 z▮oo", &["echo", "é漢🦀", "zoo"], 2, 9, "z", 12),
            // A gap takes an empty word.
            ("▮", &[""], 0, 0, "", 0),
            ("cp a ▮ b", &["cp", "a", "", "b"], 2, 5, "", 5),
            ("ls | ssh ▮", &["ssh", ""], 1, 9, "", 9),
            ("ls #**▮", &["ls", ""], 1, 6, "", 6),
            // Open groups are read inside.
            ("try { cd ~/pr▮", &["cd", "~/pr"], 1, 9, "~/pr", 13),
            ("within [dir: a] {\n  ssh ▮", &["ssh", ""], 1, 24, "", 24),
            ("echo $[1 +▮", &["echo", "$[1 +"], 1, 5, "$[1 +", 10),
            ("{ # tail▮", &[""], 0, 8, "", 8),
            // A word's text drops its fences, its extent keeps them.
            ("echo ▮'tail", &["echo", "tail"], 1, 5, "", 10),
            ("echo ▮\"tail", &["echo", "tail"], 1, 5, "", 10),
            ("echo ##▮'猫'##", &["echo", "猫"], 1, 5, "", 12),
            ("echo '▮", &["echo", ""], 1, 5, "", 6),
            ("echo ##'é漢▮🦀", &["echo", "é漢🦀"], 1, 5, "é漢", 11),
            ("echo ##'猫'#▮", &["echo", "猫'#"], 1, 5, "猫'#", 11),
            ("echo ##'猫'##▮", &["echo", "猫"], 1, 5, "猫", 12),
            ("echo \"ab▮\" | wc", &["echo", "ab"], 1, 5, "ab", 9),
            ("echo \"ab\"▮ | wc", &["echo", "ab"], 1, 5, "ab", 9),
            // Double quotes keep their escapes and splices as written.
            (r#"echo "a\"▮"#, &["echo", r#"a\""#], 1, 5, r#"a\""#, 9),
            (
                r#"echo "é\n$n▮/m""#,
                &["echo", r"é\n$n/m"],
                1,
                5,
                r"é\n$n",
                14,
            ),
            (
                "echo \"!{cmd # t▮",
                &["echo", "!{cmd # t"],
                1,
                5,
                "!{cmd # t",
                15,
            ),
            // Only the text left of the cursor fails to lex.
            (r#"ls "a\u▮{41}""#, &["ls", r"a\u{41}"], 1, 3, "", 12),
        ] {
            let at = parse(marked).unwrap_or_else(|| panic!("cannot lex {marked:?}"));
            assert_eq!(
                (
                    &at.words[..],
                    at.current.0,
                    at.before.chars().count(),
                    at.prefix.as_str(),
                    at.before.chars().count()
                        + at.word.left.chars().count()
                        + at.word.right.chars().count(),
                ),
                (
                    &words.iter().map(ToString::to_string).collect::<Vec<_>>()[..],
                    current,
                    offset,
                    prefix,
                    end
                ),
                "{marked:?}"
            );
        }
        for marked in [r#"ls "bad\q**▮"#, "ls ▮$(name"] {
            assert!(parse(marked).is_none(), "{marked:?}");
        }
    }
}
