//! Recursive-descent parser: [`crate::syntax::lexer`] tokens → AST.
//!
//! The grammar is statement-oriented: a program is statements separated by
//! newlines or `;`; a statement is a `let` binding or a `?`-chain of
//! `|`-pipelines; a stage is `return`, `if`, `case`, a control operator, or a
//! command.  Newlines bend around continuations — freely either side of `|`
//! and `?`, any number after a binder's `=` — and inside `[…]` the lexer drops
//! them.
//!
//! Each [`Stmt`] carries the span of its own tokens and the elaborator stamps
//! that span on the IR it emits, so no constructor here threads a span.
//! The body of `$[…]` is a Pratt sub-parser over the tokens the lexer already
//! produced for the block — no re-lex, no substring round trip — whose
//! operands are the ordinary atoms of the value grammar.

use crate::ir::{
    ArithOp, BinaryOp, FieldPattern, Pattern, Redirect, Redirects, StdinSource, WriteMode,
};
use crate::source::{Span, Spanned};
use crate::syntax::CONTROL_OPERATORS;
use crate::syntax::ast::{
    Ast, CaseArm, Head, IfBranch, IndexKey, ListElem, MapEntry, Options, RecordEntry, ScopeAst,
    Stmt, Word, WordLiteral,
};
use crate::syntax::lexer::{
    self, LexError, LexErrorKind, Lexeme, Operator, RedirectOp, StringPart, Token,
};
use crate::syntax::numeral::{self, Shape};
use crate::text::plural;
use std::fmt;

// ── Parse Error ──────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct ParseError {
    pub message: String,
    /// The offending token, or the opening delimiter for a lexer error.
    pub span: Option<Span>,
    pub(crate) kind: ParseErrorKind,
    /// The parse failed because the input *stopped short* rather than being
    /// malformed — an unclosed lexeme, a `let` still awaiting its right-hand
    /// side, or a consumed `|` / `?` / `if` / `elsif` / `else` whose stage,
    /// branch, or body never arrived.  Drives REPL line continuation.
    pub(crate) incomplete: bool,
}

/// What the diagnostic layer draws beyond the message: a plain error's help,
/// or the structure behind a second label and a help built from the source.
#[derive(Debug, Clone)]
pub(crate) enum ParseErrorKind {
    /// One label on the offending token, and the repair where one is known.
    Plain {
        hint: Option<String>,
    },
    Lex(LexErrorKind),
    /// Two atoms with nothing between them: the unit before, the first atom
    /// after it, and the whole touching run.
    Touching {
        first: Span,
        second: Span,
        run: Span,
    },
    /// An entry whose value is followed by more: the would-be command up to
    /// the next `,` or `]`, and the value it opens with.
    EntryRuns {
        entry: Span,
        head: Span,
        reading: EntryReading,
    },
}

/// What an entry that runs on was most likely meant as, read off its first
/// token.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum EntryReading {
    /// `if`, `case`, a control operator: no `,` can rescue it.
    Statement(String),
    /// `let`, whose scope is the statements after it, never an entry.
    Binding,
    /// A bare word, `$f`, `!…` or a block: a command, or a missing `,`.
    Command,
    /// A number, string or collection: a missing `,`.
    Value,
}

impl EntryReading {
    fn of(tok: &Token) -> Self {
        match tok {
            Token::Word(Word::Plain(w)) if w == "let" => Self::Binding,
            Token::Word(Word::Plain(w)) if begins_statement(w) => Self::Statement(w.clone()),
            Token::Word(Word::Plain(w)) if WordLiteral::classify(w).is_some() => Self::Value,
            Token::Word(_) | Token::Variable { .. } | Token::Bang | Token::LBrace => Self::Command,
            _ => Self::Value,
        }
    }
}

impl ParseError {
    pub(crate) fn new(span: Option<Span>, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            span,
            kind: ParseErrorKind::Plain { hint: None },
            incomplete: false,
        }
    }

    /// The repair a plain error's help line offers: what to write instead,
    /// shown as code wherever it can be.
    pub(crate) fn with_hint(self, hint: impl Into<String>) -> Self {
        debug_assert!(matches!(self.kind, ParseErrorKind::Plain { hint: None }));
        Self {
            kind: ParseErrorKind::Plain {
                hint: Some(hint.into()),
            },
            ..self
        }
    }

    /// The REPL reads another line instead of reporting it.
    pub(crate) fn incomplete(self) -> Self {
        Self {
            incomplete: true,
            ..self
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "parse error: {}", self.message)
    }
}

impl std::error::Error for ParseError {}

impl From<LexError> for ParseError {
    fn from(e: LexError) -> Self {
        Self {
            message: e.kind.message(),
            span: Some(e.span),
            incomplete: e.kind.is_incomplete(),
            kind: ParseErrorKind::Lex(e.kind),
        }
    }
}

// ── Public API ───────────────────────────────────────────────────────────

/// Parse `source` into a statement list under a placeholder file id.
///
/// # Errors
/// Returns `Err` if lexing fails or the tokens do not form a valid program.
pub fn parse(source: &str) -> Result<Vec<Stmt>, ParseError> {
    parse_with(source, crate::source::FileId::DUMMY)
}

/// Returns `true` when `input` is incomplete and the user's next line should
/// be joined to it before parsing.
///
/// Runs the real parser and reads its own verdict rather than guessing from
/// the raw text.
pub fn needs_continuation(input: &str) -> bool {
    matches!(
        parse(input),
        Err(ParseError {
            incomplete: true,
            ..
        })
    )
}

/// Parse `source` into a statement list, attributing spans to `file`.
///
/// # Errors
/// Returns `Err` if lexing fails or the tokens do not form a valid program.
pub(crate) fn parse_with(
    source: &str,
    file: crate::source::FileId,
) -> Result<Vec<Stmt>, ParseError> {
    let tokens = lexer::lex_with(source, file)?;
    Parser::run_complete(
        tokens,
        Span::point(file, 0),
        trailing_input,
        Parser::parse_program,
    )
}

// ── Parser ───────────────────────────────────────────────────────────────

/// A literal admits computed keys; a pattern needs written names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyAlphabet {
    Label,
    Data,
}

/// Loop-body verdict for [`Parser::parse_bracket_items`]: keep going after
/// this item, or treat it as the last one.
enum SepFlow {
    Cont,
    Stop,
}

/// The bracket [`Parser::parse_bracket_items`] is reading, which names its
/// items and shows them separated.
#[derive(Clone, Copy)]
enum Bracketed {
    Collection,
    Options,
    CaseArms,
    ListPattern,
    RecordPattern,
}

impl Bracketed {
    fn item(self) -> &'static str {
        match self {
            Self::Collection | Self::RecordPattern => "entry",
            Self::Options => "option",
            Self::CaseArms => "`case` arm",
            Self::ListPattern => "element",
        }
    }

    fn example(self) -> &'static str {
        match self {
            Self::Collection => "`[a, b]` or `[a: 1, b: 2]`",
            Self::Options => "`[a: 1, b: 2]`",
            Self::CaseArms => "[`ok: { |v| … }, `err: { |e| … }]",
            Self::ListPattern => "`[x, y]`",
            Self::RecordPattern => "`[a: x, b: y]`",
        }
    }
}

/// A control operator's operands for the arity message: how many it takes,
/// from `min` to `arity`, what they are, and how many have been read.
#[derive(Clone, Copy)]
struct Form {
    name: &'static str,
    desc: &'static str,
    min: usize,
    arity: usize,
    seen: usize,
}

impl Form {
    fn new(name: &'static str, desc: &'static str, arity: usize) -> Self {
        Self::elastic(name, desc, arity, arity)
    }

    /// A form taking `min` to `arity` operands, as `spawn [TITLE] BODY` does.
    fn elastic(name: &'static str, desc: &'static str, min: usize, arity: usize) -> Self {
        Self {
            name,
            desc,
            min,
            arity,
            seen: 0,
        }
    }

    fn arity_error(self, got: usize) -> String {
        let args = if self.min == self.arity {
            plural(self.arity, "argument")
        } else {
            format!("{} or {} arguments", self.min, self.arity)
        };
        format!(
            "{name} requires {args} ({desc}); got {got}",
            name = self.name,
            desc = self.desc,
        )
    }
}

struct Parser {
    tokens: Vec<Lexeme>,
    pos: usize,
    /// Where the stream came from: the `$[…]` token or the string splice for
    /// a sub-stream, the file's start at the top level.  A sub-stream carries
    /// no `Eof`, so an empty one has no token to point at.
    at: Span,
    /// Descent depth, maintained only by [`Parser::nested`].  Values,
    /// arithmetic, and patterns each pass through one guarded chokepoint per
    /// level, so this one counter bounds all three.
    depth: usize,
}

impl Parser {
    /// Parse a token stream and require that `body` consumed all of it.  The
    /// sole constructor, so no entry point — top level or sub-stream — can let
    /// a production that stops early silently drop the remainder.  `leftover`
    /// says what an unconsumed token means for this particular stream.
    fn run_complete<T>(
        tokens: Vec<Lexeme>,
        at: Span,
        leftover: fn(&Token) -> String,
        body: impl FnOnce(&mut Self) -> Result<T, ParseError>,
    ) -> Result<T, ParseError> {
        let mut parser = Self {
            tokens,
            pos: 0,
            at,
            depth: 0,
        };
        let value = body(&mut parser)?;
        if parser.peek() != &Token::Eof {
            let message = leftover(parser.peek());
            return Err(parser.error(message));
        }
        Ok(value)
    }

    /// Run `body` one level deeper, rejecting past the cap so adversarial
    /// nesting fails cleanly instead of overflowing the host stack.  A closure,
    /// not an RAII guard: holding `&mut self.depth` would forbid the `&mut
    /// self` calls the body must make.
    fn nested<T>(
        &mut self,
        body: impl FnOnce(&mut Self) -> Result<T, ParseError>,
    ) -> Result<T, ParseError> {
        if self.depth >= crate::syntax::NESTING_DEPTH_LIMIT {
            return Err(self.error(crate::syntax::nesting_too_deep_message()));
        }
        self.depth += 1;
        let result = body(self);
        self.depth -= 1;
        result
    }

    fn peek(&self) -> &Token {
        self.peek_at(0)
    }

    /// The token `ahead` of the cursor, `Eof` past the end.
    fn peek_at(&self, ahead: usize) -> &Token {
        self.tokens
            .get(self.pos + ahead)
            .map_or(&Token::Eof, |l| &l.token)
    }

    /// Span of the current token, of the last one past the end, or — for an
    /// empty sub-stream, which has no tokens at all — of the `$[…]` this
    /// stream came out of.
    fn span(&self) -> Span {
        self.tokens
            .get(self.pos)
            .or_else(|| self.tokens.last())
            .map_or(self.at, |l| l.span)
    }

    fn advance(&mut self) -> &Token {
        let tok = self.tokens.get(self.pos).map_or(&Token::Eof, |l| &l.token);
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    /// Consume `tok` if it is next.
    fn eat(&mut self, tok: &Token) -> bool {
        let hit = self.peek() == tok;
        if hit {
            self.advance();
        }
        hit
    }

    fn expect(&mut self, expected: &Token) -> Result<(), ParseError> {
        let tok = self.peek().clone();
        if std::mem::discriminant(&tok) == std::mem::discriminant(expected) {
            self.advance();
            Ok(())
        } else {
            Err(self.error(format!("expected {expected}, found {tok}")))
        }
    }

    fn at_stmt_end(&self) -> bool {
        matches!(
            self.peek(),
            Token::Newline | Token::Semi | Token::Eof | Token::RBrace
        )
    }

    /// Soft newlines only: continuation contexts may not cross a `;`.
    fn skip_newlines(&mut self) {
        while self.peek() == &Token::Newline {
            self.advance();
        }
    }

    fn skip_separators(&mut self) {
        while matches!(self.peek(), Token::Newline | Token::Semi) {
            self.advance();
        }
    }

    fn error(&self, message: impl Into<String>) -> ParseError {
        ParseError::new(Some(self.span()), message)
    }

    /// Called just after a `|`, `?`, `=`, or keyword that now demands a stage,
    /// branch, or body: end of input here is the user mid-typing, not a
    /// dangling operator, while a `;` or `}` can never be followed by one.
    fn require_continuation(&self, what: &str) -> Result<(), ParseError> {
        match self.peek() {
            Token::Eof => Err(self
                .error(format!("expected {what}, but the input ends here"))
                .incomplete()),
            found if self.at_stmt_end() => {
                Err(self.error(format!("expected {what}, found {found}")))
            }
            _ => Ok(()),
        }
    }

    /// Run `parse` and report the span from the current token to the last it
    /// consumed.
    fn capture_span<T>(
        &mut self,
        parse: impl FnOnce(&mut Self) -> Result<T, ParseError>,
    ) -> Result<(Span, T), ParseError> {
        let start = self.span();
        let v = parse(self)?;
        let span = start.join(self.prev_byte_span());
        Ok((span, v))
    }

    /// [`Self::capture_span`], kept with what it parsed.
    fn spanned<T>(
        &mut self,
        parse: impl FnOnce(&mut Self) -> Result<T, ParseError>,
    ) -> Result<Spanned<T>, ParseError> {
        let (span, item) = self.capture_span(parse)?;
        Ok(Spanned::new(span, item))
    }

    /// Drive the comma-separated items of a bracket whose `[` is consumed, up
    /// to and including its `]`, with a trailing comma allowed.
    fn parse_bracket_items(
        &mut self,
        what: Bracketed,
        mut item: impl FnMut(&mut Self) -> Result<SepFlow, ParseError>,
    ) -> Result<(), ParseError> {
        loop {
            if self.eat(&Token::RBracket) {
                return Ok(());
            }
            if self.peek() == &Token::Comma {
                return Err(self
                    .error(format!("this `,` follows no {}", what.item()))
                    .with_hint("remove the extra `,`"));
            }
            match item(self)? {
                SepFlow::Cont => {
                    if !self.eat(&Token::Comma) && self.peek() != &Token::RBracket {
                        return Err(self
                            .error(format!("expected `,` or `]` after the {}", what.item()))
                            .with_hint(format!(
                                "separate each {} from the next with `,`, as in {}",
                                what.item(),
                                what.example()
                            )));
                    }
                }
                SepFlow::Stop => {
                    self.eat(&Token::Comma);
                    self.expect(&Token::RBracket)?;
                    return Ok(());
                }
            }
        }
    }

    // ── Grammar productions ──────────────────────────────────────────

    /// program = stmt*
    fn parse_program(&mut self) -> Result<Vec<Stmt>, ParseError> {
        let mut stmts = Vec::new();
        self.skip_separators();
        while self.peek() != &Token::Eof && self.peek() != &Token::RBrace {
            // `parse_stmt` leaves the separator, so this span never swallows
            // one.  Underlining the whole statement is the only anchor a
            // diagnostic has when the guilty sub-expression carries no span.
            stmts.push(self.spanned(Self::parse_stmt)?);
            self.skip_separators();
        }
        Ok(stmts)
    }

    /// stmt = binding | chain
    ///
    /// Peeling `let` off above the chain is what keeps `Ast::Let` out of
    /// expression position, where the elaborator treats one as unreachable.
    /// The trailing newline stays for `parse_program`.
    fn parse_stmt(&mut self) -> Result<Ast, ParseError> {
        match self.parse_binding_opt()? {
            Some(binding) => Ok(binding),
            None => self.parse_chain(),
        }
    }

    /// chain = pipeline (NL* '?' NL* pipeline)*
    ///
    /// A singleton chain collapses to its bare arm, so `Ast::Chain` always
    /// means two or more branches and downstream passes need no length guard.
    /// A trailing `?` is a continuation exactly as a trailing `|` is, so the
    /// REPL's continuation prompt is telling the truth rather than baiting the
    /// user.
    fn parse_chain(&mut self) -> Result<Ast, ParseError> {
        let mut arms = vec![self.spanned(Self::parse_pipeline)?];
        while self.eat_continuation(&Token::Question) {
            self.require_continuation("a command after `?`")?;
            arms.push(self.spanned(Self::parse_pipeline)?);
        }
        Ok(if arms.len() == 1 {
            arms.remove(0).item
        } else {
            Ast::Chain(arms)
        })
    }

    /// pipeline = stage ('|' stage)*
    fn parse_pipeline(&mut self) -> Result<Ast, ParseError> {
        let mut stages = vec![self.spanned(Self::parse_stage)?];

        while self.eat_continuation(&Token::Pipe) {
            if self.peek() == &Token::Pipe {
                return Err(self.error(NO_OR_OR));
            }
            self.require_continuation("a command after `|`")?;
            stages.push(self.spanned(Self::parse_stage)?);
        }

        if stages.len() == 1 {
            Ok(stages.remove(0).item)
        } else {
            Ok(Ast::Pipeline(stages))
        }
    }

    /// Consume `tok` with any number of newlines on either side; rewinds and
    /// returns false on a miss.
    fn eat_continuation(&mut self, tok: &Token) -> bool {
        let save = self.pos;
        self.skip_newlines();
        if self.peek() == tok {
            self.advance();
            self.skip_newlines();
            true
        } else {
            self.pos = save;
            false
        }
    }

    /// stage = return-stage | if-stage | case-stage | control-op | command
    ///
    /// The dispatch below is also the list of words reserved in stage position.
    /// Every arm leaves the cursor at [`Self::at_cmd_end`]: a command reads up
    /// to it, and [`Self::trailed`] demands it of each fixed-shape form.
    ///
    /// A keyword is a word like any other for the words rule: `return'x'` and
    /// `try{a}{b}` are refused before dispatch.
    fn parse_stage(&mut self) -> Result<Ast, ParseError> {
        let head = self.peek().as_plain_word().map(str::to_owned);
        if head.as_deref().is_some_and(is_stage_keyword) {
            let keyword = self.span();
            if self.atom_starts_at(1, keyword.end) {
                self.advance();
                return Err(self.touching(keyword));
            }
        }
        let (span, (form, redirects)) = self.capture_span(|p| match head.as_deref() {
            // `parse_stmt` peels `let` off first, so arriving here means a
            // binding embedded in pipeline or chain position.
            Some("let") => Err(p.error(
                "`let` is a statement, not a pipeline stage or chain branch: \
                 move the binding to its own line, or wrap the consumer in a \
                 block: `{ let x = …; … }`",
            )),
            Some(word @ ("else" | "elsif")) => Err(p.error(format!(
                "`{word}` continues an `if` on the line above; there is none here"
            ))),
            Some(word @ "return") => p.trailed(word, Self::parse_return_stage),
            Some(word @ "if") => p.trailed(word, Self::parse_if),
            Some(word @ "case") => p.trailed(word, Self::parse_case),
            // `^try` and friends stay external: a `Token::Caret` head yields
            // no plain word, so it falls to `parse_command` below.
            Some(name) if CONTROL_OPERATORS.contains(&name) => {
                p.trailed(name, |p| p.parse_control_op(name))
            }
            _ => p.parse_command(),
        })?;
        Ok(if redirects.is_empty() {
            form
        } else {
            Ast::Redirected {
                stage: Spanned::boxed(span, form),
                redirects: Box::new(redirects),
            }
        })
    }

    /// The fixed-shape form `keyword` opens, its trailing redirects, and then
    /// the stage's end: a form that stops short must not hand its leftover
    /// tokens to `parse_program` as a separator-less next statement.
    fn trailed(
        &mut self,
        keyword: &str,
        parse: impl FnOnce(&mut Self) -> Result<Ast, ParseError>,
    ) -> Result<(Ast, Redirects<Ast>), ParseError> {
        let form = parse(self)?;
        let redirects = self.collect_trailing_redirects()?;
        if !self.at_cmd_end() {
            let found = self.peek().clone();
            return Err(self.error(format!(
                "unexpected {found} after the `{keyword}` form: a new statement \
                 needs a separator (a newline or `;`)"
            )));
        }
        Ok((form, redirects))
    }

    /// Only a fixed-arity form can collect redirects at the end like this;
    /// `parse_command` interleaves them, since a command takes them anywhere.
    fn collect_trailing_redirects(&mut self) -> Result<Redirects<Ast>, ParseError> {
        let mut redirects = Redirects::default();
        while !self.at_cmd_end() && self.at_redirect() {
            self.parse_redirect_into(&mut redirects)?;
        }
        Ok(redirects)
    }

    /// The control operator `name` and exactly its operands, each an atom or
    /// the form's own option bracket — not an argument: `parse_arg` would
    /// admit an `Ast::Spread` that these fixed positions have no lowering for.
    fn parse_control_op(&mut self, name: &str) -> Result<Ast, ParseError> {
        self.advance(); // consume the head name
        let op = match name {
            "try" => {
                let mut form = Form::new("try", "body, handler", 2);
                let body = Box::new(self.operand(&mut form)?);
                let handler = Box::new(self.operand(&mut form)?);
                self.no_more_operands(form)?;
                ScopeAst::Try { body, handler }
            }
            "guard" => {
                let mut form = Form::new("guard", "acquire, body, release", 3);
                let acquire = Box::new(self.operand(&mut form)?);
                let body = Box::new(self.operand(&mut form)?);
                let release = Box::new(self.operand(&mut form)?);
                self.no_more_operands(form)?;
                ScopeAst::Guard {
                    acquire,
                    body,
                    release,
                }
            }
            "within" => {
                let mut form = Form::new("within", "options, body", 2);
                self.operand_slot(&mut form)?;
                let opts = self.parse_options(form, "dir: $d")?;
                let body = Box::new(self.operand(&mut form)?);
                self.no_more_operands(form)?;
                ScopeAst::Within { opts, body }
            }
            "grant" => {
                let mut form = Form::new("grant", "capabilities, body", 2);
                self.operand_slot(&mut form)?;
                let caps = self.parse_options(form, "net: $n")?;
                let body = Box::new(self.operand(&mut form)?);
                self.no_more_operands(form)?;
                ScopeAst::Grant { caps, body }
            }
            "audit" => {
                let mut form = Form::new("audit", "body", 1);
                let body = Box::new(self.operand(&mut form)?);
                self.no_more_operands(form)?;
                ScopeAst::Audit { body }
            }
            "spawn" => {
                let mut form = Form::elastic("spawn", "a body, or a title and the body", 1, 2);
                self.operand_slot(&mut form)?;
                let (span, first) = self.capture_span(Self::parse_atom)?;
                let (title, body) = if self.at_cmd_end() || self.at_redirect() {
                    (None, first)
                } else {
                    let title = Box::new(Spanned::new(span, first));
                    (Some(title), self.operand(&mut form)?)
                };
                self.no_more_operands(form)?;
                ScopeAst::Spawn {
                    title,
                    body: Box::new(body),
                }
            }
            "gather" => {
                let mut form = Form::new("gather", "body", 1);
                let body = Box::new(self.operand(&mut form)?);
                self.no_more_operands(form)?;
                ScopeAst::Gather { body }
            }
            "use" => {
                let mut form = Form::new("use", "a written path", 1);
                self.operand_slot(&mut form)?;
                if matches!(self.peek(), Token::Expr(_)) {
                    return Err(self.error(crate::syntax::USE_WRITTEN_PATH));
                }
                let (span, path) = self.capture_span(Self::parse_atom)?;
                self.no_more_operands(form)?;
                ScopeAst::Use {
                    path: Spanned::boxed(span, path),
                }
            }
            _ => unreachable!("parse_stage admits only CONTROL_OPERATORS"),
        };
        Ok(Ast::Scope(op))
    }

    /// Room for one more operand, counted into `form`: refuses a missing one
    /// and a spread.
    fn operand_slot(&self, form: &mut Form) -> Result<(), ParseError> {
        if self.at_cmd_end() || self.at_redirect() {
            return Err(self.error(form.arity_error(form.seen)));
        }
        if self.peek() == &Token::Spread {
            return Err(self.error(format!(
                "`{name}` takes its operands by position ({desc}); \
                 a spread `...` has no meaning here",
                name = form.name,
                desc = form.desc,
            )));
        }
        form.seen += 1;
        Ok(())
    }

    fn operand(&mut self, form: &mut Form) -> Result<Ast, ParseError> {
        self.operand_slot(form)?;
        self.parse_atom()
    }

    /// A surplus operand is an arity error, counted one past the form's own.
    fn no_more_operands(&self, form: Form) -> Result<(), ParseError> {
        if self.at_cmd_end() || self.at_redirect() {
            return Ok(());
        }
        Err(self.error(form.arity_error(form.arity + 1)))
    }

    /// `options = '[' ']' | '[' item (',' item)* ']'`
    ///
    /// A form's option bracket, which is the form's syntax and not a
    /// collection literal: `[]` here is the empty option set rather than the
    /// empty list, and `[:]` — a map — names no options at all.  The values
    /// may be computed, but the option names are written out, the way `case`
    /// writes its arms: a bundle assembled elsewhere, a spread and a computed
    /// key are refused here.
    fn parse_options(&mut self, form: Form, example: &str) -> Result<Options, ParseError> {
        let written = || {
            format!(
                "`{name}` takes its options written in its own bracket. The values may be \
                 bound (`{name} [{example}]`) but the option names are written here, \
                 the way `case` writes its arms.",
                name = form.name,
            )
        };
        if self.peek() != &Token::LBracket {
            return Err(self.error(written()));
        }
        let open = self.span();
        self.advance(); // consume `[`
        if self.eat(&Token::RBracket) {
            self.end_unit(open.join(self.prev_byte_span()))?;
            return Ok(Vec::new());
        }
        if self.peek() == &Token::Colon {
            return Err(self.error(format!(
                "`{name}` names its options, so `[:]` (a map, whose keys are data) names \
                 none of them; write `[]` for no options",
                name = form.name,
            )));
        }
        let mut items = Vec::new();
        self.parse_bracket_items(Bracketed::Options, |p| {
            items.push(p.parse_collection_item()?);
            Ok(SepFlow::Cont)
        })?;
        self.end_unit(open.join(self.prev_byte_span()))?;

        let mut options: Options = Vec::new();
        for item in items {
            match item {
                CollectionItem::Spread(base) => return Err(ParseError::new(base.span, written())),
                CollectionItem::Entry {
                    key: MapKeyForm::Label(key),
                    value,
                } => {
                    if options.iter().any(|(seen, _)| *seen == key.item) {
                        return Err(ParseError::new(
                            key.span,
                            format!(
                                "`{key}` is written twice in `{name}`'s options; write it once",
                                key = key.item,
                                name = form.name,
                            ),
                        ));
                    }
                    options.push((key.item, value));
                }
                CollectionItem::Entry {
                    key: MapKeyForm::Data(key),
                    ..
                } => {
                    return Err(ParseError::new(
                        key.span,
                        format!(
                            "`{name}`'s options are named in writing, so a key that is data \
                             (`\"…$x…\"` or `$var`) cannot be one; write the name out, as in \
                             `{name} [{example}]`",
                            name = form.name,
                        ),
                    ));
                }
                CollectionItem::Elem(item) => {
                    return Err(ParseError::new(
                        item.span,
                        format!(
                            "`{name}` takes `option: value` entries ({operands_desc}); \
                             this one has no name",
                            name = form.name,
                            operands_desc = form.desc,
                        ),
                    ));
                }
            }
        }
        Ok(options)
    }

    /// case = 'case' atom '[' arm (',' arm)* trailing-comma? ']'
    ///
    /// The scrutinee is any atom; the arms are not an atom at all: each is a
    /// literal label paired with a body, so the set of alternatives is a fact
    /// the parser establishes and nothing downstream can widen.  Everything
    /// that would hide that set — a computed table in place of the list, a
    /// spread, a repeated tag — is refused here, where no payload is yet in
    /// flight.
    fn parse_case(&mut self) -> Result<Ast, ParseError> {
        self.advance(); // consume `case`
        self.skip_newlines();
        self.require_continuation("the value `case` matches")?;
        let (scrut_span, scrutinee) = self.capture_span(Self::parse_atom)?;
        self.skip_newlines();
        self.require_continuation("the `case` arms")?;
        if self.peek() != &Token::LBracket {
            let found = self.peek().clone();
            return Err(self.error(format!(
                "`case` wants its arms here, one per tag, written out: \
                 case $x [`ok: {{ |v| … }}, `err: {{ |e| … }}]: but found {found}. \
                 The arms are syntax, not a record: a table assembled elsewhere hides \
                 alternatives `case` must see to prove it covers every tag."
            )));
        }
        let open = self.span();
        self.advance(); // consume `[`
        if self.peek() == &Token::RBracket {
            return Err(self.error(
                "`case` needs at least one arm: what should it do with the value? \
                 Write one arm per tag, as in case $x [`ok: { |v| … }].",
            ));
        }
        let mut arms: Vec<CaseArm> = Vec::new();
        self.parse_bracket_items(Bracketed::CaseArms, |p| {
            let arm = p.parse_case_arm()?;
            if arms.iter().any(|a| a.tag.item == arm.tag.item) {
                let label = &arm.tag.item;
                return Err(ParseError::new(
                    arm.tag.span,
                    format!(
                        "this `case` already has a `{label} arm, and exactly one \
                         computation may run per tag: merge the two bodies, or give \
                         the second arm the tag you meant."
                    ),
                ));
            }
            arms.push(arm);
            Ok(SepFlow::Cont)
        })?;
        self.end_unit(open.join(self.prev_byte_span()))?;
        Ok(Ast::Case {
            scrutinee: Spanned::boxed(scrut_span, scrutinee),
            arms,
        })
    }

    /// arm = TAG ':' (lambda | atom)
    ///
    /// The tag is read straight off the token, never through `parse_atom`:
    /// the tag grammar takes the next adjacent atom as a payload, and would
    /// swallow the arm's binder as one.  The body is any atom — a function
    /// named elsewhere is an arm like any other, since what must be syntax is
    /// the *set* of alternatives, not how each one is spelled.  A brace form
    /// is read here rather than by `parse_atom`, so an arm that forgot its
    /// binder or took two is told so where it stands.
    fn parse_case_arm(&mut self) -> Result<CaseArm, ParseError> {
        if self.peek() == &Token::Spread {
            return Err(self.error(
                "a `case` lists its arms one by one, so a `...` spread has no meaning \
                 here: an arm spliced in from elsewhere is an alternative `case` cannot \
                 see, and so cannot prove it covers. Write it out as an arm of its own.",
            ));
        }
        let tag_span = self.span();
        let Token::Tag(label) = self.peek().clone() else {
            let found = self.peek().clone();
            return Err(self.error(format!(
                "a `case` arm is labelled by a tag, as in \
                 case $x [`some: {{ |p| … }}]: but found {found}."
            )));
        };
        self.advance();
        if self
            .peek()
            .as_plain_word()
            .is_some_and(|w| w.starts_with(':'))
        {
            return Err(self.glued_colon(
                &format!("`` `{label} ``"),
                &format!("case $x [`{label}: {{ |v| … }}]"),
            ));
        }
        if self.peek() != &Token::Colon {
            let found = self.peek().clone();
            return Err(self.error(format!(
                "expected `:` after the `{label} arm's tag, found {found}."
            )));
        }
        self.advance(); // consume `:`
        let (body_span, body) = if self.peek() == &Token::LBrace {
            self.capture_span(|p| p.nested(|p| p.parse_case_arm_lambda(&label)))?
        } else {
            self.capture_span(Self::parse_atom)?
        };
        Ok(CaseArm {
            tag: Spanned::new(tag_span, label),
            body: Spanned::boxed(body_span, body),
        })
    }

    /// lambda = '{' '|' binder '|' program '}' — an arm's own body.
    ///
    /// `parse_block` would accept both shapes this rejects: a plain thunk,
    /// which binds nothing, and a multi-parameter lambda, which it curries.
    /// Neither is an arm, and each is worth its own sentence.
    fn parse_case_arm_lambda(&mut self, label: &str) -> Result<Ast, ParseError> {
        self.advance(); // consume `{`
        if self.peek() != &Token::Pipe {
            return Err(self.error(format!(
                "the `{label} arm must bind its payload: write {{ |p| … }}, \
                 or {{ |_| … }} where the tag carries nothing."
            )));
        }
        self.advance(); // consume the opening `|`
        let (param_span, param) = self.parse_binder()?;
        if self.peek() != &Token::Pipe {
            return Err(self.error(format!(
                "a `case` arm binds exactly one payload, so the `{label} arm takes one \
                 parameter: destructure it in place if it carries several fields, \
                 as in {{ |[head: h, tail: t]| … }}."
            )));
        }
        self.advance(); // consume the closing `|`
        let body = self.parse_program()?;
        self.expect(&Token::RBrace)?;
        Ok(Ast::Lambda {
            param: Spanned::new(param_span, param),
            body,
        })
    }

    /// if = 'if' atom atom ('elsif' atom atom)* ('else' atom)?
    ///
    /// Conditions and bodies are any atom; the elaborator demands that a body be
    /// a block, or a name holding one.
    /// The leading `if` and every `elsif` collapse into one `branches` vector.
    fn parse_if(&mut self) -> Result<Ast, ParseError> {
        self.advance(); // consume 'if'
        let mut branches = vec![self.parse_if_branch("if")?];
        let mut else_ = None;

        loop {
            // `elsif` / `else` may open the next line, so newlines are skipped
            // speculatively and rewound if neither keyword follows.
            let save = self.pos;
            self.skip_newlines();
            match self.peek().as_plain_word() {
                Some("elsif") => {
                    let keyword = self.span();
                    self.advance();
                    self.end_unit(keyword)?;
                    branches.push(self.parse_if_branch("elsif")?);
                }
                Some("else") => {
                    let keyword = self.span();
                    self.advance();
                    self.end_unit(keyword)?;
                    self.skip_newlines();
                    self.require_continuation("the `else` body")?;
                    if self.peek().as_plain_word() == Some("if") {
                        return Err(self
                            .error("`else if` is spelled `elsif` in ral")
                            .with_hint("write `elsif $cond { … }`"));
                    }
                    let (body_span, body) = self.capture_span(Self::parse_atom)?;
                    else_ = Some(Spanned::boxed(body_span, body));
                    break;
                }
                _ => {
                    // `self.pos == save` means no newline intervened, so a `{`
                    // on this line is a third block where `else` should be —
                    // on the next line it would be a statement of its own.
                    if self.pos == save && matches!(self.peek(), Token::LBrace) {
                        return Err(
                            self.error("unexpected `{` after `if`: did you mean `else { … }`?")
                        );
                    }
                    self.pos = save;
                    break;
                }
            }
        }

        Ok(Ast::If { branches, else_ })
    }

    /// The `cond body` pair after `keyword`: the leading `if` or an `elsif`.
    ///
    /// A condition is a Bool, which no bracket literal is, so a `[` there is
    /// test(1)'s reflex, and refused needing no types.
    fn parse_if_branch(&mut self, keyword: &str) -> Result<IfBranch, ParseError> {
        self.skip_newlines();
        self.require_continuation(&format!("the `{keyword}` condition"))?;
        if self.peek() == &Token::LBracket {
            return Err(self
                .error(format!(
                    "an `{keyword}` condition is a Bool, never a `[…]` literal"
                ))
                .with_hint(
                    "test(1)'s `[ … ]` is not ral's: write a comparison as `$[$a == 1]`, \
                     and a file test as a command, `!{is-file $f}`",
                ));
        }
        let (cond_span, cond) = self.capture_span(Self::parse_atom)?;
        self.skip_newlines();
        self.require_continuation(&format!("the `{keyword}` body"))?;
        let (body_span, body) = self.capture_span(Self::parse_atom)?;
        Ok(IfBranch {
            cond: Spanned::boxed(cond_span, cond),
            body: Spanned::boxed(body_span, body),
        })
    }

    fn parse_return_stage(&mut self) -> Result<Ast, ParseError> {
        self.advance(); // consume `return`

        if self.at_cmd_end() || self.at_redirect() {
            return Ok(Ast::Return(None));
        }
        if let Some(word) = self.peek().as_plain_word().filter(|w| begins_statement(w)) {
            return Err(self.error(format!(
                "`return` takes one value, and `{word}` begins a statement: put the \
                 `return` inside each branch, or write `return !{{{word} …}}`"
            )));
        }

        let (val_span, val) = self.capture_span(Self::parse_atom)?;
        if !(self.at_cmd_end() || self.at_redirect()) {
            return Err(self.error("`return` takes at most one value"));
        }
        Ok(Ast::Return(Some(Spanned::boxed(val_span, val))))
    }

    /// binding = 'let' pattern '=' chain
    ///
    /// `None` when the next token is not `let`, so the caller falls through to
    /// the chain statement.
    fn parse_binding_opt(&mut self) -> Result<Option<Ast>, ParseError> {
        if self.peek().as_plain_word() != Some("let") {
            return Ok(None);
        }
        let keyword = self.span();
        self.advance(); // consume 'let'
        self.end_unit(keyword)?;
        let (pattern_span, pattern) = self.parse_binder()?;
        if self.peek().as_plain_word() != Some("=") {
            return Err(self
                .glued_equals()
                .unwrap_or_else(|| self.error("expected `=` after the binding name in `let`")));
        }
        let equals = self.span();
        self.advance();
        self.end_unit(equals)?;
        // The RHS may start on the next line: `let x =\n  expr`.
        self.skip_newlines();
        self.require_continuation("the right-hand side of the `let` binding")?;
        let (value_span, value) = self.capture_span(Self::parse_chain)?;
        Ok(Some(Ast::Let {
            pattern: Spanned::new(pattern_span, pattern),
            value: Spanned::boxed(value_span, value),
        }))
    }

    /// A complete binder — a `let` LHS or one lambda parameter — with its
    /// span. The one place duplicate names are refused: a pattern binds all
    /// its names at once, so a repeat within it is ambiguous, whereas a
    /// repeat across curried parameters is ordinary shadowing.
    fn parse_binder(&mut self) -> Result<(Span, Pattern), ParseError> {
        let (span, pattern) = self.capture_span(Self::parse_pattern)?;
        if let Some(name) = pattern.duplicate_name() {
            return Err(ParseError::new(
                Some(span),
                format!("pattern binds `{name}` more than once"),
            ));
        }
        Ok((span, pattern))
    }

    /// A binding LHS or lambda parameter, and the pattern grammar's sole entry:
    /// list and record patterns recurse back here per element, so the one
    /// `nested()` guard bounds the whole recursion, and every pattern, nested
    /// or not, is a unit of the words rule.
    fn parse_pattern(&mut self) -> Result<Pattern, ParseError> {
        let (span, pattern) = self.capture_span(|p| p.nested(Self::parse_pattern_unit))?;
        self.end_unit(span)?;
        Ok(pattern)
    }

    /// One pattern, before the words rule is checked at its end.
    fn parse_pattern_unit(&mut self) -> Result<Pattern, ParseError> {
        match self.peek() {
            Token::LBracket => self.parse_pattern_inner(),
            tok if tok.as_plain_word() == Some("_") => {
                self.advance();
                Ok(Pattern::Wildcard)
            }
            Token::Word(Word::Plain(name)) if is_reserved(name) => {
                Err(self.error(crate::syntax::reserved_keyword_message(name)))
            }
            Token::Word(Word::Plain(name)) if lexer::is_ident(name) => {
                let name = name.clone();
                self.advance();
                Ok(Pattern::Name(name.into()))
            }
            _ => Err(self
                .glued_equals()
                .or_else(|| self.glued_field())
                .unwrap_or_else(|| {
                    self.error(
                        "expected a pattern: a name like `x`, `_` to ignore, \
                         or a destructuring `[a, b]` / `[host: h, port: p]`",
                    )
                })),
        }
    }

    /// The bash `x=5` where `let x = 5` is meant: a word with the `=` inside.
    fn glued_equals(&self) -> Option<ParseError> {
        let Token::Word(Word::Plain(word) | Word::Path(word)) = self.peek() else {
            return None;
        };
        (word.contains('=') && word != "=").then(|| {
            self.error(format!(
                "`{word}` is one word: `let` wants spaces around `=`, as in `let x = 5`"
            ))
        })
    }

    /// A record pattern's `field:x` written without the space after `:`.
    fn glued_field(&self) -> Option<ParseError> {
        let word = self.peek().as_plain_word()?;
        let (field, _) = word.split_once(':').filter(|(f, _)| lexer::is_ident(f))?;
        Some(self.glued_colon(&format!("`{field}`"), &format!("`[{field}: x]`")))
    }

    /// A colon after `key` that touches what follows it, so the lexer kept
    /// the two together.
    fn glued_colon(&self, key: &str, example: &str) -> ParseError {
        self.error(format!("the colon after {key} touches what follows it"))
            .with_hint(format!("put a space after the colon: {example}"))
    }

    fn parse_pattern_inner(&mut self) -> Result<Pattern, ParseError> {
        self.expect(&Token::LBracket)?;

        if self.eat(&Token::RBracket) {
            return Ok(Pattern::List {
                elems: vec![],
                rest: None,
            });
        }

        // Same key alphabet as a map literal minus the data keys, which a
        // pattern cannot bind through.
        let is_record = self.key_colon_here(KeyAlphabet::Label);

        if is_record {
            self.parse_record_pattern()
        } else {
            self.parse_list_pattern()
        }
    }

    fn parse_list_pattern(&mut self) -> Result<Pattern, ParseError> {
        let mut elems = Vec::new();
        let mut rest = None;

        self.parse_bracket_items(Bracketed::ListPattern, |p| {
            // `...name` is terminal: `SepFlow::Stop` is what forbids elements
            // after it.
            if p.eat(&Token::Spread) {
                p.attached(SPREAD_ATTACHES)?;
                let Token::Word(Word::Plain(name)) = p.peek().clone() else {
                    return Err(p
                        .error("`...` in a pattern needs a name after it")
                        .with_hint("name the rest: `[x, ...rest]`"));
                };
                if is_reserved(&name) {
                    return Err(p.error(crate::syntax::reserved_keyword_message(&name)));
                }
                if !lexer::is_ident(&name) {
                    return Err(p
                        .error("a rest pattern binds a plain name")
                        .with_hint("write a name after the dots, as in `...rest`"));
                }
                p.advance();
                let closes = |ahead| p.peek_at(ahead) == &Token::RBracket;
                if !(closes(0) || p.peek() == &Token::Comma && closes(1)) {
                    return Err(p
                        .error("`...rest` takes the remaining elements, so it comes last")
                        .with_hint("move it to the end: `[x, ...rest]`"));
                }
                rest = Some(name.into());
                return Ok(SepFlow::Stop);
            }
            elems.push(p.parse_pattern()?);
            if p.peek() == &Token::Pipe {
                return Err(p
                    .error("`|` does not split a list pattern")
                    .with_hint("bind the rest with `...`, as in `[head, ...rest]`"));
            }
            Ok(SepFlow::Cont)
        })?;

        Ok(Pattern::List { elems, rest })
    }

    fn parse_record_pattern(&mut self) -> Result<Pattern, ParseError> {
        let mut entries = Vec::new();

        self.parse_bracket_items(Bracketed::RecordPattern, |p| {
            let (key_span, key) = p.capture_span(Self::parse_static_key)?;
            // Parsed keys, not token spellings: `[a: x, 'a': y]` repeats and
            // `[a: [a: x]]` does not.  A record has one value per field, so a
            // repeated label is a mistake about the pattern, not about the
            // value it is matched against — and it needs no types to see.
            if entries.iter().any(|e: &FieldPattern| e.key == key) {
                return Err(ParseError::new(
                    Some(key_span),
                    format!("this pattern binds '{key}' twice"),
                )
                .with_hint(format!(
                    "a record has one value per field: keep whichever '{key}' you meant"
                )));
            }
            p.expect(&Token::Colon)?;
            let pattern = p.parse_pattern()?;
            entries.push(FieldPattern { key, pattern });
            Ok(SepFlow::Cont)
        })?;

        Ok(Pattern::Record(entries))
    }

    /// A written field name.
    fn parse_static_key(&mut self) -> Result<String, ParseError> {
        match self.peek().clone() {
            Token::Word(Word::Plain(k)) if lexer::is_ident(&k) => {
                self.advance();
                Ok(k)
            }
            Token::SingleQuoted(k) => {
                self.advance();
                Ok(k)
            }
            Token::DoubleQuoted(parts) => {
                let Some(key) = constant_string(&parts) else {
                    return Err(self.error("a pattern's key is written out; \"…$x…\" is computed"));
                };
                self.advance();
                Ok(key.to_owned())
            }
            Token::Tag(label) => Err(self.invalid_tag_key(&label)),
            _ => Err(self.error("expected a key").with_hint(
                "a key is a name, a 'quoted string' or a \"string\", as in `[name: x]`",
            )),
        }
    }

    fn invalid_tag_key(&self, label: &str) -> ParseError {
        self.error(format!(
            "`` `{label} `` names a variant, so it cannot be a key: a tag says \
             *which of* several alternatives, and a key says *which part of* one value"
        ))
        .with_hint(format!(
            "write the field as `{label}`, or, if these are the arms of a match, \
             write them as case $x [`{label}: {{ |p| … }}, …]"
        ))
    }

    /// A literal key: written name or computed string.
    fn parse_map_key(&mut self) -> Result<MapKeyForm, ParseError> {
        match self.peek().clone() {
            Token::DoubleQuoted(parts) if constant_string(&parts).is_none() => {
                Ok(MapKeyForm::Data(self.spanned(|p| {
                    let at = p.span();
                    p.advance();
                    Self::parse_interpolation_parts(&parts, at)
                })?))
            }
            Token::SingleQuoted(_) | Token::Tag(_) | Token::DoubleQuoted(_) => {
                Ok(MapKeyForm::Label(self.spanned(Self::parse_static_key)?))
            }
            Token::Word(Word::Plain(k)) if lexer::is_ident(&k) => {
                Ok(MapKeyForm::Label(self.spanned(Self::parse_static_key)?))
            }
            Token::Variable { name, .. } => Ok(MapKeyForm::Data(self.spanned(|p| {
                p.advance();
                Ok(Ast::Variable(name))
            })?)),
            Token::Word(Word::Plain(k)) if WordLiteral::classify(&k).is_some() => Err(self
                .error(format!(
                    "`{k}` is a number, and a key is a name or a string"
                ))
                .with_hint(format!("quote it: `'{k}': value`"))),
            _ => Err(self.error("expected a key").with_hint(
                "a key is a name, a 'quoted string', a \"string\" or `$var`, as in `[name: 1]`",
            )),
        }
    }

    /// primary = word | tag | block | collection
    ///
    /// The value grammar's `nested()` chokepoint.  Expressions and patterns
    /// guard their own prefixes too, at [`Self::parse_expr_operand`] and
    /// [`Self::parse_pattern`]; the lexer caps its delimiter nesting likewise.
    fn parse_primary(&mut self) -> Result<Ast, ParseError> {
        self.nested(|p| match p.peek() {
            Token::LBrace => p.parse_block(),
            Token::LBracket => p.parse_collection(),
            Token::LParen => p.parse_unit(),
            _ => p.parse_word(),
        })
    }

    /// `unit-literal = '(' ')'` — the whole of what `(` opens out here.  Parenthesised
    /// sub-expressions live in the arithmetic grammar of `$[…]` and nowhere else.
    fn parse_unit(&mut self) -> Result<Ast, ParseError> {
        self.expect(&Token::LParen)?;
        if self.eat(&Token::RParen) {
            return Ok(Ast::Unit);
        }
        Err(self.error(
            "parentheses group only inside `$[…]`; here `()` is the unit value. Did you \
             mean `$[…]` for arithmetic, or `!{…}` to run a command inline?",
        ))
    }

    /// An atom, and no atom touching it: the words rule.
    fn parse_atom(&mut self) -> Result<Ast, ParseError> {
        let (span, atom) = self.capture_span(Self::parse_atom_unchecked)?;
        self.end_unit(span)?;
        Ok(atom)
    }

    /// `atom = primary ('[' index-key ']')*`
    ///
    /// A run of postfix keys becomes one flat `Ast::Index`, never a nest of
    /// single-key ones.  `$(name)` marks the end of a name and takes none,
    /// forced or not.
    fn parse_atom_unchecked(&mut self) -> Result<Ast, ParseError> {
        let delimited = self.at_delimited_name();
        let (node_span, node) = self.capture_span(Self::parse_primary)?;
        if delimited {
            return Ok(node);
        }
        let mut new_keys = Vec::new();
        while self.peek() == &Token::LBracket && self.next_token_is_adjacent() {
            // Brackets included, so the caret underlines what the user wrote.
            let (span, k) = self.capture_span(|p| {
                p.advance();
                if p.peek() == &Token::RBracket {
                    return Err(p.error("an index needs a key: `$x[name]` or `$x[0]`"));
                }
                let k = p.parse_index_key()?;
                p.expect(&Token::RBracket)?;
                Ok(k)
            })?;
            new_keys.push(Spanned::new(span, k));
        }
        if new_keys.is_empty() {
            return Ok(node);
        }
        Ok(Ast::Index {
            target: Spanned::boxed(node_span, node),
            keys: new_keys,
        })
    }

    fn parse_index_key(&mut self) -> Result<IndexKey, ParseError> {
        match self.peek().clone() {
            _ if let Some(numeral) = self.signed_numeral() => Err(self.invalid_position(&numeral)),
            Token::Word(Word::Plain(word)) => {
                let key = match numeral::shape(&word) {
                    Some(Shape::Int) => IndexKey::Position(
                        word.parse::<usize>()
                            .map_err(|_| self.invalid_position(&word))?,
                    ),
                    Some(Shape::Float) => return Err(self.invalid_position(&word)),
                    None => IndexKey::Label(word),
                };
                self.advance();
                Ok(key)
            }
            Token::Word(Word::Path(word)) => Err(self
                .error("a path is not an index key; quote a field name")
                .with_hint(format!("quote it: `$r['{word}']`"))),
            Token::Word(Word::Tilde(path)) => Err(self
                .error("a tilde word is not an index key; quote a field name")
                .with_hint(format!("quote it: `$r['{}']`", path.to_literal()))),
            Token::SingleQuoted(label) => {
                self.advance();
                Ok(IndexKey::Label(label))
            }
            Token::DoubleQuoted(parts) => {
                let at = self.span();
                self.advance();
                Ok(match Self::parse_interpolation_parts(&parts, at)? {
                    Ast::Literal(label) => IndexKey::Label(label),
                    ast => IndexKey::Data(Box::new(ast)),
                })
            }
            Token::Tag(label) => Err(self.invalid_tag_key(&label)),
            _ => self.parse_word().map(|ast| IndexKey::Data(Box::new(ast))),
        }
    }

    fn invalid_position(&self, word: &str) -> ParseError {
        self.error(format!(
            "`{word}` is not a list position: a position is a whole number from 0, \
             as in `$xs[0]`"
        ))
        .with_hint(format!(
            "a field whose name is a number is quoted: `$r['{word}']`"
        ))
    }

    /// `$(name)` or `!$(name)` ahead.
    fn at_delimited_name(&self) -> bool {
        let at = self.pos + usize::from(self.peek() == &Token::Bang);
        matches!(
            self.tokens.get(at),
            Some(Lexeme {
                token: Token::Variable {
                    delimited: true,
                    ..
                },
                ..
            })
        )
    }

    /// The token `ahead` of the cursor starts an atom exactly at byte `end`.
    fn atom_starts_at(&self, ahead: usize, end: u32) -> bool {
        self.tokens
            .get(self.pos + ahead)
            .is_some_and(|l| is_atom_start(&l.token) && l.span.start == end)
    }

    /// Nothing separates the token at the cursor from the one after it.
    fn touches_next(&self) -> bool {
        let end = self.span().end;
        self.tokens
            .get(self.pos + 1)
            .is_some_and(|l| l.span.start == end)
    }

    /// The numeral the sign at the cursor spells with the word it touches,
    /// when the pair is one.  `$[…]` lexes every sign as an operator; where a
    /// value is due, one is not.
    fn signed_numeral(&self) -> Option<String> {
        let Token::Op(Operator::Binary(BinaryOp::Arith(sign @ (ArithOp::Add | ArithOp::Sub)))) =
            self.peek()
        else {
            return None;
        };
        let Token::Word(Word::Plain(word)) = self.peek_at(1) else {
            return None;
        };
        let numeral = format!("{sign}{word}");
        (self.touches_next() && numeral::shape(&numeral).is_some()).then_some(numeral)
    }

    /// An atom begins where `unit` ends.
    fn touches_after(&self, unit: Span) -> bool {
        self.atom_starts_at(0, unit.end)
    }

    /// The words rule, checked once at the end of a unit: nothing may begin
    /// where it ends.
    fn end_unit(&mut self, unit: Span) -> Result<(), ParseError> {
        if self.touches_after(unit) {
            return Err(self.touching(unit));
        }
        Ok(())
    }

    /// The atom ahead touches `first`.  The run is parsed rather than
    /// scanned, so `!{ a b }` and `[…]` inside it stay balanced; an error
    /// inside the run is reported instead.
    fn touching(&mut self, first: Span) -> ParseError {
        let mut run = || -> Result<ParseError, ParseError> {
            let (second, _) = self.capture_span(Self::parse_arg_unchecked)?;
            let mut last = second;
            while self.touches_after(last) {
                (last, _) = self.capture_span(Self::parse_arg_unchecked)?;
            }
            Ok(ParseError {
                kind: ParseErrorKind::Touching {
                    first,
                    second,
                    run: first.join(last),
                },
                ..ParseError::new(
                    Some(second),
                    "words touch: whitespace separates words, and nothing joins them",
                )
            })
        };
        run().unwrap_or_else(|e| e)
    }

    /// A marker (`^`, `...`, `!`) must touch what it marks.
    fn attached(&self, message: &str) -> Result<(), ParseError> {
        if self.next_token_is_adjacent() {
            Ok(())
        } else {
            Err(self.error(message))
        }
    }

    /// No gap since the previous token — what separates `$xs[0]` (an index)
    /// from `cmd $xs [0]` (a second argument).
    fn next_token_is_adjacent(&self) -> bool {
        let Some(Lexeme {
            span: prev_span, ..
        }) = self.tokens.get(self.pos.saturating_sub(1))
        else {
            return false;
        };
        let Some(Lexeme {
            span: next_span, ..
        }) = self.tokens.get(self.pos)
        else {
            return false;
        };
        prev_span.end == next_span.start
    }

    /// A redirect and its target, which is any atom: the checker decides
    /// which values name a file, as `> $paths[log]` does.
    fn parse_redirect(&mut self) -> Result<Redirect<Ast>, ParseError> {
        let op_span = self.span();
        match self.peek().clone() {
            Token::StderrToStdout => {
                self.advance();
                self.end_unit(op_span)?;
                Ok(Redirect::StderrToStdout)
            }
            Token::Redirect(op) => {
                self.advance();
                if self.at_cmd_end() || self.at_redirect() {
                    return Err(ParseError::new(Some(op_span), redirect_needs_a_target(op)));
                }
                let (target_span, target) = self.capture_span(Self::parse_atom)?;
                let redirect = redirect_word(op, target);
                if let Redirect::Stdin(StdinSource::Here(Ast::Word(w))) = &redirect {
                    let message = match w {
                        Word::Plain(_) => crate::syntax::NO_HEREDOCS,
                        Word::Path(_) | Word::Tilde(_) => {
                            "`<<` feeds a string to stdin, not a file: \
                             to read a file into stdin, use `< path`"
                        }
                    };
                    return Err(ParseError::new(Some(target_span), message));
                }
                Ok(redirect)
            }
            _ => Err(self.error("expected a redirect")),
        }
    }

    /// One redirect, bound into `into`; a clash is reported at the whole
    /// second redirect.
    fn parse_redirect_into(&mut self, into: &mut Redirects<Ast>) -> Result<(), ParseError> {
        let (span, redirect) = self.capture_span(Self::parse_redirect)?;
        into.bind(redirect)
            .map_err(|m| ParseError::new(Some(span), m))
    }

    fn at_redirect(&self) -> bool {
        matches!(self.peek(), Token::Redirect(_) | Token::StderrToStdout)
    }

    /// arg = atom | '...' atom
    ///
    /// The [`Ast::Spread`] node tells the elaborator to splice `x`'s elements
    /// into the argument list; `[...x]` is a literal and stays one argument.
    fn parse_arg(&mut self) -> Result<Ast, ParseError> {
        self.arg_of(Self::parse_atom)
    }

    /// [`Self::parse_arg`] without the words rule on its atom, which
    /// [`Self::touching`] needs to read the run it refuses.
    fn parse_arg_unchecked(&mut self) -> Result<Ast, ParseError> {
        self.arg_of(Self::parse_atom_unchecked)
    }

    fn arg_of(
        &mut self,
        atom: fn(&mut Self) -> Result<Ast, ParseError>,
    ) -> Result<Ast, ParseError> {
        if self.eat(&Token::Spread) {
            if self.at_cmd_end() {
                return Err(ParseError::new(
                    Some(self.prev_byte_span()),
                    SPREAD_NEEDS_A_VALUE,
                ));
            }
            self.attached(SPREAD_ATTACHES)?;
            let (span, inner) = self.capture_span(atom)?;
            Ok(Ast::Spread(Spanned::boxed(span, inner)))
        } else {
            atom(self)
        }
    }

    fn parse_head(&mut self) -> Result<Head, ParseError> {
        if self.eat(&Token::Caret) {
            let caret = self.prev_byte_span();
            self.attached("`^` attaches to the name it marks: write `^ls`")?;
            return match self.peek().clone() {
                Token::Word(Word::Plain(name)) => {
                    self.advance();
                    self.end_unit(caret.join(self.prev_byte_span()))?;
                    Ok(Head::ExternalName(name))
                }
                Token::Word(Word::Path(_) | Word::Tilde(_)) => {
                    Err(self.error("`^` takes a bare command name, not a path"))
                }
                _ => Err(self.error("expected a bare command name after `^`")),
            };
        }
        // `$[…]` is a value wherever it stands, whatever it unboxes to.
        if matches!(self.peek(), Token::Expr(_)) {
            return Ok(Head::Value(Box::new(self.parse_atom()?)));
        }
        if let Some(error) = self.shell_assignment() {
            return Err(error);
        }
        // A literal word (`42`, `true`) and a lone `~` are values too.
        Ok(match self.parse_atom()? {
            Ast::Word(Word::Path(s)) => Head::Path(s),
            Ast::Word(Word::Plain(s)) if WordLiteral::classify(&s).is_none() => Head::Bare(s),
            Ast::Word(Word::Tilde(path)) if path.suffix.is_some() => Head::TildePath(path),
            other => Head::Value(Box::new(other)),
        })
    }

    /// The shell's `x=5` or `X=1 cmd` written as a command head, which would
    /// run a program of that name: no program has one, and `^` still reaches it.
    fn shell_assignment(&self) -> Option<ParseError> {
        let Token::Word(Word::Plain(word) | Word::Path(word)) = self.peek() else {
            return None;
        };
        let (name, value) = word.split_once('=').filter(|(n, _)| lexer::is_ident(n))?;
        let text = crate::syntax::quote::quote_word(value);
        let bound: &str = if value.is_empty() { &text } else { value };
        Some(
            self.error(format!(
                "`{word}` is the shell's assignment, and here it would run a program named `{word}`"
            ))
            .with_hint(format!(
                "bind a value with `let {name} = {bound}`; to set an environment variable \
                 for one command, write `within [env: [:, {name}: {text}]] {{ cmd }}`"
            )),
        )
    }

    /// command = head (arg | redir)*
    fn parse_command(&mut self) -> Result<(Ast, Redirects<Ast>), ParseError> {
        if self.at_redirect() {
            return Err(self.error("redirect must follow a command"));
        }
        let headless = match self.peek() {
            Token::Pipe if self.peek_at(1) == &Token::Pipe => Some(NO_OR_OR),
            Token::Pipe => Some("a pipeline needs a command before `|`"),
            Token::Question => Some("`?` needs a command before it to fall back from"),
            _ => None,
        };
        if let Some(message) = headless {
            return Err(self.error(message));
        }
        let head = self.spanned(Self::parse_head)?;
        let mut args: Vec<Spanned<Ast>> = Vec::new();
        let mut redirects = Redirects::default();
        while !self.at_cmd_end() {
            if self.at_redirect() {
                self.parse_redirect_into(&mut redirects)?;
            } else {
                args.push(self.spanned(Self::parse_arg)?);
            }
        }

        // A value head with nothing applied sheds the `Ast::Call` wrapper,
        // so downstream passes see the value itself.
        if args.is_empty()
            && let Head::Value(value) = head.item
        {
            return Ok((*value, redirects));
        }
        Ok((Ast::Call { head, args }, redirects))
    }

    /// Byte span of the last consumed token — where the production that just
    /// finished ends.  Falls back to the current one at input start.
    fn prev_byte_span(&self) -> Span {
        self.tokens
            .get(self.pos.saturating_sub(1))
            .map_or_else(|| self.span(), |l| l.span)
    }

    /// End of a command's argument list: a statement end, or the `?` / `|`
    /// that hands the result to the next arm or stage.
    fn at_cmd_end(&self) -> bool {
        self.at_stmt_end() || self.peek() == &Token::Question || self.peek() == &Token::Pipe
    }

    /// word = WORD | sign WORD | QUOTED | INTERP | deref | force | expr-block
    fn parse_word(&mut self) -> Result<Ast, ParseError> {
        match self.peek().clone() {
            _ if let Some(numeral) = self.signed_numeral() => {
                self.advance();
                self.advance();
                Ok(Ast::Word(Word::Plain(numeral)))
            }
            Token::Word(w) => {
                self.advance();
                Ok(Ast::Word(w))
            }
            Token::SingleQuoted(s) => {
                self.advance();
                Ok(Ast::Literal(s))
            }
            Token::DoubleQuoted(parts) => {
                let at = self.span();
                self.advance();
                Self::parse_interpolation_parts(&parts, at)
            }
            Token::Variable { name, .. } => {
                self.advance();
                Ok(Ast::Variable(name))
            }
            Token::Expr(tokens) => {
                let at = self.span();
                self.advance();
                parse_expr_block(tokens, at)
            }
            Token::Caret => Err(self.error("`^name` stands only at the head of a command")),
            Token::Colon => Err(self.stray_colon()),
            Token::Bang => self.parse_bang(),
            Token::Tag(label) => {
                self.advance();
                let payload = if self.at_tag_payload_end() {
                    None
                } else {
                    let (payload_span, p) = self.capture_span(Self::parse_atom)?;
                    Some(Spanned::boxed(payload_span, p))
                };
                Ok(Ast::Tag { label, payload })
            }
            found => Err(self.error(format!("expected a value, found {found}"))),
        }
    }

    /// A `:` where a value belongs: a `key: value` entry outside `[ ]`, or
    /// one whose key is missing — and, as in `echo name: 1`, perhaps text.
    fn stray_colon(&self) -> ParseError {
        let key = match self.pos.checked_sub(1).map(|i| &self.tokens[i].token) {
            Some(Token::Word(Word::Plain(k))) if lexer::is_ident(k) => Some(k),
            _ => None,
        };
        let hint = match key {
            Some(k) => format!("for a record, write `[{k}: …]`; for text, quote it: `'{k}:'`"),
            None => {
                "write a key before it, as in `[name: 1]`, or quote a literal colon: `':'`".into()
            }
        };
        self.error("`:` stands only between a key and its value, inside `[ ]`")
            .with_hint(hint)
    }

    /// Separators, closers, and `$[…]`'s operators other than a numeral's
    /// sign, at which a backtick tag stays nullary.  It is otherwise greedy:
    /// anything value-shaped after it becomes the payload.
    fn at_tag_payload_end(&self) -> bool {
        match self.peek() {
            Token::Op(_) => self.signed_numeral().is_none(),
            tok => matches!(
                tok,
                Token::Newline
                    | Token::Semi
                    | Token::Eof
                    | Token::RBrace
                    | Token::RBracket
                    | Token::RParen
                    | Token::Pipe
                    | Token::Question
                    | Token::Comma
                    | Token::Colon
                    | Token::Spread
                    | Token::Redirect(_)
                    | Token::StderrToStdout
            ),
        }
    }

    /// force = '!' variable index* | '!' primary — both callers leave the `!`
    /// for us, so the span starts there.
    ///
    /// A dereference reaches over its keys, so `!$p[tail]` forces the field
    /// that `$p[tail]` names.  Any other primary is forced first: leaving its
    /// postfix `[k]` to the enclosing `parse_atom` makes `!{cmd}[k]` select
    /// from the forced result.
    fn parse_bang(&mut self) -> Result<Ast, ParseError> {
        let (span, inner) = self.capture_span(|p| {
            let bang = p.span();
            p.advance(); // consume `!`
            if !(is_atom_start(p.peek()) && p.next_token_is_adjacent()) {
                return Err(ParseError::new(
                    Some(bang),
                    "`!` forces the block or variable it touches, as in `!{…}` or `!$f`",
                )
                .with_hint("a `!` that is text is quoted with its word: `'hello!'`"));
            }
            if matches!(p.peek(), Token::Variable { .. }) {
                p.parse_atom_unchecked()
            } else {
                p.parse_primary()
            }
        })?;
        Ok(Ast::Force(Spanned::boxed(span, inner)))
    }

    /// block = '{' program '}' | '{' '|' pattern+ '|' program '}'
    fn parse_block(&mut self) -> Result<Ast, ParseError> {
        self.expect(&Token::LBrace)?;
        if self.peek() == &Token::Newline && self.peek_at(1) == &Token::Pipe {
            self.advance();
            return Err(self.error(
                "a function's parameters open on the same line as `{`: \
                 write `{ |x|` and break the line after it",
            ));
        }
        if self.eat(&Token::Pipe) {
            let mut params: Vec<Spanned<Pattern>> = Vec::new();
            while self.peek() != &Token::Pipe {
                if self.at_stmt_end() {
                    return Err(self.error("expected `|` to close the parameter list: `{ |x| … }`"));
                }
                let (sp, p) = self.parse_binder()?;
                params.push(Spanned::new(sp, p));
            }
            self.expect(&Token::Pipe)?;
            if params.is_empty() {
                return Err(
                    self.error("lambda requires at least one parameter: use { } for thunks")
                );
            }
            let body = self.parse_program()?;
            self.expect(&Token::RBrace)?;
            if params.len() == 1 {
                Ok(Ast::Lambda {
                    param: params.remove(0),
                    body,
                })
            } else {
                // Curry: { |x y z| body } → { |x| { |y| { |z| body } } }.  The
                // synthetic wrapper statements borrow the real body's span, so
                // a diagnostic inside them still lands on user code.
                let synth_span: Option<Span> = body
                    .first()
                    .and_then(|s| s.span)
                    .or_else(|| Some(self.span()));
                let mut result = Ast::Lambda {
                    param: params.pop().unwrap(),
                    body,
                };
                while let Some(p) = params.pop() {
                    result = Ast::Lambda {
                        param: p,
                        body: vec![Spanned::with_span(synth_span, result)],
                    };
                }
                Ok(result)
            }
        } else {
            let body = self.parse_program()?;
            self.expect(&Token::RBrace)?;
            Ok(Ast::Block(body))
        }
    }

    /// Written keys make a record; a computed key or `[:,` makes a map.
    fn parse_collection(&mut self) -> Result<Ast, ParseError> {
        self.expect(&Token::LBracket)?;

        if self.eat(&Token::RBracket) {
            return Ok(Ast::List(vec![]));
        }
        let initial = if self.eat(&Token::Colon) {
            if self.eat(&Token::RBracket) {
                return Ok(Ast::Map(vec![]));
            }
            if !self.eat(&Token::Comma) {
                return Err(self.error(
                    "`[:]` is the empty map; a map on keys written out opens with `[:,`, \
                     as in `[:, a: 1, b: 2]`",
                ));
            }
            if self.peek() == &Token::RBracket {
                return Err(self.error("write [:] for the empty map"));
            }
            Literal::Map(Vec::new())
        } else {
            Literal::List(Vec::new())
        };

        let mut items = Vec::new();
        self.parse_bracket_items(Bracketed::Collection, |p| {
            items.push(p.parse_collection_item()?);
            Ok(SepFlow::Cont)
        })?;
        items
            .into_iter()
            .try_fold(initial, Literal::push)?
            .into_ast()
    }

    /// item = '...' atom | mapkey ':' atom | atom
    fn parse_collection_item(&mut self) -> Result<CollectionItem, ParseError> {
        if self.eat(&Token::Spread) {
            self.attached(SPREAD_ATTACHES)?;
            return Ok(CollectionItem::Spread(self.parse_entry_value()?));
        }
        if self.key_colon_here(KeyAlphabet::Data) {
            let key = self.parse_map_key()?;
            self.expect(&Token::Colon)?;
            if matches!(self.peek(), Token::Comma | Token::RBracket) {
                return Err(ParseError::new(
                    Some(self.prev_byte_span()),
                    "this key has no value after its `:`",
                )
                .with_hint("write the value after the `:`, as in `[name: 1]`"));
            }
            return Ok(CollectionItem::Entry {
                key,
                value: self.parse_entry_value()?,
            });
        }
        if let Token::Word(Word::Plain(word)) = self.peek()
            && let Some(key) = word.strip_suffix(':')
            && self.touches_next()
        {
            return Err(self.glued_colon(&format!("`{key}`"), &format!("`{key}: value`")));
        }
        Ok(CollectionItem::Elem(self.parse_entry_value()?))
    }

    /// An entry is one atom: a command written as one — arguments, a pipe, a
    /// `?` or a redirect after its first value — is refused with the readings
    /// it may have meant.
    fn parse_entry_value(&mut self) -> Result<Spanned<Ast>, ParseError> {
        let first = self.pos;
        let (head, value) = self.capture_span(Self::parse_atom)?;
        if !continues_command(self.peek()) {
            return Ok(Spanned::new(head, value));
        }
        let entry = head.join(self.entry_end());
        Err(ParseError {
            kind: ParseErrorKind::EntryRuns {
                entry,
                head,
                reading: EntryReading::of(&self.tokens[first].token),
            },
            ..ParseError::new(
                Some(entry),
                "an entry is one value, and `,` separates entries",
            )
        })
    }

    /// The last token before the next `,` or `]` at the cursor's depth.
    fn entry_end(&self) -> Span {
        let mut depth = 0usize;
        let mut last = self.prev_byte_span();
        for l in &self.tokens[self.pos..] {
            match l.token {
                Token::LBracket | Token::LBrace | Token::LParen => depth += 1,
                Token::RBracket | Token::RBrace | Token::RParen | Token::Comma | Token::Eof
                    if depth == 0 =>
                {
                    break;
                }
                Token::RBracket | Token::RBrace | Token::RParen => depth -= 1,
                _ => {}
            }
            last = l.span;
        }
        last
    }

    /// In patterns, tags and spliced strings reach `parse_static_key` for refusal.
    fn key_colon_here(&self, alphabet: KeyAlphabet) -> bool {
        let at = |i: usize| self.tokens.get(self.pos + i).map(|l| &l.token);
        let is_key = match at(0) {
            Some(
                Token::Word(Word::Plain(_))
                | Token::SingleQuoted(_)
                | Token::Tag(_)
                | Token::DoubleQuoted(_),
            ) => true,
            Some(Token::Variable { .. }) => alphabet == KeyAlphabet::Data,
            _ => false,
        };
        is_key && matches!(at(1), Some(Token::Colon))
    }

    /// Lower the segments of a double-quoted string.  A splice is the tokens
    /// it would be outside the string, and parses as the same atom; their
    /// spans still address the outer source.
    fn parse_interpolation_parts(
        parts: &[Spanned<StringPart>],
        at: Span,
    ) -> Result<Ast, ParseError> {
        if let Some(s) = constant_string(parts) {
            return Ok(Ast::Literal(s.to_owned()));
        }

        let mut ast_parts = Vec::new();
        for part in parts {
            let segment = match &part.item {
                StringPart::Literal(s) => Ast::Literal(s.clone()),
                StringPart::Splice(tokens) => Self::run_complete(
                    tokens.clone(),
                    part.span.unwrap_or(at),
                    trailing_input,
                    Self::parse_atom,
                )?,
            };
            ast_parts.push(Spanned::with_span(part.span, segment));
        }

        Ok(Ast::Interpolation(ast_parts))
    }

    // ── Expression blocks (Pratt parser) ────────────────────────────

    /// Precedence-climbing loop over [`Token::Op`]s, the tokens the lexer emits
    /// for operators inside `$[…]` and nowhere else.  It needs no depth guard
    /// of its own: every depth-growing recursion bottoms out in
    /// [`Self::parse_expr_operand`], and the binary right-hand side is bounded
    /// by the precedence ladder.
    fn parse_expr_prec(&mut self, min_prec: u8) -> Result<Spanned<Box<Ast>>, ParseError> {
        let start = self.span();
        let (span, first) = self.capture_span(Self::parse_expr_operand)?;
        let mut left = Spanned::boxed(span, first);

        while let Token::Op(op) = *self.peek()
            && precedence(op) >= min_prec
        {
            if let Some(error) = self.test_comparison() {
                return Err(error);
            }
            let at = self.span();
            self.advance(); // consume operator token
            if self.peek() == &Token::Eof {
                return Err(ParseError::new(
                    Some(at),
                    format!("`{op}` needs an operand on its right"),
                ));
            }
            let right = self.parse_expr_prec(precedence(op) + 1)?;
            let node = match op {
                Operator::And => Ast::And(left, right),
                Operator::Or => Ast::Or(left, right),
                Operator::Binary(o) => {
                    if !matches!(o, BinaryOp::Eq(_)) {
                        numeric_operand(&left)?;
                        numeric_operand(&right)?;
                    }
                    Ast::Binary(left, o, right)
                }
            };
            left = Spanned::boxed(start.join(self.prev_byte_span()), node);
        }
        if let Some((word, op)) = word_connective(self.peek()) {
            return Err(self.error(format!(
                "`{word}` is not an operator: `$[…]` writes it `{op}`"
            )));
        }
        Ok(left)
    }

    /// test(1)'s `-lt` and kin, which `$[…]` lexes as `-` touching a word.
    fn test_comparison(&self) -> Option<ParseError> {
        let Token::Op(Operator::Binary(BinaryOp::Arith(ArithOp::Sub))) = self.peek() else {
            return None;
        };
        let Some(Lexeme {
            token: Token::Word(Word::Plain(word)),
            span,
        }) = self.tokens.get(self.pos + 1)
        else {
            return None;
        };
        let ral = match word.as_str() {
            "eq" => "==",
            "ne" => "!=",
            "lt" => "<",
            "le" => "<=",
            "gt" => ">",
            "ge" => ">=",
            _ => return None,
        };
        self.touches_next().then(|| {
            ParseError::new(
                Some(self.span().join(*span)),
                format!("`-{word}` is test(1)'s comparison: `$[…]` writes it `{ral}`"),
            )
        })
    }

    /// The prefix operator `name`, at `at`, has its operand ahead.
    fn operand_after(&self, at: Span, name: &str) -> Result<(), ParseError> {
        if self.peek() == &Token::Eof {
            return Err(ParseError::new(
                Some(at),
                format!("`{name}` needs an operand"),
            ));
        }
        Ok(())
    }

    /// operand = '(' expr ')' | '-' operand | 'not' operand | atom
    ///
    /// The expression grammar's `nested()` chokepoint: parenthesised
    /// sub-expressions and the unary prefixes both come back here, so this
    /// guard bounds every depth-growing path inside `$[…]`.  An operand is
    /// any atom — the typechecker, not the parser, says which values `+`
    /// or `==` accept.
    fn parse_expr_operand(&mut self) -> Result<Ast, ParseError> {
        self.nested(|p| match p.peek().clone() {
            // `()` is the unit literal, an atom; anything else `(` opens
            // here is a grouped sub-expression.
            Token::LParen if p.peek_at(1) != &Token::RParen => {
                let (span, expr) = p.capture_span(|p| {
                    p.advance();
                    let expr = p.parse_expr_prec(0)?;
                    p.expect(&Token::RParen)?;
                    Ok(expr)
                })?;
                p.end_unit(span)?;
                Ok(*expr.item)
            }
            _ if p.signed_numeral().is_some() => p.parse_atom(),
            Token::Op(Operator::Binary(BinaryOp::Arith(ArithOp::Sub))) => {
                let minus = p.span();
                p.advance();
                p.operand_after(minus, "-")?;
                let (span, inner) = p.capture_span(Self::parse_expr_operand)?;
                let inner = Spanned::boxed(span, inner);
                numeric_operand(&inner)?;
                Ok(Ast::Negate(inner))
            }
            Token::Word(Word::Plain(s)) if s == "not" => {
                let word = p.span();
                p.advance();
                p.end_unit(word)?;
                p.operand_after(word, "not")?;
                // An operand, not an expression: `not` binds tighter than
                // every binary operator, so `not $x == 0` is `(not $x) == 0`.
                let (span, inner) = p.capture_span(Self::parse_expr_operand)?;
                Ok(Ast::Not(Spanned::boxed(span, inner)))
            }
            Token::Op(op) => Err(p.error(format!(
                "`{op}` is an operator and needs an operand on each side"
            ))),
            _ => p.parse_atom(),
        })
    }
}

/// Attach the operand to its stream.
fn redirect_word<T>(op: RedirectOp, word: T) -> Redirect<T> {
    match op {
        RedirectOp::Read => Redirect::Stdin(StdinSource::File(word)),
        RedirectOp::HereString => Redirect::Stdin(StdinSource::Here(word)),
        RedirectOp::Stdout(mode) => Redirect::Stdout(mode, word),
        // Stderr streams: staging diagnostics for an atomic commit would
        // withhold them until the frame settles.
        RedirectOp::Stderr(mode) => Redirect::Stderr(
            match mode {
                WriteMode::Write => WriteMode::Stream,
                other => other,
            },
            word,
        ),
    }
}

/// What a word-taking redirect is missing when nothing follows it.
fn redirect_needs_a_target(op: RedirectOp) -> String {
    let wants = match op {
        RedirectOp::Stdout(_) | RedirectOp::Stderr(_) => "a file to write to",
        RedirectOp::Read => "a file to read",
        RedirectOp::HereString => "a string to feed",
    };
    format!("`{op}` needs {wants}")
}

/// A bare non-numeral word is a string in `$[…]` as everywhere, so under an
/// operator that wants numbers it is a certain type error — and almost always
/// a dropped `$`.  Refused here so the error can say so; `==` and `!=` accept
/// strings and are exempt.
fn numeric_operand(operand: &Spanned<Box<Ast>>) -> Result<(), ParseError> {
    match &*operand.item {
        Ast::Word(Word::Plain(w)) if WordLiteral::classify(w).is_none() => Err(ParseError::new(
            operand.span,
            if lexer::is_ident(w) {
                format!("`{w}` is the string '{w}' here, not a number: did you mean `${w}`?")
            } else if let Some(mantissa) = exponent_only(w) {
                format!(
                    "`{w}` is the string '{w}' here, not a number; a float needs a point: write `{mantissa}.0{}`",
                    &w[mantissa.len()..]
                )
            } else {
                format!("`{w}` is the string '{w}' here, not a number")
            },
        )),
        _ => Ok(()),
    }
}

/// The integer mantissa of an exponent-only spelling such as `1e5`.
fn exponent_only(w: &str) -> Option<&str> {
    let (n, Shape::Int) = numeral::prefix(w)? else {
        return None;
    };
    let (mantissa, exp) = w.split_at(n);
    let digits = exp.strip_prefix(['e', 'E'])?.trim_start_matches(['+', '-']);
    (!digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit())).then_some(mantissa)
}

/// Binding power, low to high: `||`, `&&`, comparison, add/sub, mul/div/mod.
/// The unary prefixes bind tighter than all of these.
fn precedence(op: Operator) -> u8 {
    match op {
        Operator::Or => 1,
        Operator::And => 2,
        Operator::Binary(BinaryOp::Eq(_) | BinaryOp::Compare(_)) => 3,
        Operator::Binary(BinaryOp::Arith(ArithOp::Add | ArithOp::Sub)) => 4,
        Operator::Binary(BinaryOp::Arith(ArithOp::Mul | ArithOp::Div | ArithOp::Mod)) => 5,
    }
}

const NO_OR_OR: &str = "ral has no `||`: `a ? b` runs `b` when `a` fails; inside \
     `$[…]`, `||` is the Boolean connective";

const SPREAD_ATTACHES: &str = "`...` attaches to the value it spreads: write `...$xs`";

const SPREAD_NEEDS_A_VALUE: &str = "`...` spreads the value after it: write `...$xs`";

/// An entry without a key among entries with one.
fn unkeyed_entry(at: Option<Span>) -> ParseError {
    ParseError::new(at, "this entry has no key, but others in the same `[ ]` do")
        .with_hint("give it one, as in `name: value`, or drop every key to make a list")
}

/// A bracket literal as its items arrive. Each item lifts it to at least its
/// own kind along list < record < map, so no item meets a kind already ruled out.
enum Literal {
    List(Vec<ListElem>),
    Record(Vec<RecordEntry>),
    Map(Vec<MapEntry>),
}

impl Literal {
    fn push(self, item: CollectionItem) -> Result<Self, ParseError> {
        match (self, item) {
            (Self::List(mut elems), CollectionItem::Elem(a)) => {
                elems.push(ListElem::Single(a));
                Ok(Self::List(elems))
            }
            (Self::List(mut elems), CollectionItem::Spread(a)) => {
                elems.push(ListElem::Spread(a));
                Ok(Self::List(elems))
            }
            (Self::List(elems), entry @ CollectionItem::Entry { .. }) => {
                let items = elems
                    .into_iter()
                    .map(|elem| match elem {
                        ListElem::Spread(a) => Ok(RecordEntry::Spread(a)),
                        ListElem::Single(a) => Err(unkeyed_entry(a.span)),
                    })
                    .collect::<Result<_, _>>()?;
                Self::Record(items).push(entry)
            }
            (Self::Record(mut items), CollectionItem::Spread(a)) => {
                items.push(RecordEntry::Spread(a));
                Ok(Self::Record(items))
            }
            (
                Self::Record(mut items),
                CollectionItem::Entry {
                    key: MapKeyForm::Label(key),
                    value,
                },
            ) => {
                items.push(RecordEntry::Field { key, value });
                Ok(Self::Record(items))
            }
            (Self::Record(items), entry @ CollectionItem::Entry { .. }) => {
                let entries = items
                    .into_iter()
                    .map(|item| match item {
                        RecordEntry::Spread(a) => MapEntry::Spread(a),
                        RecordEntry::Field { key, value } => MapEntry::Entry {
                            key: key.map(Ast::Literal),
                            value,
                        },
                    })
                    .collect();
                Self::Map(entries).push(entry)
            }
            (Self::Record(_) | Self::Map(_), CollectionItem::Elem(a)) => Err(unkeyed_entry(a.span)),
            (Self::Map(mut entries), CollectionItem::Spread(a)) => {
                entries.push(MapEntry::Spread(a));
                Ok(Self::Map(entries))
            }
            (Self::Map(mut entries), CollectionItem::Entry { key, value }) => {
                entries.push(map_entry(key, value));
                Ok(Self::Map(entries))
            }
        }
    }

    /// Read against the bracket's *final* classification, never while it is
    /// being built: `push` walks list → record → map, so `[...[:], ...[:], x:
    /// 1, $k: 2]` is a map and its two spreads are entries, not bases.
    fn into_ast(self) -> Result<Ast, ParseError> {
        match self {
            Self::List(elems) => Ok(Ast::List(elems)),
            Self::Record(entries) => record_literal(entries),
            Self::Map(entries) => Ok(Ast::Map(entries)),
        }
    }
}

/// A record literal with a spread is an *update* of one base: `[...$r, k: v]`
/// replaces the fields `r` has.  Two bases would be a merge, and which of two
/// unknown remainders wins is a question the literal cannot answer; a spread
/// after a field would read as though the field came first.  Shared with a
/// form's option bracket, whose entries are a record's too.
fn record_literal(entries: Vec<RecordEntry>) -> Result<Ast, ParseError> {
    let mut spreads = entries.iter().enumerate().filter_map(|(i, e)| match e {
        RecordEntry::Spread(a) => Some((i, a)),
        RecordEntry::Field { .. } => None,
    });
    let first = spreads.next();
    if let Some((_, second)) = spreads.next() {
        return Err(ParseError::new(
            second.span,
            "a record can be written over one other record, not two",
        )
        .with_hint(
            "write out the fields you need from this one, as in \
             `[...$base, y: $other[y]]`, or merge them in a block",
        ));
    }
    if let Some((i, spread)) = first
        && i > 0
    {
        return Err(
            ParseError::new(spread.span, "a record's spread comes first")
                .with_hint("move it before the fields: `[...$r, k: v]`"),
        );
    }
    Ok(Ast::Record(entries))
}

fn constant_string(parts: &[Spanned<StringPart>]) -> Option<&str> {
    match parts {
        [] => Some(""),
        [
            Spanned {
                item: StringPart::Literal(s),
                ..
            },
        ] => Some(s),
        _ => None,
    }
}

fn map_entry(key: MapKeyForm, value: Spanned<Ast>) -> MapEntry {
    MapEntry::Entry {
        key: key.into_ast(),
        value,
    }
}

impl MapKeyForm {
    fn into_ast(self) -> Spanned<Ast> {
        match self {
            Self::Label(key) => key.map(Ast::Literal),
            Self::Data(key) => key,
        }
    }
}

/// What a token the parse never reached means for a whole program or a
/// string splice.
fn trailing_input(found: &Token) -> String {
    // `parse_program` stops at `}` without consuming it, so a leftover one
    // means an unmatched brace — which may sit mid-program, where "trailing
    // input" would be doubly false.
    if *found == Token::RBrace {
        return "unmatched `}`: no enclosing block is open".into();
    }
    format!("trailing input: unexpected {found} after the parse completed")
}

/// Parse the pre-lexed body of `$[…]` as one expression.  `at` is the `$[…]`
/// token itself, the only span an empty body can be reported against.
fn parse_expr_block(tokens: Vec<Lexeme>, at: Span) -> Result<Ast, ParseError> {
    if tokens.is_empty() {
        return Err(ParseError::new(
            Some(at),
            "`$[…]` holds an expression: `$[1 + 2]`, `$[$n > 0]`",
        ));
    }
    Parser::run_complete(
        tokens,
        at,
        |found| format!("expected an operator before {found}: `$[…]` holds one expression"),
        |p| Ok(*p.parse_expr_prec(0)?.item),
    )
}

/// A connective spelled as a word, and the operator `$[…]` writes for it.
fn word_connective(found: &Token) -> Option<(&str, &'static str)> {
    match found.as_plain_word()? {
        word @ "and" => Some((word, "&&")),
        word @ "or" => Some((word, "||")),
        _ => None,
    }
}

/// What may follow a command's first word: an argument, or what hands its
/// result on.
fn continues_command(tok: &Token) -> bool {
    is_atom_start(tok)
        || matches!(
            tok,
            Token::Pipe | Token::Question | Token::Redirect(_) | Token::StderrToStdout
        )
}

/// The tokens an atom may begin with.
fn is_atom_start(tok: &Token) -> bool {
    matches!(
        tok,
        Token::Word(_)
            | Token::SingleQuoted(_)
            | Token::DoubleQuoted(_)
            | Token::Variable { .. }
            | Token::Expr(_)
            | Token::Bang
            | Token::Tag(_)
            | Token::LBrace
            | Token::LBracket
            | Token::LParen
            | Token::Spread
    )
}

/// The words that open a stage and take what follows them: no atom may touch
/// one.
fn is_stage_keyword(word: &str) -> bool {
    matches!(word, "return" | "if" | "case" | "else" | "elsif") || CONTROL_OPERATORS.contains(&word)
}

/// The words that begin a statement of their own, which no value can be.
fn begins_statement(word: &str) -> bool {
    matches!(word, "if" | "case" | "let") || CONTROL_OPERATORS.contains(&word)
}

/// Names no binding may take: a keyword by [`crate::syntax::is_keyword`], or a
/// value literal.  A `^name` head never reaches a pattern, so `^try` still
/// resolves through PATH.
fn is_reserved(s: &str) -> bool {
    crate::syntax::is_keyword(s) || matches!(s, "true" | "false")
}

/// A literal's key before its entry is built: a label, which a record may
/// hold, or data (`"…"`, `$name`), which makes the literal a map.
enum MapKeyForm {
    Label(Spanned<String>),
    Data(Spanned<Ast>),
}

/// One item of a bracketed literal, read before the literal's shape is known.
enum CollectionItem {
    Spread(Spanned<Ast>),
    Elem(Spanned<Ast>),
    Entry {
        key: MapKeyForm,
        value: Spanned<Ast>,
    },
}

// ── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests;
