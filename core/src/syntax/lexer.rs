//! Lexer: source text → a flat `Vec<Lexeme>`.  Spans carry byte
//! offsets and a [`FileId`]; line and column are recovered at render time.
//!
//! The innermost open delimiter sets the lexical mode.  Newlines separate
//! statements except inside `[…]` and `$[…]`, where they are whitespace, so
//! `{ [ ] }` and `[ { } ]` both behave.  Inside `$[…]` the operators are
//! tokens of their own, [`Token::Op`] — `<` is a comparison, not a redirect, and
//! `1+1` is three tokens — while everywhere else they keep their shell meaning.  A `;`
//! is a hard separator: the parser continues pipelines and chains across
//! newlines, never across a `;`.
//!
//! Nested forms — the body of `$[…]`, and every `$…` / `!…` splice inside
//! `"…"`: are lexed in place and stored as token streams inside
//! [`Token::Expr`] or [`StringPart::Splice`]. Their spans index the outer file.

use crate::path::Abbrev;
use crate::path::{PathRules, names_a_path_for};
use crate::source::{FileId, Span, Spanned};
use crate::syntax::ast::Word;
use crate::syntax::numeral;
use crate::syntax::{ArithOp, BinaryOp, CompareOp, EqOp, WriteMode};
use std::{borrow::Cow, fmt};

/// The identifier alphabet, `[a-zA-Z_]([a-zA-Z0-9_-]*[a-zA-Z0-9_])?`: the
/// two predicates the char-by-char scan needs, and the rule that a name
/// never ends with `-`.
fn is_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_'
}

fn is_ident_cont(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'
}

/// Validate a whole candidate string against the identifier alphabet.
pub(crate) fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(is_ident_start) && chars.all(is_ident_cont) && !s.ends_with('-')
}

/// The fewest `#`s a raw fence around `body` needs: neither `#…'` nor `'#…`
/// of its width may occur inside, so one more than the longest `#` run
/// touching a `'`. Linear: a run is read only from the quotes that bound it.
pub(crate) fn fence_level(body: &str) -> usize {
    fn hashes(run: impl Iterator<Item = u8>) -> usize {
        run.take_while(|&b| b == b'#').count()
    }
    body.match_indices('\'')
        .map(|(at, _)| 1 + hashes(body[..at].bytes().rev()).max(hashes(body[at + 1..].bytes())))
        .max()
        .unwrap_or(0)
}

/// The whitespace within a line.
fn is_inline_blank(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\r')
}

/// The whitespace that separates words: every other spacing character is
/// refused outside strings, since it would look like a separator and join.
fn is_blank(ch: char) -> bool {
    is_inline_blank(ch) || ch == '\n'
}

/// The word-*continuation* predicate: true when `ch` may appear after the
/// first char of a bare word.  Control and spacing characters are refused
/// outside strings; the rest are metacharacters that always need quoting.
///
/// Word *start* is narrower: `?`, `&`, `#`, `...`, `~`-forms, a digit run
/// before `>`/`<`, `:` and `,` all begin something else when they open a
/// token and are ordinary mid-word.  Position matters beyond that too:
/// `scan_bare_fragment` splits a `:` before whitespace, `,`, or a closer (`]`, `}`, `)`), and
/// punctuates a `,` inside `[…]`. See `is_bare_word` in [`crate::syntax::quote`] for
/// whole-string classification.
fn continues_bare_word(ch: char) -> bool {
    !(ch.is_control()
        || ch.is_whitespace()
        || matches!(
            ch,
            '|' | '{'
                | '}'
                | '['
                | ']'
                | '$'
                | '^'
                | '!'
                | '<'
                | '>'
                | '"'
                | '\''
                | '`'
                | '('
                | ')'
                | ';'
        ))
}

/// The Unicode bidirectional controls, refused everywhere in the source
/// (Trojan Source: they reorder how code displays relative to how it runs).
fn bidi_control_name(ch: char) -> Option<&'static str> {
    Some(match ch {
        '\u{202A}' => "left-to-right embedding",
        '\u{202B}' => "right-to-left embedding",
        '\u{202C}' => "pop directional formatting",
        '\u{202D}' => "left-to-right override",
        '\u{202E}' => "right-to-left override",
        '\u{2066}' => "left-to-right isolate",
        '\u{2067}' => "right-to-left isolate",
        '\u{2068}' => "first strong isolate",
        '\u{2069}' => "pop directional isolate",
        _ => return None,
    })
}

/// Whether the lexer refuses `ch` everywhere, so source can carry it only as
/// a `\u{…}` escape.
pub(crate) fn is_bidi_control(ch: char) -> bool {
    bidi_control_name(ch).is_some()
}

/// Expression operators, longest spelling first; widths are ASCII bytes.
fn operator_prefix(source: &str) -> Option<(Operator, usize)> {
    let arith = |op| Operator::Binary(BinaryOp::Arith(op));
    let compare = |op| Operator::Binary(BinaryOp::Compare(op));
    let eq = |op| Operator::Binary(BinaryOp::Eq(op));
    Some(match source.as_bytes() {
        [b'&', b'&', ..] => (Operator::And, 2),
        [b'|', b'|', ..] => (Operator::Or, 2),
        [b'=', b'=', ..] => (eq(EqOp::Eq), 2),
        [b'!', b'=', ..] => (eq(EqOp::Ne), 2),
        [b'<', b'=', ..] => (compare(CompareOp::Le), 2),
        [b'>', b'=', ..] => (compare(CompareOp::Ge), 2),
        [b'<', ..] => (compare(CompareOp::Lt), 1),
        [b'>', ..] => (compare(CompareOp::Gt), 1),
        [b'+', ..] => (arith(ArithOp::Add), 1),
        [b'-', ..] => (arith(ArithOp::Sub), 1),
        [b'*', ..] => (arith(ArithOp::Mul), 1),
        [b'/', ..] => (arith(ArithOp::Div), 1),
        [b'%', ..] => (arith(ArithOp::Mod), 1),
        _ => return None,
    })
}

/// Parts of an interpolated (double-quoted) string.
#[derive(Debug, Clone, PartialEq)]
pub enum StringPart<'s> {
    Literal(Cow<'s, str>),
    /// A `$…` or `!…` splice, as the very tokens it lexes to outside a
    /// string — `$name`, `$(name)`, `$[…]`, `!{…}`, `!$name`, the two
    /// undelimited forms with their `[key]` groups (see [`Lexer::scan_splice`])
    /// — so the parser reads it as one atom.  Also a leading `~` before `/`
    /// or the closing quote, as a lone abbreviation word.
    Splice(Vec<Lexeme<'s>>),
}

/// A token with its location.  Always located, unlike an AST node's
/// `Spanned<T>`, whose span may be synthetic.
#[derive(Debug, Clone, PartialEq)]
pub struct Lexeme<'s> {
    pub token: Token<'s>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Token<'s> {
    Word(Word<'s>),
    SingleQuoted(&'s str),
    DoubleQuoted(Vec<Spanned<StringPart<'s>>>),
    Caret,
    Pipe,
    Question,
    Colon,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    LParen,
    RParen,
    Comma,
    Spread,
    /// Variant tag `` `ident ``, stored without its backtick.
    Tag(&'s str),
    /// `$name` or `$(name)`, stored without its sigil; `delimited` records
    /// which.
    Variable {
        name: &'s str,
        delimited: bool,
    },
    /// Expression block `$[…]`, carrying its body's token stream.
    Expr(Vec<Lexeme<'s>>),
    Bang,
    /// An operator of `$[…]`, emitted nowhere else.
    Op(Operator),
    Newline,
    /// Separator run containing a `;` — never crossed by continuation.
    Semi,
    /// A redirect operator that takes a word.
    Redirect(RedirectOp),
    /// `2>&1`.
    StderrToStdout,
    Eof,
}

/// An operator inside `$[…]`: the binary ones the IR already names, and the
/// two connectives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operator {
    Binary(BinaryOp),
    And,
    Or,
}

impl fmt::Display for Operator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Binary(op) => fmt::Display::fmt(op, f),
            Self::And => f.write_str("&&"),
            Self::Or => f.write_str("||"),
        }
    }
}

/// Word-taking redirects; only output streams admit a write mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectOp {
    Read,
    HereString,
    Stdout(WriteMode),
    Stderr(WriteMode),
}

/// Every redirect spelling ral accepts, and the token each lexes to.
const REDIRECTS: [(&str, Token<'static>); 8] = [
    ("<", Token::Redirect(RedirectOp::Read)),
    ("<<", Token::Redirect(RedirectOp::HereString)),
    (">", Token::Redirect(RedirectOp::Stdout(WriteMode::Write))),
    (">>", Token::Redirect(RedirectOp::Stdout(WriteMode::Append))),
    (">~", Token::Redirect(RedirectOp::Stdout(WriteMode::Stream))),
    // Standard error streams: staging diagnostics for an atomic commit would
    // withhold them until the frame settles.
    ("2>", Token::Redirect(RedirectOp::Stderr(WriteMode::Stream))),
    (
        "2>>",
        Token::Redirect(RedirectOp::Stderr(WriteMode::Append)),
    ),
    ("2>&1", Token::StderrToStdout),
];

impl Token<'_> {
    /// The spelling of a redirect token; the table has one for each.
    fn redirect_spelling(&self) -> &'static str {
        REDIRECTS
            .iter()
            .find_map(|(spelling, token)| (token == self).then_some(*spelling))
            .expect("not a redirect token")
    }
}

impl fmt::Display for RedirectOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(Token::Redirect(*self).redirect_spelling())
    }
}

/// A token as a diagnostic names it: its spelling as code, a string's
/// shape without its body.
impl fmt::Display for Token<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Newline => "a newline",
            Self::Eof => "end of input",
            Self::Tag(s) => return write!(f, "`` `{s} ``"),
            Self::Word(Word::Abbrev(path)) => return write!(f, "`{}`", path.to_literal()),
            Self::Word(Word::Plain(s) | Word::Path(s)) => return write!(f, "`{s}`"),
            Self::SingleQuoted(_) => "`'…'`",
            Self::DoubleQuoted(_) => "`\"…\"`",
            Self::Variable {
                name,
                delimited: false,
            } => return write!(f, "`${name}`"),
            Self::Variable {
                name,
                delimited: true,
            } => return write!(f, "`$({name})`"),
            Self::Expr(_) => "`$[…]`",
            Self::Op(op) => return write!(f, "`{op}`"),
            Self::Redirect(_) | Self::StderrToStdout => {
                return write!(f, "`{}`", self.redirect_spelling());
            }
            Self::Caret => "`^`",
            Self::Pipe => "`|`",
            Self::Question => "`?`",
            Self::Colon => "`:`",
            Self::LBrace => "`{`",
            Self::RBrace => "`}`",
            Self::LBracket => "`[`",
            Self::RBracket => "`]`",
            Self::LParen => "`(`",
            Self::RParen => "`)`",
            Self::Comma => "`,`",
            Self::Spread => "`...`",
            Self::Bang => "`!`",
            Self::Semi => "`;`",
        })
    }
}

impl<'s> Token<'s> {
    pub fn as_plain_word(&self) -> Option<&'s str> {
        match self {
            Self::Word(word) => word.as_plain(),
            _ => None,
        }
    }
}

/// Which lexical form a string came from, so an unterminated-string
/// diagnostic can name the shape that wasn't closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StringForm {
    /// The fence's hash count; zero is an ordinary single quote.
    SingleQuoted(usize),
    DoubleQuoted,
}

impl StringForm {
    /// The closing delimiter, including the full `#` fence for a raw string.
    pub(crate) fn closing(&self) -> String {
        match self {
            Self::SingleQuoted(n) => format!("'{}", "#".repeat(*n)),
            Self::DoubleQuoted => "\"".into(),
        }
    }
}

impl fmt::Display for StringForm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SingleQuoted(0) => f.write_str("single-quoted string"),
            Self::SingleQuoted(_) => f.write_str("bumped single-quoted string"),
            Self::DoubleQuoted => f.write_str("double-quoted string"),
        }
    }
}

/// Structured lexer error.
///
/// The named arms let `needs_continuation` in `core/src/syntax/parser.rs`
/// and the ariadne renderer say *what* was left open and *where* it opened
/// — each carries its opener's [`Span`], with line and column recovered at
/// render time.
#[derive(Debug, Clone)]
pub enum LexErrorKind {
    /// A string hit EOF before its close.  `inner` carries a nested failure
    /// — an unclosed `!{…}` within — so the diagnostic can anchor at the
    /// outer string and still name the inner culprit.
    UnterminatedString {
        form: StringForm,
        opened: Span,
        inner: Option<Box<Self>>,
    },
    /// A `{}` or `[]` pair that never closed.
    UnterminatedBalanced {
        open: char,
        close: char,
        opened: Span,
    },
    /// A `$(…)` that never closed.
    UnclosedDeref { opened: Span },
    /// A closer that is not the innermost opener's, as `}` in `[a }`.  Not
    /// incomplete: no further input can make it right.
    Mismatched {
        open: char,
        opened: Span,
        close: char,
    },
    /// A non-closing quote preceded by its own raw fence's hash run.
    OpenerInRaw { level: usize, opened: Span },
    /// Everything unstructured: bad escapes, unexpected characters,
    /// expected-X-found-Y, redirect faults.
    Other(String),
}

impl LexErrorKind {
    /// True for the arms that mean "the user is still typing": the REPL
    /// prompts for more input, and an inner one is re-anchored into its
    /// enclosing string.
    pub(crate) fn is_incomplete(&self) -> bool {
        matches!(
            self,
            Self::UnterminatedString { .. }
                | Self::UnterminatedBalanced { .. }
                | Self::UnclosedDeref { .. }
        )
    }

    /// The headline without nested failures or the opener's position; the
    /// renderer labels the opener separately.
    pub(crate) fn headline(&self) -> String {
        match self {
            Self::UnterminatedString { form, .. } => {
                format!("unterminated {form}: expected closing `{}`", form.closing())
            }
            Self::UnterminatedBalanced { open, close, .. } => {
                format!("unterminated `{open}…{close}`")
            }
            Self::UnclosedDeref { .. } => "unclosed `$(…)`".into(),
            Self::Mismatched { open, close, .. } => {
                format!("mismatched `{close}`: the innermost open delimiter is `{open}`")
            }
            Self::OpenerInRaw { level, .. } => {
                let hashes = "#".repeat(*level);
                format!(
                    "`{hashes}'` inside a raw string opened with `{hashes}'`: \
                     close that string with `'{hashes}` first, or write it with one more `#` \
                     on each side if `{hashes}'` is text"
                )
            }
            Self::Other(s) => s.clone(),
        }
    }

    /// One user-facing line: the headline, then the nested one it hides.
    pub fn message(&self) -> String {
        match self {
            Self::UnterminatedString {
                inner: Some(inner), ..
            } => format!("{}; nested {}", self.headline(), inner.message()),
            _ => self.headline(),
        }
    }
}

#[derive(Debug)]
pub struct LexError {
    pub kind: LexErrorKind,
    /// The opening delimiter for the "unterminated" kinds, the offending
    /// position for definite errors.
    pub span: Span,
}

impl LexError {
    /// The message rendered from the structured `kind`.
    pub fn message(&self) -> String {
        self.kind.message()
    }
}

impl fmt::Display for LexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "lex error: {}", self.message())
    }
}

/// Tokenise `source` with a placeholder file id.
///
/// # Errors
/// An unterminated string, delimiter, or `$(…)`, or a lexical fault such as
/// an invalid escape or an unexpected character.
pub fn lex(source: &str) -> Result<Vec<Lexeme<'_>>, LexError> {
    lex_with(source, FileId::DUMMY)
}

/// Lex an editor buffer, admitting open strings and groups at EOF.
///
/// The tokens refer only to written bytes; no closing tokens are invented.
/// The span is the outermost unclosed string, which has no closing quote to
/// strip.  Definite lexical faults and unfinished `$(…)` return `None`.
pub fn lex_open(text: &str) -> Option<(Vec<Lexeme<'_>>, Option<Span>)> {
    tokenize(text, FileId::DUMMY, PathRules::HOST, EofPolicy::AllowOpen).ok()
}

/// Tokenise `source`, attributing every token's byte range to `file`.
///
/// # Errors
/// An unterminated string, delimiter, or `$(…)`, or a lexical fault such as
/// an invalid escape or an unexpected character.
pub(crate) fn lex_with(source: &str, file: FileId) -> Result<Vec<Lexeme<'_>>, LexError> {
    lex_for(source, file, PathRules::HOST)
}

/// [`lex_with`] under given path rules, which decide what makes a bare word
/// a path: a `\` separates only under Windows.
fn lex_for(source: &str, file: FileId, rules: PathRules) -> Result<Vec<Lexeme<'_>>, LexError> {
    tokenize(source, file, rules, EofPolicy::RequireClosed).map(|(tokens, _)| tokens)
}

fn tokenize(
    source: &str,
    file: FileId,
    rules: PathRules,
    eof: EofPolicy,
) -> Result<(Vec<Lexeme<'_>>, Option<Span>), LexError> {
    u32::try_from(source.len()).map_err(|_| {
        Lexer::error(
            Span::point(file, 0),
            "source exceeds the 4 GiB span limit: split it into smaller modules",
        )
    })?;
    if let Some((at, ch, name)) = source
        .char_indices()
        .find_map(|(i, ch)| bidi_control_name(ch).map(|n| (i, ch, n)))
    {
        let byte = |n| u32::try_from(n).expect("source length checked");
        let (at, end) = (byte(at), byte(at + ch.len_utf8()));
        return Err(Lexer::error(
            Span::new(file, at, end),
            format!(
                "bidirectional control character U+{:04X} ({name}) is not allowed in ral source: \
                 it can make the text read differently from how it runs; \
                 to put it in a string, write `\\u{{{:X}}}`",
                ch as u32, ch as u32
            ),
        ));
    }
    let mut lexer = Lexer::new(source, file, rules, eof);
    let mut tokens = Vec::new();
    loop {
        let lexeme = lexer.next_token()?;
        let is_eof = lexeme.token == Token::Eof;
        tokens.push(lexeme);
        if is_eof {
            break;
        }
    }
    Ok((tokens, lexer.unclosed_string))
}

#[derive(Default)]
enum LiteralRun {
    #[default]
    Empty,
    Slice {
        start: u32,
        end: u32,
    },
    Owned {
        start: u32,
        text: String,
    },
}

impl LiteralRun {
    fn push(&mut self, at: u32, next: u32, ch: char) {
        match self {
            Self::Empty => {
                *self = Self::Slice {
                    start: at,
                    end: next,
                }
            }
            Self::Slice { end, .. } => *end = next,
            Self::Owned { start, text } => Self::push_owned(start, text, at, ch),
        }
    }

    fn escape(&mut self, source: &str, at: u32, ch: Option<char>) {
        let (mut start, mut text) = match std::mem::take(self) {
            Self::Empty => (at, String::new()),
            Self::Slice { start, end } => {
                let prefix = &source[start as usize..end as usize];
                let mut text = String::with_capacity(prefix.len() + ch.map_or(0, char::len_utf8));
                text.push_str(prefix);
                (start, text)
            }
            Self::Owned { start, text } => (start, text),
        };
        if let Some(ch) = ch {
            Self::push_owned(&mut start, &mut text, at, ch);
        }
        *self = Self::Owned { start, text };
    }

    fn push_owned(start: &mut u32, text: &mut String, at: u32, ch: char) {
        // A leading line continuation emits nothing and does not start the span.
        if text.is_empty() {
            *start = at;
        }
        text.push(ch);
    }

    fn take<'s>(&mut self, source: &'s str, at: Span) -> Option<Spanned<StringPart<'s>>> {
        let (start, text) = match std::mem::take(self) {
            Self::Slice { start, end } => {
                (start, Cow::Borrowed(&source[start as usize..end as usize]))
            }
            Self::Owned { start, text } if !text.is_empty() => (start, Cow::Owned(text)),
            Self::Empty | Self::Owned { .. } => return None,
        };
        Some(Spanned::new(
            Span::new(at.file, start, at.start),
            StringPart::Literal(text),
        ))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EofPolicy {
    RequireClosed,
    AllowOpen,
}

struct Lexer<'a> {
    source: &'a str,
    /// Always a UTF-8 boundary within `source`.
    pos: usize,
    file: FileId,
    eof: EofPolicy,
    unclosed_string: Option<Span>,
    /// What makes a bare word a path ([`Word::Path`], [`Word::Abbrev`]).
    rules: PathRules,
    /// Open delimiters, innermost last.  The innermost decides newline
    /// suppression, and every entry keeps its opener's span so a delimiter
    /// still open at EOF can be reported where it began.
    delim_stack: Vec<OpenDelim>,
    /// Where the last token that [`ends_unit`] ended.
    unit_end: Option<usize>,
}

/// Which paired delimiter is open, and so which lexical mode holds: a `{…}`
/// block, whose newlines separate statements; a `[…]` list/map, whose
/// newlines are whitespace and whose commas punctuate; or a `$[…]`
/// expression, which is a bracket whose operators are words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DelimKind {
    Brace,
    Bracket,
    Expr,
}

impl DelimKind {
    fn chars(self) -> (char, char) {
        match self {
            Self::Brace => ('{', '}'),
            Self::Bracket | Self::Expr => ('[', ']'),
        }
    }

    fn tokens(self) -> (Token<'static>, Token<'static>) {
        match self {
            Self::Brace => (Token::LBrace, Token::RBrace),
            Self::Bracket | Self::Expr => (Token::LBracket, Token::RBracket),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct OpenDelim {
    kind: DelimKind,
    opened: Span,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a str, file: FileId, rules: PathRules, eof: EofPolicy) -> Self {
        Self {
            source,
            pos: 0,
            file,
            eof,
            unclosed_string: None,
            rules,
            delim_stack: Vec::new(),
            unit_end: None,
        }
    }

    /// Byte offset of the next char, i.e. one past the last consumed.
    fn byte_pos(&self) -> u32 {
        u32::try_from(self.pos).expect("source length checked")
    }

    /// Zero-width span at the cursor; [`Self::finish`] stretches it over the
    /// token once that has been consumed.
    fn span(&self) -> Span {
        Span::point(self.file, self.byte_pos())
    }

    /// Extend `start` so its byte range covers up to the current position.
    fn finish(&self, start: Span) -> Span {
        Span::new(start.file, start.start, self.byte_pos())
    }

    fn error(span: Span, message: impl Into<String>) -> LexError {
        Self::typed_error(span, LexErrorKind::Other(message.into()))
    }

    fn typed_error(span: Span, kind: LexErrorKind) -> LexError {
        LexError { kind, span }
    }

    /// `span` must be the opening delimiter — it becomes the anchor.
    fn err_unterminated_string(
        span: Span,
        form: StringForm,
        inner: Option<Box<LexErrorKind>>,
    ) -> LexError {
        Self::typed_error(
            span,
            LexErrorKind::UnterminatedString {
                form,
                opened: span,
                inner,
            },
        )
    }

    /// A still-open inner form becomes the outer string's failure: both are
    /// open, and the string is the mistake.  Definite faults — a bad escape,
    /// a missing identifier — pass through, keeping their precise spot.
    fn rewrap_inner_into_string(outer_span: Span, form: StringForm, inner: LexError) -> LexError {
        if inner.kind.is_incomplete() {
            Self::err_unterminated_string(outer_span, form, Some(Box::new(inner.kind)))
        } else {
            inner
        }
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    /// Only fixed-width lookahead; runs scan `rest()` directly.
    fn peek_n(&self, offset: usize) -> Option<char> {
        self.rest().chars().nth(offset)
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn eat(&mut self, ch: char) -> bool {
        if self.peek() != Some(ch) {
            return false;
        }
        self.bump();
        true
    }

    /// Consume one char; the span covers exactly it.
    fn bump_spanned(&mut self) -> Span {
        let start = self.span();
        self.bump();
        self.finish(start)
    }

    fn take_while(&mut self, mut pred: impl FnMut(char) -> bool) -> &'a str {
        let start = self.pos;
        self.pos += self
            .rest()
            .find(|ch| !pred(ch))
            .unwrap_or_else(|| self.rest().len());
        &self.source[start..self.pos]
    }

    fn innermost(&self) -> Option<DelimKind> {
        self.delim_stack.last().map(|d| d.kind)
    }

    /// Inside `[…]` or `$[…]`, newlines are whitespace and commas punctuate.
    fn suppress_newline(&self) -> bool {
        // The innermost delimiter decides: a block within a list still uses
        // newline separators.
        matches!(self.innermost(), Some(DelimKind::Bracket | DelimKind::Expr))
    }

    /// Inside `$[…]`, where the operators are tokens of their own.
    fn in_expr(&self) -> bool {
        self.innermost() == Some(DelimKind::Expr)
    }

    /// Whitespace and `#` comments, up to but not including a significant
    /// newline.
    fn skip_inline_whitespace(&mut self) {
        while let Some(ch) = self.peek() {
            match ch {
                _ if is_inline_blank(ch) => {
                    self.bump();
                }
                '\n' if self.suppress_newline() => {
                    self.bump();
                }
                '#' if self.opens_comment() => {
                    while self.peek().is_some_and(|ch| ch != '\n') {
                        self.bump();
                    }
                }
                _ => break,
            }
        }
    }

    /// The words rule, for comments: a `#` where a unit ends would hide the
    /// rest of a word, as in `$url#frag`, so `next_token` refuses it.
    fn opens_comment(&self) -> bool {
        !self.hash_opens_quoted() && self.unit_end != Some(self.pos)
    }

    fn eof_or_unterminated(&self) -> Result<Token<'a>, LexError> {
        if self.eof == EofPolicy::RequireClosed
            && let Some(open) = self.delim_stack.last().copied()
        {
            let (o, c) = open.kind.chars();
            return Err(Self::typed_error(
                open.opened,
                LexErrorKind::UnterminatedBalanced {
                    open: o,
                    close: c,
                    opened: open.opened,
                },
            ));
        }
        Ok(Token::Eof)
    }

    fn next_token(&mut self) -> Result<Lexeme<'a>, LexError> {
        self.skip_inline_whitespace();

        let span = self.span();
        let token = match self.peek() {
            None => self.eof_or_unterminated()?,
            Some(_)
                if self.in_expr()
                    && let Some((op, width)) = operator_prefix(self.rest()) =>
            {
                self.pos += width;
                Token::Op(op)
            }
            Some('=') if self.in_expr() => {
                return Err(Self::error(
                    self.bump_spanned(),
                    "`=` is not an operator in `$[…]`: did you mean `==`?",
                ));
            }
            Some('#') if self.hash_opens_quoted() => {
                let level = self.count_hash_run();
                self.pos += level;
                self.scan_quoted(span, level)?
            }
            Some('#') => {
                return Err(Self::error(
                    self.bump_spanned(),
                    "this `#` touches the word before it, so it starts no comment: a \
                     comment needs a space before its `#`, and a `#` in text is quoted \
                     with the rest of it, as in `\"$url#top\"`",
                ));
            }
            Some('\n' | ';') => self.scan_separator(),
            Some('{') => self.open_delim(Token::LBrace, DelimKind::Brace),
            Some('}') => self.close_delim(Token::RBrace)?,
            Some('[') => self.open_delim(Token::LBracket, DelimKind::Bracket),
            Some(']') => self.close_delim(Token::RBracket)?,
            Some('(') => self.bump_simple(Token::LParen),
            Some(')') => self.bump_simple(Token::RParen),
            Some('|') if self.rest().starts_with("|&") => {
                self.pos += 2;
                return Err(Self::error(
                    self.finish(span),
                    "`|&` is bash's: to pipe standard error along with standard output, \
                     write `cmd 2>&1 | next`",
                ));
            }
            Some('|') => self.bump_simple(Token::Pipe),
            Some('&') => {
                self.bump();
                let message = if self.eat('>') {
                    "`&>` is bash's: to send standard output and standard error to one \
                     file, write `> file 2>&1`"
                } else if self.eat('&') {
                    "ral has no `&&`: a newline or `;` sequences commands, and an \
                     uncaught failure already stops the script. Inside `$[…]`, \
                     `&&` is the Boolean connective"
                } else if self.in_expr() {
                    "`&` is not an operator: the Boolean connective is `&&`"
                } else {
                    "`&` does not background a command in ral: wrap it in \
                     `spawn { … }`, which returns a handle you `await`"
                };
                return Err(Self::error(self.finish(span), message));
            }
            Some(',') if self.suppress_newline() => self.bump_simple(Token::Comma),
            Some('$') => {
                self.bump();
                self.scan_dollar()?.ok_or_else(|| {
                    Self::error(
                        self.finish(span),
                        "expected a name after `$`: write `$name`, `$(name)`, or `$[…]`",
                    )
                })?
            }
            Some('^') => self.bump_simple(Token::Caret),
            Some('!') => self.bump_simple(Token::Bang),
            Some('?') => self.bump_simple(Token::Question),
            Some('\'') => self.scan_quoted(span, 0)?,
            Some('"') => self.scan_double_quoted(span)?,
            Some('>' | '<') => self.scan_redirect(span)?,
            Some(ch) if !self.in_expr() && ch.is_ascii_digit() && self.is_fd_redirect_start() => {
                self.scan_redirect(span)?
            }
            Some('.') if self.rest().starts_with("...") => {
                self.pos += 3;
                Token::Spread
            }
            Some('`') => {
                self.bump();
                let label = self.scan_ident();
                if label.is_empty() {
                    return Err(Self::error(
                        self.finish(span),
                        "expected a tag label after the backtick, as in `` `ok ``: \
                         a backtick never runs a command here; write `!{cmd}` for that",
                    ));
                }
                Token::Tag(label)
            }
            Some(_)
                if self.in_expr()
                    && let Some((len, _)) = numeral::prefix(self.rest()) =>
            {
                self.scan_numeral_word(len)
            }
            Some(ch) if continues_bare_word(ch) => self.scan_bare_word()?,
            Some(ch) => {
                let cp = u32::from(ch);
                let message = if ch.is_whitespace() {
                    format!(
                        "the space character U+{cp:04X} cannot appear bare in ral source: \
                         it looks like a space but would join the words around it; \
                         write a plain space, or put it inside quotes"
                    )
                } else {
                    format!(
                        "control character U+{cp:04X} cannot appear bare in ral source: \
                         inside a double-quoted string it is written `\\u{{{cp:X}}}`"
                    )
                };
                return Err(Self::error(self.bump_spanned(), message));
            }
        };
        self.unit_end = ends_unit(&token).then_some(self.pos);
        Ok(Lexeme {
            token,
            span: self.finish(span),
        })
    }

    fn bump_simple(&mut self, token: Token<'a>) -> Token<'a> {
        self.bump();
        token
    }

    /// The unscanned source.
    fn rest(&self) -> &'a str {
        &self.source[self.pos..]
    }

    /// In `$[…]` `+` and `-` are operators, so the word is the numeral prefix
    /// plus any bare text glued to it; the parser rejoins a numeral's sign.
    fn scan_numeral_word(&mut self, len: usize) -> Token<'a> {
        let start = self.pos;
        self.pos += len;
        self.scan_bare_fragment();
        Token::Word(Word::Plain(&self.source[start..self.pos]))
    }

    fn open_delim(&mut self, token: Token<'a>, kind: DelimKind) -> Token<'a> {
        let opened = self.bump_spanned();
        self.delim_stack.push(OpenDelim { kind, opened });
        token
    }

    /// Emit the closing token under the cursor, popping the innermost opener
    /// it closes.  A closer that closes something else is an error; one at
    /// depth 0 is a token, which the parser reports as unmatched.
    fn close_delim(&mut self, token: Token<'a>) -> Result<Token<'a>, LexError> {
        let start = self.span();
        let close = self.bump().expect("caller peeked a closer");
        let span = self.finish(start);
        match self.delim_stack.last().copied() {
            Some(open) if open.kind.chars().1 == close => {
                self.delim_stack.pop();
            }
            Some(open) => {
                let kind = LexErrorKind::Mismatched {
                    open: open.kind.chars().0,
                    opened: open.opened,
                    close,
                };
                return Err(Self::typed_error(span, kind));
            }
            None => {}
        }
        Ok(token)
    }

    /// Merge a maximal run of newlines, semicolons, whitespace, and comments
    /// into one separator token: [`Token::Semi`] if the run contains a `;`,
    /// soft [`Token::Newline`] otherwise.
    fn scan_separator(&mut self) -> Token<'a> {
        let mut hard = self.peek() == Some(';');
        self.bump();
        loop {
            self.skip_inline_whitespace();
            match self.peek() {
                Some(';') => {
                    hard = true;
                    self.bump();
                }
                Some('\n') => {
                    self.bump();
                }
                _ => break,
            }
        }
        if hard { Token::Semi } else { Token::Newline }
    }

    /// Does the `:` under `peek()` break the bare word?  Only when whitespace,
    /// `,`, a closer (`]`, `}`, `)`), or end of input follows: `host: val`,
    /// `[a:]` and `{a:}` split, `host:5432` does not.
    fn colon_splits_here(&self) -> bool {
        self.peek_n(1)
            .is_none_or(|next| is_blank(next) || matches!(next, ']' | '}' | ')' | ','))
    }

    fn scan_bare_word(&mut self) -> Result<Token<'a>, LexError> {
        if self.peek() == Some(':') && self.colon_splits_here() {
            return Ok(self.bump_simple(Token::Colon));
        }
        let start = self.span();
        let word = self.scan_bare_fragment();
        if word == "\\" && self.line_ends_here() {
            return Err(Self::error(self.finish(start), NO_LINE_CONTINUATION));
        }
        Ok(Token::Word(
            if let Some(abbrev) = Abbrev::parse_for(word, self.rules) {
                Word::Abbrev(abbrev)
            } else if names_a_path_for(word, self.rules) {
                Word::Path(word)
            } else {
                Word::Plain(word)
            },
        ))
    }

    /// Nothing but spaces and tabs before the end of the line.
    fn line_ends_here(&self) -> bool {
        self.rest()
            .trim_start_matches(is_inline_blank)
            .chars()
            .next()
            .is_none_or(|ch| ch == '\n')
    }

    fn scan_bare_fragment(&mut self) -> &'a str {
        let start = self.pos;
        while let Some(ch) = self.peek() {
            if !continues_bare_word(ch) {
                break;
            }

            // In bracket mode a comma ends the word.
            if ch == ',' && self.suppress_newline() {
                break;
            }

            // `&` and `=` end a word here, being refused alone.
            if self.in_expr() && (operator_prefix(self.rest()).is_some() || matches!(ch, '&' | '='))
            {
                break;
            }

            if ch == ':' && self.colon_splits_here() {
                break;
            }

            self.bump();
        }
        &self.source[start..self.pos]
    }

    /// Length of the `#` run at the cursor, consuming nothing.
    fn count_hash_run(&self) -> usize {
        self.rest().bytes().take_while(|&b| b == b'#').count()
    }

    /// A `#` run followed by `'` opens a raw string; other `#` runs open comments.
    fn hash_opens_quoted(&self) -> bool {
        self.rest().as_bytes().get(self.count_hash_run()) == Some(&b'\'')
    }

    fn unclosed_string(&mut self, opened: Span, form: StringForm) -> Result<(), LexError> {
        match self.eof {
            EofPolicy::RequireClosed => Err(Self::err_unterminated_string(opened, form, None)),
            EofPolicy::AllowOpen => {
                self.unclosed_string = Some(self.finish(opened));
                Ok(())
            }
        }
    }

    /// Hashes are consumed, the opening quote is not. A closer takes precedence.
    fn scan_quoted(&mut self, span: Span, level: usize) -> Result<Token<'a>, LexError> {
        self.bump();
        let opened = self.finish(span);
        let start = self.pos;
        let end = loop {
            match self.peek() {
                None => {
                    self.unclosed_string(opened, StringForm::SingleQuoted(level))?;
                    break self.pos;
                }
                Some('\'') => {
                    let hashes = self.rest()[1..]
                        .bytes()
                        .take(level)
                        .take_while(|&b| b == b'#')
                        .count();
                    if hashes == level {
                        let end = self.pos;
                        self.pos += 1 + level;
                        break end;
                    }
                    let preceding = self.source[start..self.pos]
                        .bytes()
                        .rev()
                        .take(level)
                        .take_while(|&b| b == b'#')
                        .count();
                    if preceding == level {
                        let width = u32::try_from(level).expect("source length checked");
                        let quote = self.byte_pos();
                        return Err(Self::typed_error(
                            Span::new(span.file, quote - width, quote + 1),
                            LexErrorKind::OpenerInRaw { level, opened },
                        ));
                    }
                    self.bump();
                }
                Some(_) => {
                    self.bump();
                }
            }
        };
        Ok(Token::SingleQuoted(&self.source[start..end]))
    }

    fn scan_double_quoted(&mut self, span: Span) -> Result<Token<'a>, LexError> {
        self.bump();
        let opened = self.finish(span);
        let mut parts = Vec::new();
        let mut run = LiteralRun::default();
        let form = StringForm::DoubleQuoted;

        loop {
            // Where whatever this iteration produces begins — a part, or a
            // literal run — read before any bumping.
            let cursor = self.span();
            match self.peek() {
                None => {
                    self.unclosed_string(opened, form)?;
                    parts.extend(run.take(self.source, cursor));
                    break;
                }
                Some('"') => {
                    parts.extend(run.take(self.source, cursor));
                    self.bump();
                    break;
                }
                Some('\\') => {
                    let escape = self.bump_spanned();
                    let ch = self.scan_double_quoted_escape(escape)?;
                    run.escape(self.source, cursor.start, ch);
                }
                Some(sigil @ ('$' | '!')) => {
                    let splice = self
                        .scan_splice()
                        .map_err(|inner| Self::rewrap_inner_into_string(opened, form, inner))?;
                    if let Some(tokens) = splice {
                        parts.extend(run.take(self.source, cursor));
                        parts.push(Spanned::new(
                            self.finish(cursor),
                            StringPart::Splice(tokens),
                        ));
                    } else {
                        // A sigil that opens nothing is text: `"$ 5"`, `"hi!"`.
                        run.push(cursor.start, self.byte_pos(), sigil);
                    }
                }
                Some(_)
                    if cursor.start == opened.end
                        && let Some((len, abbrev)) = self.quoted_abbrev() =>
                {
                    self.pos += len;
                    let span = self.finish(cursor);
                    let token = Token::Word(Word::Abbrev(abbrev));
                    parts.push(Spanned::new(
                        span,
                        StringPart::Splice(vec![Lexeme { token, span }]),
                    ));
                }
                Some(ch) => {
                    self.bump();
                    run.push(cursor.start, self.byte_pos(), ch);
                }
            }
        }

        Ok(Token::DoubleQuoted(parts))
    }

    /// The abbreviation `"…"` reads at its head: one before a `/` or the
    /// closing quote.
    fn quoted_abbrev(&self) -> Option<(usize, Abbrev)> {
        let rest = self.rest();
        let end = rest.find(['/', '"'])?;
        let abbrev = Abbrev::parse_for(&rest[..end], self.rules)?;
        abbrev.suffix.is_none().then_some((end, abbrev))
    }

    /// Decode after `\`; a line continuation contributes no character.
    fn scan_double_quoted_escape(&mut self, escape: Span) -> Result<Option<char>, LexError> {
        let ch = match self.bump() {
            Some('n') => '\n',
            Some('r') => '\r',
            Some('t') => '\t',
            Some('0') => '\0',
            Some('e') => '\x1b',
            Some(ch @ ('\\' | '"' | '$' | '!' | '~')) => ch,
            // At the end of input the caller's loop reports the string open.
            Some('\n') | None => return Ok(None),
            Some('\r') => {
                self.eat('\n');
                return Ok(None);
            }
            Some('x') => {
                let digits = self.take_hex(2);
                if digits.len() != 2 {
                    return Err(Self::error(
                        self.finish(escape),
                        "\\x escape needs two hex digits",
                    ));
                }
                let byte = u8::from_str_radix(digits, 16).expect("two hex digits");
                if !byte.is_ascii() {
                    return Err(Self::error(
                        self.finish(escape),
                        "\\xNN is limited to \\x00 through \\x7F; write non-ASCII characters \
                         directly or as \\u{…}",
                    ));
                }
                char::from(byte)
            }
            Some('u') => {
                if !self.eat('{') {
                    return Err(Self::error(
                        self.finish(escape),
                        "\\u escape is written \\u{…}",
                    ));
                }
                let digits = self.take_hex(6);
                if digits.is_empty() || !self.eat('}') {
                    return Err(Self::error(
                        self.finish(escape),
                        "\\u{…} takes one to six hex digits",
                    ));
                }
                let cp = u32::from_str_radix(digits, 16).expect("one to six hex digits");
                char::from_u32(cp).ok_or_else(|| {
                    Self::error(
                        self.finish(escape),
                        format!("\\u{{{digits}}} is not a Unicode scalar"),
                    )
                })?
            }
            Some('\'') => {
                return Err(Self::error(
                    self.finish(escape),
                    "`'` needs no escape inside a double-quoted string: write it directly",
                ));
            }
            Some(ch) => {
                return Err(Self::error(
                    self.finish(escape),
                    format!("unknown escape `\\{ch}` in double-quoted string"),
                ));
            }
        };
        Ok(Some(ch))
    }

    fn take_hex(&mut self, max: usize) -> &'a str {
        let start = self.pos;
        self.pos += self
            .rest()
            .bytes()
            .take(max)
            .take_while(u8::is_ascii_hexdigit)
            .count();
        &self.source[start..self.pos]
    }

    /// A splice inside `"…"`, at its `$` or `!`: the tokens of `$name`,
    /// `$(name)`, `$[…]`, `!{…}` or `!$name`.  `None` when the sigil opens
    /// nothing and is text.
    ///
    /// `$(name)` marks the end of a name, so the `[` after it is string
    /// text; every other splice continues into adjacent `[key]` groups.
    fn scan_splice(&mut self) -> Result<Option<Vec<Lexeme<'a>>>, LexError> {
        let start = self.span();
        let mut tokens = Vec::new();
        if self.peek() == Some('!') {
            self.bump();
            match self.peek() {
                Some('{') => {
                    tokens.push(Lexeme {
                        token: Token::Bang,
                        span: self.finish(start),
                    });
                    self.scan_splice_group(DelimKind::Brace, &mut tokens)?;
                }
                // `{` is kept so the `${…}` diagnostic still fires.
                Some('$')
                    if self
                        .peek_n(1)
                        .is_some_and(|c| is_ident_start(c) || matches!(c, '(' | '[' | '{')) =>
                {
                    tokens.push(Lexeme {
                        token: Token::Bang,
                        span: self.finish(start),
                    });
                    let dollar = self.span();
                    self.bump();
                    let token = self.scan_dollar()?.expect("guard saw a `$` form");
                    tokens.push(Lexeme {
                        token,
                        span: self.finish(dollar),
                    });
                }
                _ => return Ok(None),
            }
        } else {
            self.bump();
            match self.scan_dollar()? {
                Some(token) => tokens.push(Lexeme {
                    token,
                    span: self.finish(start),
                }),
                None => return Ok(None),
            }
        }
        let delimited = matches!(
            tokens.last(),
            Some(Lexeme {
                token: Token::Variable {
                    delimited: true,
                    ..
                },
                ..
            })
        );
        while !delimited && self.peek() == Some('[') {
            self.scan_splice_group(DelimKind::Bracket, &mut tokens)?;
        }
        Ok(Some(tokens))
    }

    fn scan_splice_group(
        &mut self,
        kind: DelimKind,
        tokens: &mut Vec<Lexeme<'a>>,
    ) -> Result<(), LexError> {
        let open = self.bump_spanned();
        let (body, close) = self.scan_token_group(open, kind)?;
        let (left, right) = kind.tokens();
        tokens.push(Lexeme {
            token: left,
            span: open,
        });
        tokens.extend(body);
        if let Some(span) = close {
            tokens.push(Lexeme { token: right, span });
        }
        Ok(())
    }

    /// The token after a `$` the caller consumed: `$name`, `$(name)`, or
    /// `$[…]`; `None` for a bare `$`.  A name never ends with `-`, so
    /// `$os-$arch` is two derefs around a `-`.
    /// A following `[key]` is not this token's business: outside a string it
    /// lexes as an ordinary bracket group and the parser reads the adjacency.
    fn scan_dollar(&mut self) -> Result<Option<Token<'a>>, LexError> {
        let dollar = Span::new(self.file, self.byte_pos() - 1, self.byte_pos());
        match self.peek() {
            Some(ch) if is_ident_start(ch) => Ok(Some(Token::Variable {
                name: self.scan_ident(),
                delimited: false,
            })),
            Some('{') => Err(Self::error(
                dollar,
                "`${…}` is bash: write `$name`, `$(name)` to mark where a name ends, \
                 or `!{…}` to run a command",
            )),
            Some(ch) if let Some(meaning) = bash_parameter(ch) => {
                self.bump();
                Err(Self::error(
                    self.finish(dollar),
                    format!(
                        "`${ch}` is bash's {meaning}; the text `${ch}` is written \
                         `'${ch}'`, or `\\${ch}` inside double quotes"
                    ),
                ))
            }
            Some('(') => {
                self.bump();
                let opened = self.finish(dollar);
                if self.peek() == Some('(') {
                    self.bump();
                    return Err(Self::error(
                        self.finish(dollar),
                        "`$((…))` is bash arithmetic: ral's is `$[…]`, as in `$[$n + 1]`",
                    ));
                }
                let body = self.pos;
                let name = self.scan_ident();
                // `$(123)` is a mistake; `$(` at EOF is merely unfinished,
                // and only that one may be re-anchored as still-open by an
                // enclosing double-quoted string.
                if self.peek().is_none() {
                    return Err(Self::typed_error(
                        opened,
                        LexErrorKind::UnclosedDeref { opened },
                    ));
                }
                if name.is_empty() {
                    return Err(Self::error(
                        self.finish(dollar),
                        "expected a name after `$(`, as in `$(name)`",
                    ));
                }
                match self.peek() {
                    Some(')') => {}
                    Some(' ' | '\t') => {
                        return Err(Self::error(
                            self.finish(dollar),
                            format!(
                                "`$(…)` holds one name, `$(name)`; to run a command and use \
                                 its output, write `!{{{}}}`",
                                self.command_text(body)
                            ),
                        ));
                    }
                    _ => {
                        return Err(Self::error(
                            self.finish(dollar),
                            format!(
                                "expected `)` after `$({name}`: a name holds only letters, \
                                 digits, `_` and `-`, and does not end with `-`"
                            ),
                        ));
                    }
                }
                self.bump();
                Ok(Some(Token::Variable {
                    name,
                    delimited: true,
                }))
            }
            Some('[') => {
                let open = self.bump_spanned();
                let (body, _) = self.scan_token_group(open, DelimKind::Expr)?;
                Ok(Some(Token::Expr(body)))
            }
            _ => Ok(None),
        }
    }

    /// The mistaken command, bounded for its diagnostic.
    fn command_text(&self, from: usize) -> String {
        const CAP: usize = 40;
        let line = self.source[from..]
            .split([')', '\n'])
            .next()
            .unwrap_or("")
            .trim_end();
        match line.char_indices().nth(CAP) {
            Some((end, _)) => format!("{}…", &line[..end]),
            None => line.to_owned(),
        }
    }

    /// A name; a trailing `-` run goes back to the stream as literal text.
    fn scan_ident(&mut self) -> &'a str {
        if !self.peek().is_some_and(is_ident_start) {
            return "";
        }
        let name = self.take_while(is_ident_cont);
        let trimmed = name.trim_end_matches('-');
        self.pos -= name.len() - trimmed.len();
        trimmed
    }

    /// The opener is consumed. An editor group may end at EOF without a closer.
    fn scan_token_group(
        &mut self,
        opener: Span,
        kind: DelimKind,
    ) -> Result<(Vec<Lexeme<'a>>, Option<Span>), LexError> {
        // Recursive lexing goes through this delimiter check before descending.
        if self.delim_stack.len() >= crate::syntax::NESTING_DEPTH_LIMIT {
            return Err(Self::error(
                opener,
                crate::syntax::nesting_too_deep_message(),
            ));
        }
        self.delim_stack.push(OpenDelim {
            kind,
            opened: opener,
        });
        let entry_depth = self.delim_stack.len();
        let mut tokens = Vec::new();

        loop {
            let lexeme = self.next_token()?;
            // Only our matching closer can pop below the entry depth.
            if self.delim_stack.len() < entry_depth {
                return Ok((tokens, Some(lexeme.span)));
            }
            if lexeme.token == Token::Eof {
                self.delim_stack.truncate(entry_depth - 1);
                return Ok((tokens, None));
            }
            tokens.push(lexeme);
        }
    }

    fn is_fd_redirect_start(&self) -> bool {
        let n = self.rest().bytes().take_while(u8::is_ascii_digit).count();
        matches!(self.rest().as_bytes().get(n), Some(b'>' | b'<'))
    }

    /// A whole redirect spelling, digit prefix included, looked up in
    /// [`REDIRECTS`]; one outside it is refused.
    fn scan_redirect(&mut self, span: Span) -> Result<Token<'a>, LexError> {
        let start = self.pos;
        self.take_while(|ch| ch.is_ascii_digit());
        if self.eat('<') {
            if self.eat('<') {
                self.refuse_bash_here_string(span)?;
            }
        } else {
            self.bump();
            match self.peek() {
                Some('>') => {
                    self.bump();
                }
                // `>~` is the stream-write operator only when the `~` stands alone:
                // a bare char after it makes a word, so `>~/path` writes to `~/path`.
                Some('~') if !self.peek_n(1).is_some_and(continues_bare_word) => {
                    self.bump();
                }
                Some('&') => {
                    self.bump();
                    if self.take_while(|ch| ch.is_ascii_digit()).is_empty() {
                        return Err(Self::error(
                            self.finish(span),
                            "`>&` joins one stream to another, and ral's only such join is \
                             `2>&1`: to send standard output and standard error to one file, \
                             write `> file 2>&1`",
                        ));
                    }
                }
                _ => {}
            }
        }
        let spelling = &self.source[start..self.pos];
        REDIRECTS
            .iter()
            .find_map(|(accepted, token)| (*accepted == spelling).then(|| token.clone()))
            .ok_or_else(|| Self::error(self.finish(span), Self::redirect_refusal(spelling)))
    }

    /// After `<<`: the bash forms that look like here-strings.
    fn refuse_bash_here_string(&mut self, span: Span) -> Result<(), LexError> {
        if self.eat('<') {
            return Err(Self::error(
                self.finish(span),
                "`<<<` is bash's here-string operator: ral's `<<` already \
                 feeds a string to stdin, so drop one `<`",
            ));
        }
        // A payload glued to `<<` is the bash heredoc reflex; a genuine
        // here-string takes a space.  Rejecting it stops the quoted
        // delimiter becoming stdin while the body lines run as commands.
        if self.peek().is_some_and(|ch| !is_blank(ch)) {
            return Err(Self::error(
                self.finish(span),
                format!(
                    "`<<` takes a space before its payload: {}",
                    crate::syntax::NO_HEREDOCS
                ),
            ));
        }
        Ok(())
    }

    fn redirect_refusal(spelling: &str) -> String {
        // Recognise both spellings of an attempt to send stdout to stderr.
        if matches!(spelling, ">&2" | "1>&2") {
            return "ral has no `1>&2`: to write a diagnostic, use \
                    `warn \"…\"`, which puts one line on standard error. \
                    Did you mean `2>&1`, folding a command's standard error \
                    into its standard output?"
                .into();
        }
        if spelling == "2>~" {
            return "standard error is always streamed: write `2>`".into();
        }
        let spellings = REDIRECTS.map(|(spelling, _)| format!("`{spelling}`"));
        let (last, init) = spellings.split_last().expect("REDIRECTS is not empty");
        format!(
            "`{spelling}` is not one of ral's redirects, which are {} and {last}: ral has \
             no numbered descriptors, and a number meant as an argument takes a space \
             before the redirect, as in `echo 1 > file`",
            init.join(", ")
        )
    }
}

/// The tokens a word could be glued to, after which nothing may begin.
fn ends_unit(token: &Token<'_>) -> bool {
    matches!(
        token,
        Token::Word(_)
            | Token::SingleQuoted(_)
            | Token::DoubleQuoted(_)
            | Token::Variable { .. }
            | Token::Expr(_)
            | Token::Tag(_)
            | Token::RBrace
            | Token::RBracket
            | Token::RParen
            | Token::StderrToStdout
    )
}

/// What bash means by `$ch`, where ral has a spelling of its own; refused
/// in a string as out of one, so a bash reflex is never silently text.
fn bash_parameter(ch: char) -> Option<String> {
    Some(match ch {
        '0' => "script name: ral binds a script's path to `$SCRIPT`".into(),
        '1'..='9' => format!(
            "positional parameter: ral's arguments are the list `args`, so this one \
             is `!{{args}}[{}]`",
            u32::from(ch) - u32::from('1')
        ),
        '@' | '*' => "argument list: ral's is `args`, spread into a command as `...!{args}`".into(),
        '#' => "argument count: ral's is `length !{args}`".into(),
        '?' => "exit status: ral has none, since a failing command raises; recover \
                with `try`, or fall back with `?`"
            .into(),
        _ => return None,
    })
}

const NO_LINE_CONTINUATION: &str = "ral has no line continuation: this `\\` would be passed \
     as an argument, and the next line run as a command of its own. Keep the command on one \
     line, or bind its arguments to a list, which may span lines, and spread it: `cmd ...$args`. \
     A pipeline continues after a trailing `|`; a lone backslash argument is quoted: `'\\'`";

#[cfg(test)]
mod tests {
    use super::*;

    /// `token` as it is written, words and strings marked by their kind.
    fn shown(token: &Token<'_>) -> String {
        match token {
            Token::Word(Word::Plain(s)) => (*s).into(),
            Token::Word(Word::Path(s)) => format!("path:{s}"),
            Token::Word(Word::Abbrev(path)) => format!("home:{}", path.to_literal()),
            Token::SingleQuoted(s) => format!("raw:{s:?}"),
            Token::DoubleQuoted(parts) => {
                let parts = parts.iter().map(|part| match &part.item {
                    StringPart::Literal(s) => format!("{s:?}"),
                    StringPart::Splice(tokens) => format!("<{}>", stream(tokens)),
                });
                format!("str({})", parts.collect::<Vec<_>>().join(" "))
            }
            Token::Expr(body) => format!("$[{}]", stream(body)),
            Token::Op(op) => format!("op:{op}"),
            Token::Newline => "newline".into(),
            other => other.to_string().trim_matches('`').into(),
        }
    }

    fn stream(tokens: &[Lexeme<'_>]) -> String {
        let shown: Vec<_> = tokens.iter().map(|l| shown(&l.token)).collect();
        shown.join(" ")
    }

    fn lexed(source: &str, rules: PathRules) -> String {
        let mut tokens = lex_for(source, FileId::DUMMY, rules)
            .unwrap_or_else(|e| panic!("{source:?} must lex, got: {}", e.message()));
        assert_eq!(
            tokens.pop().map(|l| l.token),
            Some(Token::Eof),
            "{source:?}"
        );
        stream(&tokens)
    }

    /// Assert that each source lexes to the tokens beside it.
    #[track_caller]
    fn lexes(cases: &[(&str, &str)]) {
        for (source, want) in cases {
            assert_eq!(lexed(source, PathRules::HOST), *want, "{source:?}");
        }
    }

    /// Assert that each source is refused, at the text and in the words beside it.
    #[track_caller]
    fn refuses(cases: &[(&str, &str, &str)]) {
        for (source, at, says) in cases {
            let Err(err) = lex(source) else {
                panic!("{source:?} must be refused");
            };
            assert_eq!(&source[err.span.range()], *at, "{source:?}");
            assert!(
                err.message().contains(says),
                "{source:?}: {}",
                err.message()
            );
        }
    }

    // ── Words and separators ─────────────────────────────────────────────

    #[test]
    fn words_end_at_shell_metacharacters_only() {
        lexes(&[
            ("echo a\r\necho b", "echo a newline echo b"),
            ("echo a ;\n echo b", "echo a ; echo b"),
            ("echo a\n; echo b", "echo a ; echo b"),
            ("echo a;;echo b", "echo a ; echo b"),
            ("[a,\nb,\nc]", "[ a , b , c ]"),
            ("echo a,b,c", "echo a,b,c"),
            ("curl http://h:80/f#top", "curl path:http://h:80/f#top"),
            ("curl h/?a=1&b=2 a&&b", "curl path:h/?a=1&b=2 a&&b"),
            ("x = 5 -DFOO=bar 1+1", "x = 5 -DFOO=bar 1+1"),
            ("foo^bar", "foo ^ bar"),
            ("echo a >= b", "echo a > = b"),
            // A closer at depth 0 is the parser's to refuse.
            ("{ } ]", "{ } ]"),
            // `:` splits off before a closer, and nowhere inside a word.
            ("[a:] { a:} (a:)", "[ a : ] { a : } ( a : )"),
            ("host:8080 a:b", "host:8080 a:b"),
        ]);
    }

    #[test]
    fn a_tilde_is_home_alone_or_before_a_separator() {
        lexes(&[
            ("[~, ~/x]", "[ home:~ , home:~/x ]"),
            ("foo~bar ~bob ~bob/x", "foo~bar ~bob path:~bob/x"),
            // `>~` streams unless the `~` begins a path.
            ("echo hi >~/dir", "echo hi > home:~/dir"),
            ("echo hi >~ sock", "echo hi >~ sock"),
            ("\"~/a b\"", "str(<home:~> \"/a b\")"),
            (
                "\"~5\" \"a~/b\" \"\\~/x\"",
                "str(\"~5\") str(\"a~/b\") str(\"~/x\")",
            ),
        ]);
    }

    #[test]
    fn a_backslash_separates_under_windows_rules_alone() {
        for (source, windows, posix) in [
            (r"foo \ bar", r"foo path:\ bar", r"foo \ bar"),
            (r"C:\Users\foo", r"path:C:\Users\foo", r"C:\Users\foo"),
            (r"~\bin", r"home:~\bin", r"~\bin"),
        ] {
            assert_eq!(lexed(source, PathRules::Windows), windows);
            assert_eq!(lexed(source, PathRules::Posix), posix);
        }
    }

    /// A `#` where a word, string, splice or closer ends would hide the rest
    /// of the word, so it is refused; elsewhere between words it is a comment.
    #[test]
    fn a_hash_touching_a_unit_opens_no_comment() {
        for source in [
            "echo $x#y",
            "echo 'a'#b",
            "echo \"a\"#b",
            "echo $h[k]#f",
            "echo {a}#c",
            "echo #'r'##c",
            "cmd 2>&1#c",
            "echo `ok#c",
        ] {
            refuses(&[(source, "#", "starts no comment")]);
        }
        lexes(&[
            ("echo a #c", "echo a"),
            ("{# c\n}", "{ newline }"),
            ("echo a;# c", "echo a ;"),
            ("[a,# c\n b]", "[ a , b ]"),
            ("#!/bin/ral", ""),
            ("###foo", ""),
            ("#'foo'# # comment", "raw:\"foo\""),
        ]);
        let source = "echo a # tail";
        assert_eq!(
            lex(source).unwrap().pop().unwrap().span.range(),
            source.len()..source.len()
        );
    }

    #[test]
    fn invisible_and_bidirectional_characters_are_refused() {
        refuses(&[
            ("echo a\u{1}b", "\u{1}", "control character U+0001"),
            ("echo \u{7F}", "\u{7F}", "control character U+007F"),
            ("echo a\u{9B}b", "\u{9B}", "control character U+009B"),
            ("echo a\u{A0}b", "\u{A0}", "space character U+00A0"),
            ("echo a\u{3000}b", "\u{3000}", "space character U+3000"),
            (
                "echo a\u{202E}b",
                "\u{202E}",
                "U+202E (right-to-left override)",
            ),
            // A bidirectional control is refused in a string too.
            ("'\u{202E}'", "\u{202E}", "U+202E"),
            ("\"\u{202E}\"", "\u{202E}", "U+202E"),
        ]);
        lexes(&[
            (
                "'\u{1}\u{A0}\u{9B}' \"\u{1}\"",
                "raw:\"\\u{1}\\u{a0}\\u{9b}\" str(\"\\u{1}\")",
            ),
            ("\"\\u{202E}\"", "str(\"\\u{202e}\")"),
        ]);
    }

    // ── Dereferences and splices ─────────────────────────────────────────

    /// A name never ends with `-`, and keeps one inside.
    #[test]
    fn a_name_stops_before_a_trailing_dash() {
        lexes(&[
            ("$os-$arch", "$os - $arch"),
            ("\"$os-$arch\"", "str(<$os> \"-\" <$arch>)"),
            ("\"$os-arch\"", "str(<$os-arch>)"),
            ("\"cost: $ 5!$ ok !$-\"", "str(\"cost: $ 5!$ ok !$-\")"),
        ]);
        for source in ["$(foo-)", "\"$(foo-)\"", "$(1)", "$(name]"] {
            lex(source).expect_err(source);
        }
    }

    #[test]
    fn an_unfinished_deref_is_incomplete() {
        for source in ["$(", "$(name"] {
            let err = lex(source).expect_err(source);
            assert!(
                matches!(err.kind, LexErrorKind::UnclosedDeref { .. }),
                "{:?}",
                err.kind
            );
        }
    }

    /// A splice is the tokens its text lexes to outside the string, its
    /// `[key]`s included; only `$(name)` takes none.
    #[test]
    fn a_splice_is_the_tokens_it_spells_outside() {
        for splice in [
            "$x",
            "!$x",
            "!{echo hello}",
            "$x[k]",
            "$h[file][0]",
            "!$x[k]",
            "!{f}[k]",
            "$[xs][0]",
        ] {
            // The space stands in for the `"`, so nested spans line up.
            let outside = format!(" {splice}");
            let bare = lex(&outside).unwrap();
            let quoted = format!("\"{splice}\"");
            let tokens = lex(&quoted).unwrap();
            let Token::DoubleQuoted(parts) = &tokens[0].token else {
                panic!("expected a string");
            };
            let [part] = parts.as_slice() else {
                panic!("{splice}: {parts:?}");
            };
            assert_eq!(
                part.item,
                StringPart::Splice(bare[..bare.len() - 1].to_vec()),
                "{splice}"
            );
        }
        lexes(&[
            ("\"$(x)[k]\"", "str(<$(x)> \"[k]\")"),
            ("\"!$(x)[k]\"", "str(<! $(x)> \"[k]\")"),
        ]);
    }

    /// A `\`-continuation appends nothing, so the literal after it begins at
    /// its first character.
    #[test]
    fn line_continuation_does_not_stretch_a_literals_span() {
        for (source, literal) in [("\"\\\n$x y\"", " y"), ("\"\\\nabc\"", "abc")] {
            let tokens = lex(source).unwrap();
            let Token::DoubleQuoted(parts) = &tokens[0].token else {
                panic!("expected a string");
            };
            let part = parts.last().unwrap();
            assert_eq!(part.item, StringPart::Literal(literal.into()));
            assert_eq!(&source[part.span.unwrap().range()], literal);
        }
    }

    #[test]
    fn escapes_decode_or_are_refused_at_the_escape() {
        lexes(&[
            (r#""\x41\x7F\x00""#, "str(\"A\\u{7f}\\0\")"),
            (r#""\u{41}\u{0}\u{1F600}""#, "str(\"A\\0😀\")"),
        ]);
        refuses(&[(r#""abc\q""#, r"\q", "escape")]);
        for source in [
            r#""\x80""#,
            r#""\xZZ""#,
            r#""\x4""#,
            r#""\u{D800}""#,
            r#""\u{110000}""#,
            r#""\u{1234567}""#,
            r#""\u{}""#,
            r#""\u41""#,
        ] {
            lex(source).expect_err(source);
        }
    }

    // ── Expression blocks ────────────────────────────────────────────────

    /// Inside `$[…]` the operator characters end a word, a numeral is read
    /// whole through its exponent's sign, and only a float has an exponent.
    #[test]
    fn an_expression_block_splits_at_its_operators() {
        lexes(&[
            (
                "$[1+1*2==-3/4%5 && 1.5e+3-.5 && a-b]",
                "$[1 op:+ 1 op:* 2 op:== op:- 3 op:/ 4 op:% 5 op:&& 1.5e+3 op:- .5 op:&& a op:- b]",
            ),
            (
                "$[1||2>3 && 2>=3 && 1<2 && 1<=2 && 1!=2]",
                "$[1 op:|| 2 op:> 3 op:&& 2 op:>= 3 op:&& 1 op:< 2 op:&& 1 op:<= 2 op:&& 1 op:!= 2]",
            ),
            ("$[1e+5]", "$[1e op:+ 5]"),
            // The innermost delimiter sets the mode: `!{…}` is the shell again.
            ("$[!{f --x=1 < g} > 1]", "$[! { f --x=1 < g } op:> 1]"),
        ]);
        refuses(&[
            ("$[1 & 0]", "&", ""),
            ("$[1 = 2]", "=", "did you mean `==`?"),
            ("$[a=b]", "=", "did you mean `==`?"),
        ]);
    }

    // ── Delimiters ───────────────────────────────────────────────────────

    /// A closer that is not the innermost opener's is an error at the closer
    /// that no more input can repair, inside every nested form.
    #[test]
    fn a_mismatched_closer_is_a_definite_error() {
        for (source, closer) in [
            ("[a }\nb]", "}"),
            ("$[1 }", "}"),
            ("{ [a }", "}"),
            ("echo \"!{ a ]\"", "]"),
            ("echo \"$h[k }\"", "}"),
        ] {
            let err = lex(source).expect_err(source);
            assert!(
                matches!(err.kind, LexErrorKind::Mismatched { .. }),
                "{:?}",
                err.kind
            );
            assert!(!err.kind.is_incomplete());
            assert_eq!(&source[err.span.range()], closer, "{source:?}");
        }
    }

    // ── Redirects ────────────────────────────────────────────────────────

    /// No numbered descriptors: any other digit-prefixed spelling is refused
    /// by one message that lists them all, over the whole spelling.
    #[test]
    fn other_fd_prefixed_spellings_are_refused() {
        for spelling in [
            "3>",
            "3>>",
            "4<",
            "2>&3",
            "99999999999>",
            "1>",
            "0<",
            "1<<",
            "1>&1",
            "2>&2",
            "0>&1",
            "02>",
            "2>&01",
        ] {
            let source = format!("cmd {spelling} f");
            refuses(&[
                (&source, spelling, "is not one of ral's redirects"),
                (&source, spelling, "`2>&1`"),
            ]);
        }
    }

    /// Diagnostics are `warn`'s job, so fd 1 onto fd 2 is refused under both
    /// spellings, naming the verb and the direction that stays.
    #[test]
    fn stdout_onto_stderr_is_refused_for_warn() {
        for source in ["cmd 1>&2", "cmd >&2"] {
            let message = lex(source).expect_err(source).message();
            assert!(
                message.contains("warn") && message.contains("2>&1"),
                "{message}"
            );
        }
    }

    // ── The habits of other shells ───────────────────────────────────────

    #[test]
    fn bash_spellings_are_refused_naming_rals() {
        for (source, says) in [
            ("echo $0", "`$SCRIPT`"),
            ("echo $1", "`!{args}[0]`"),
            ("echo \"$3\"", "`!{args}[2]`"),
            ("echo \"$@\"", "`...!{args}`"),
            ("echo $*", "`...!{args}`"),
            ("echo \"$#\"", "`length !{args}`"),
            ("echo \"$?\"", "`try`"),
            ("echo $((1 + 2))", "`$[…]`"),
            ("cmd &> f", "`> file 2>&1`"),
            ("cmd 2>~ f", "always streamed: write `2>`"),
            ("cmd >& f", "`> file 2>&1`"),
            ("cmd |& next", "`cmd 2>&1 | next`"),
            ("sleep 1 &", "spawn"),
            ("a && b", "no `&&`"),
            ("cat <<EOF", "`<<`"),
            ("cat <<'EOF'", "`<<`"),
            ("cat 0<<$x", "`<<`"),
            ("cat <<< x", "`<<`"),
            ("cat 0<<< x", "`<<`"),
            ("cmd a \\", "no line continuation"),
            ("cmd a \\  \nnext", "no line continuation"),
            ("cmd \\\n--flag", "no line continuation"),
        ] {
            let message = lex(source).expect_err(source).message();
            assert!(message.contains(says), "{source:?}: {message}");
        }
        for (source, at) in [
            ("echo ${x}", 5),
            ("echo \"a ${x} b\"", 8),
            ("echo !${x}", 6),
        ] {
            assert_eq!(
                lex(source).expect_err(source).span.range(),
                at..at + 1,
                "{source:?}"
            );
        }
        for source in [
            "echo \"\\$1\"",
            "echo \"$ 5\"",
            "echo \"US$$x\"",
            "echo '$1'",
            "cmd a\\ b",
            "cmd '\\'",
            "cmd \\ # note",
            "cmd C:\\",
        ] {
            assert!(lex(source).is_ok(), "{source:?}");
        }
    }

    // ── Raw strings ──────────────────────────────────────────────────────

    #[test]
    fn a_raw_string_keeps_its_bytes_and_closes_at_its_fence() {
        lexes(&[
            ("#''#", "raw:\"\""),
            ("#'line1\r\nline2'#", "raw:\"line1\\r\\nline2\""),
            (r"#'\n\t\\'#", r#"raw:"\\n\\t\\\\""#),
            ("##'a #'b'##", "raw:\"a #'b\""),
            ("#'a#'#", "raw:\"a#\""),
            ("#'it's'#", "raw:\"it's\""),
            ("echo a\n#'hi'#", "echo a newline raw:\"hi\""),
            ("echo a;#'hi'#", "echo a ; raw:\"hi\""),
        ]);
        for (source, closer) in [
            ("#'body with ' but no hash", "`'#`"),
            ("###'body", "`'###`"),
        ] {
            let message = lex(source).expect_err(source).message();
            assert!(
                message.contains(&format!("expected closing {closer}")),
                "{message}"
            );
        }
    }

    /// A fence relexes to its body exactly from `fence_level` hashes up.
    #[test]
    fn the_fence_level_is_the_least_that_relexes() {
        for body in [
            "",
            "plain",
            "日本",
            "it's",
            "a#'b",
            "a'#b#'c",
            "#'",
            "'#",
            "###'",
            "'###",
            "#a'",
            "'##'#",
            "a##'#'###b",
        ] {
            for level in 0..=5 {
                let hashes = "#".repeat(level);
                let spelling = format!("{hashes}'{body}'{hashes}");
                let relexes = lex(&spelling).is_ok_and(|tokens| {
                    tokens.len() == 2 && tokens[0].token == Token::SingleQuoted(body)
                });
                assert_eq!(level >= fence_level(body), relexes, "{spelling:?}");
            }
        }
    }

    #[test]
    fn a_raw_string_refuses_its_own_opener_before_a_closer() {
        for (source, opener) in [
            ("$[$a == #'-s' || $a == #'--scripts'#]", "#'"),
            ("#'a ##'b'#", "#'"),
            ("##'日本 ###'b'##", "##'"),
        ] {
            let err = lex(source).expect_err("inner opener must be refused");
            let LexErrorKind::OpenerInRaw { level, opened } = err.kind else {
                panic!("{source:?}: expected OpenerInRaw, got {err:?}");
            };
            assert_eq!(level, opener.len() - 1);
            assert_eq!(&source[opened.range()], opener);
            let start = source.rfind(opener).unwrap();
            assert_eq!(err.span.range(), start..start + opener.len());
            assert!(!crate::syntax::parser::needs_continuation(source));
        }
    }

    /// Spans are byte ranges into the outermost source.
    #[test]
    fn spans_index_the_outer_source_in_bytes() {
        let source = "日本 = $[42]";
        let tokens = lex(source).unwrap();
        let written = |l: &Lexeme<'_>| &source[l.span.range()];
        assert_eq!(
            tokens[..3].iter().map(written).collect::<Vec<_>>(),
            ["日本", "=", "$[42]"]
        );
        let Token::Expr(inner) = &tokens[2].token else {
            panic!("expected an expression block");
        };
        assert_eq!(written(&inner[0]), "42");
        refuses(&[("$[1 +", "[", "")]);
    }
}
