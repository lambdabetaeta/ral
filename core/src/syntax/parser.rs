//! Recursive-descent parser: [`crate::syntax::lexer`] tokens → AST.
//!
//! The grammar is statement-oriented: a program is statements separated by
//! newlines or `;`; a statement is a `let` binding or a `?`-chain of
//! `|`-pipelines; a stage is `return`, `if`, `case`, a control operator, or a
//! command.  Newlines bend around continuations — freely either side of `|`
//! and `?`, any number after a binder's `=` — and inside `[…]` the lexer drops
//! them.
//!
//! Each [`Stmt`] carries its token span for elaboration. `$[…]` uses a Pratt
//! sub-parser over the lexed tokens, with ordinary value atoms as operands.

use crate::data::Finite;
use crate::source::{Span, Spanned};
use crate::syntax::ast::{
    Ast, CaseArm, Head, IfBranch, IndexKey, Operand, Options, ScopeAst, Stmt, Word,
};
use crate::syntax::lexer::{self, LexError, LexErrorKind, Lexeme, Operator, StringPart, Token};
use crate::syntax::numeral::{self, Shape};
use crate::syntax::{
    ArithOp, BinaryOp, CONTROL_OPERATORS, Elem, FieldPattern, Keyed, Pattern, Redirect, Redirects,
    StdinSource, WriteMode,
};
use crate::text::{plural, which};
use std::{borrow::Cow, fmt, mem::discriminant};

// ── Parse Error ──────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct ParseError {
    pub message: String,
    /// The offending token, or the opening delimiter for a lexer error.
    pub span: Option<Span>,
    pub(crate) kind: ParseErrorKind,
    /// Incomplete input: an unclosed lexeme or EOF where a required form
    /// should begin. Drives REPL line continuation.
    pub(crate) incomplete: bool,
}

/// What the diagnostic layer draws beyond the message: a plain error's help,
/// or the structure behind a second label and a help built from the source.
#[derive(Debug, Clone)]
pub(crate) enum ParseErrorKind {
    /// One label on the offending token, and the repair where one is known.
    Plain {
        label: Option<String>,
        hint: Option<String>,
    },
    Lex(LexErrorKind),
    /// A unit and the atoms that touch on from it.
    Touching {
        atoms: Vec<Span>,
        /// The run names a program to run, so the one word offered takes `^`.
        program: bool,
    },
    /// More stands where one value is due: the whole run, and the value it
    /// opens with.
    RunsOn {
        place: Place,
        whole: Span,
        head: Span,
        reading: Reading,
    },
}

/// Where one value is due.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Place {
    Entry,
    Condition,
}

/// What a value that runs on was most likely meant as, read off its first
/// token and the one after its value.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Reading {
    /// `if`, `case`, a control operator: no `,` can rescue it.
    Statement(String),
    /// `let`, whose scope is the statements after it, never an entry.
    Binding,
    /// A bare word, `$f`, `!…` or a block: a command, or a missing `,`.
    Command,
    /// A value and then an operator: a missing `$[…]`.
    Expression,
    /// A number, string or collection: a missing `,`.
    Value,
}

impl Reading {
    fn of(first: &Token<'_>, rest: &[Lexeme<'_>]) -> Self {
        match first {
            Token::Word(Word::Plain("let")) => Self::Binding,
            Token::Word(Word::Plain("not")) => Self::Expression,
            Token::Word(Word::Plain(w)) if begins_statement(w) => Self::Statement((*w).to_owned()),
            Token::Word(w) if !w.as_plain().is_some_and(is_value) => Self::Command,
            _ if is_operator(rest) => Self::Expression,
            _ if rest[0].token.as_plain_word() == Some("then") => Self::Value,
            Token::Variable { .. } | Token::Bang | Token::LBrace => Self::Command,
            _ => Self::Value,
        }
    }
}

impl ParseError {
    pub(crate) fn new(span: Option<Span>, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            span,
            kind: ParseErrorKind::Plain {
                label: None,
                hint: None,
            },
            incomplete: false,
        }
    }

    /// The repair a plain error's help line offers: what to write instead,
    /// shown as code wherever it can be.
    pub(crate) fn with_hint(mut self, text: impl Into<String>) -> Self {
        if let ParseErrorKind::Plain { hint, .. } = &mut self.kind {
            *hint = Some(text.into());
        }
        self
    }

    /// What a plain error says beside the underline.
    pub(crate) fn with_label(mut self, text: impl Into<String>) -> Self {
        if let ParseErrorKind::Plain { label, .. } = &mut self.kind {
            *label = Some(text.into());
        }
        self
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
pub fn parse(source: &str) -> Result<Vec<Stmt<'_>>, ParseError> {
    parse_with(source, crate::source::FileId::DUMMY)
}

/// Returns `true` when `input` is incomplete and the user's next line should
/// be joined to it before parsing.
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
) -> Result<Vec<Stmt<'_>>, ParseError> {
    let tokens = lexer::lex_with(source, file)?;
    Parser::run_complete(
        0,
        false,
        source,
        &tokens,
        trailing_input,
        Parser::parse_program,
    )
}

// ── Parser ───────────────────────────────────────────────────────────────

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

struct Parser<'s, 't> {
    source: &'s str,
    /// Never empty: the program's ends in `Eof`, a `$[…]` or a splice has a token.
    tokens: &'t [Lexeme<'s>],
    pos: usize,
    /// Shared descent depth for values, expressions, and patterns, tracked
    /// by [`Parser::nested`].
    depth: usize,
    /// A word shaped like a number is one: in `$[…]`, down to the next `{`.
    numbers: bool,
}

impl<'s, 't> Parser<'s, 't> {
    /// Require `body` to consume the complete stream. `leftover` diagnoses
    /// the first unconsumed token.
    fn run_complete<T>(
        depth: usize,
        numbers: bool,
        source: &'s str,
        tokens: &'t [Lexeme<'s>],
        leftover: fn(&Token<'s>) -> String,
        body: impl FnOnce(&mut Self) -> Result<T, ParseError>,
    ) -> Result<T, ParseError> {
        let mut parser = Self {
            source,
            tokens,
            pos: 0,
            depth,
            numbers,
        };
        let value = body(&mut parser)?;
        if parser.peek() != &Token::Eof {
            let message = leftover(parser.peek());
            return Err(parser.error(message));
        }
        Ok(value)
    }

    /// Run `body` one level deeper, enforcing the nesting cap before recursion.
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

    fn peek(&self) -> &'t Token<'s> {
        self.peek_at(0)
    }

    /// The token `ahead` of the cursor, `Eof` past the end.
    fn peek_at(&self, ahead: usize) -> &'t Token<'s> {
        self.tokens
            .get(self.pos + ahead)
            .map_or(&Token::Eof, |l| &l.token)
    }

    /// Span of the current token, or of the last one past the end.
    fn span(&self) -> Span {
        let token = self.tokens.get(self.pos).or_else(|| self.tokens.last());
        token.expect("a stream holds a token").span
    }

    fn advance(&mut self) {
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
    }

    /// Consume `tok` if it is next.
    fn eat(&mut self, tok: &Token<'_>) -> bool {
        let hit = self.peek() == tok;
        if hit {
            self.advance();
        }
        hit
    }

    fn expect(&mut self, expected: &Token<'_>) -> Result<(), ParseError> {
        let tok = self.peek();
        if discriminant(tok) == discriminant(expected) {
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
        mut item: impl FnMut(&mut Self) -> Result<(), ParseError>,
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
            item(self)?;
            if !self.eat_comma(what)? && self.peek() != &Token::RBracket {
                return Err(self
                    .error(format!("expected `,` or `]` after the {}", what.item()))
                    .with_hint(format!(
                        "separate each {} from the next with `,`, as in {}",
                        what.item(),
                        what.example()
                    )));
            }
        }
    }

    /// Eat a separating `,` if it is next, which the item after it may not touch.
    fn eat_comma(&mut self, what: Bracketed) -> Result<bool, ParseError> {
        let comma = self.span();
        if !self.eat(&Token::Comma) {
            return Ok(false);
        }
        if !self.glued_atom(0) {
            return Ok(true);
        }
        let quoting = match what {
            Bracketed::Collection | Bracketed::Options => {
                "; if the `,` is part of a word, quote the whole word: `'a,b'`"
            }
            Bracketed::CaseArms | Bracketed::ListPattern | Bracketed::RecordPattern => "",
        };
        Err(ParseError::new(
            Some(comma),
            format!("this `,` touches the {} after it", what.item()),
        )
        .with_hint(format!(
            "put a space after the `,`, as in {}{quoting}",
            what.example()
        )))
    }

    // ── Grammar productions ──────────────────────────────────────────

    /// program = stmt*
    fn parse_program(&mut self) -> Result<Vec<Stmt<'s>>, ParseError> {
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
    fn parse_stmt(&mut self) -> Result<Ast<'s>, ParseError> {
        match self.parse_binding_opt()? {
            Some(binding) => Ok(binding),
            None => self.parse_chain(),
        }
    }

    /// chain = pipeline (NL* '?' NL* pipeline)*
    ///
    /// `Ast::Chain` has at least two arms. A trailing `?` requests continuation.
    fn parse_chain(&mut self) -> Result<Ast<'s>, ParseError> {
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
    fn parse_pipeline(&mut self) -> Result<Ast<'s>, ParseError> {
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
    fn eat_continuation(&mut self, tok: &Token<'_>) -> bool {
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
    fn parse_stage(&mut self) -> Result<Ast<'s>, ParseError> {
        let head = self.peek().as_plain_word();
        if head.is_some_and(is_stage_keyword) {
            let keyword = self.span();
            if self.glued_atom(1) {
                self.advance();
                return Err(self.touching(keyword));
            }
        }
        let (span, (form, redirects)) = self.capture_span(|p| match head {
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
                stage: Box::new(Spanned::new(span, form)),
                redirects,
            }
        })
    }

    /// The fixed-shape form `keyword` opens, its trailing redirects, and then
    /// the stage's end: a form that stops short must not hand its leftover
    /// tokens to `parse_program` as a separator-less next statement.
    fn trailed(
        &mut self,
        keyword: &str,
        parse: impl FnOnce(&mut Self) -> Result<Ast<'s>, ParseError>,
    ) -> Result<(Ast<'s>, Vec<Redirect<Ast<'s>>>), ParseError> {
        let form = parse(self)?;
        let redirects = self.parse_redirects(&mut Redirects::default())?;
        if !self.at_cmd_end() {
            let found = self.peek();
            return Err(self.error(format!(
                "unexpected {found} after the `{keyword}` form: a new statement \
                 needs a separator (a newline or `;`)"
            )));
        }
        Ok((form, redirects))
    }

    /// The redirects at the cursor, up to the first token that opens none.
    fn parse_redirects(
        &mut self,
        bound: &mut Redirects<()>,
    ) -> Result<Vec<Redirect<Ast<'s>>>, ParseError> {
        let mut redirects = Vec::new();
        while self.at_redirect() {
            redirects.push(self.bind_redirect(bound)?);
        }
        Ok(redirects)
    }

    /// The control operator `name` and exactly its operands, each an atom or
    /// the form's own option bracket — not an argument, which could be a spread.
    fn parse_control_op(&mut self, name: &str) -> Result<Ast<'s>, ParseError> {
        self.advance(); // consume the head name
        let op = match name {
            "try" => self.parse_form(Form::new("try", "body, handler", 2), |p, form| {
                Ok(ScopeAst::Try {
                    codes: None,
                    body: p.operand(form)?,
                    handler: p.operand(form)?,
                })
            }),
            "exits" => {
                let form = Form::new("exits", "statuses, body, handler", 3);
                self.parse_form(form, |p, form| {
                    Ok(ScopeAst::Try {
                        codes: Some(p.operand(form)?),
                        body: p.operand(form)?,
                        handler: p.operand(form)?,
                    })
                })
            }
            "guard" => {
                let form = Form::new("guard", "acquire, body, release", 3);
                self.parse_form(form, |p, form| {
                    Ok(ScopeAst::Guard {
                        acquire: p.operand(form)?,
                        body: p.operand(form)?,
                        release: p.operand(form)?,
                    })
                })
            }
            "within" => self.parse_form(Form::new("within", "options, body", 2), |p, form| {
                Ok(ScopeAst::Within {
                    opts: p.parse_options(form, "dir: $d")?,
                    body: p.operand(form)?,
                })
            }),
            "grant" => self.parse_form(Form::new("grant", "capabilities, body", 2), |p, form| {
                Ok(ScopeAst::Grant {
                    caps: p.parse_options(form, "allow: [read: $r]")?,
                    body: p.operand(form)?,
                })
            }),
            "audit" => self.parse_form(Form::new("audit", "body", 1), |p, form| {
                let body = p.operand(form)?;
                Ok(ScopeAst::Audit { body })
            }),
            "spawn" => {
                let form = Form::elastic("spawn", "a body, or a title and the body", 1, 2);
                self.parse_form(form, |p, form| {
                    let first = p.operand(form)?;
                    let (title, body) = if p.at_cmd_end() || p.at_redirect() {
                        (None, first)
                    } else {
                        (Some(first), p.operand(form)?)
                    };
                    Ok(ScopeAst::Spawn { title, body })
                })
            }
            "gather" => self.parse_form(Form::new("gather", "body", 1), |p, form| {
                let body = p.operand(form)?;
                Ok(ScopeAst::Gather { body })
            }),
            "use" => self.parse_form(Form::new("use", "a written path", 1), |p, form| {
                p.operand_slot(form)?;
                if matches!(p.peek(), Token::Expr(_)) {
                    return Err(p.error(crate::syntax::USE_WRITTEN_PATH));
                }
                let path = Box::new(p.spanned(Self::parse_atom)?);
                Ok(ScopeAst::Use { path })
            }),
            _ => unreachable!("parse_stage admits only CONTROL_OPERATORS"),
        }?;
        Ok(Ast::Scope(op))
    }

    /// The operands of `form`, which `read` takes, and no more.
    fn parse_form<T>(
        &mut self,
        mut form: Form,
        read: impl FnOnce(&mut Self, &mut Form) -> Result<T, ParseError>,
    ) -> Result<T, ParseError> {
        let read = read(self, &mut form)?;
        self.no_more_operands(form)?;
        Ok(read)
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

    fn operand(&mut self, form: &mut Form) -> Result<Box<Spanned<Ast<'s>>>, ParseError> {
        self.operand_slot(form)?;
        Ok(Box::new(self.spanned(Self::parse_atom)?))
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
    /// `[]` is the empty option set. Names must be written labels; values
    /// may be computed.
    fn parse_options(&mut self, form: &mut Form, example: &str) -> Result<Options<'s>, ParseError> {
        self.operand_slot(form)?;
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
            Ok(())
        })?;
        self.end_unit(open.join(self.prev_byte_span()))?;

        let mut options: Options<'s> = Vec::new();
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

    /// `case = 'case' atom '[' arm (',' arm)* (',' '_' ':' atom)? ','? ']'`
    ///
    /// The scrutinee is any atom. The written list of distinct tags, with the
    /// optional `_:` arm last, fixes the alternatives for exhaustiveness
    /// checking.
    fn parse_case(&mut self) -> Result<Ast<'s>, ParseError> {
        self.advance(); // consume `case`
        self.skip_newlines();
        self.require_continuation("the value `case` matches")?;
        let scrutinee = Box::new(self.spanned(Self::parse_atom)?);
        self.skip_newlines();
        self.require_continuation("the `case` arms")?;
        if self.peek() != &Token::LBracket {
            let found = self.peek();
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
        let mut arms: Vec<CaseArm<'s>> = Vec::new();
        let mut rest = None;
        self.parse_bracket_items(Bracketed::CaseArms, |p| {
            if rest.is_some() {
                return Err(
                    p.error("`_:` handles every remaining tag, so it is the last arm of `case`")
                );
            }
            if let Some(word) = p.peek().as_plain_word()
                && (word == "_" || word.starts_with("_:"))
            {
                if arms.is_empty() {
                    return Err(p.error(
                        "`_:` handles the tags no arm above names, so `case` needs at least \
                         one tagged arm before it; with none, apply the function to the value \
                         directly",
                    ));
                }
                rest = Some(p.parse_rest_arm()?);
                return Ok(());
            }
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
            Ok(())
        })?;
        self.end_unit(open.join(self.prev_byte_span()))?;
        Ok(Ast::Case {
            scrutinee,
            arms,
            rest,
        })
    }

    /// arm = TAG ':' (lambda | atom)
    ///
    /// The tag token names the arm without a payload. A literal body must
    /// bind exactly one parameter; an atom can refer to a function elsewhere.
    fn parse_case_arm(&mut self) -> Result<CaseArm<'s>, ParseError> {
        if self.peek() == &Token::Spread {
            return Err(self.error(
                "a `case` lists its arms one by one, so a `...` spread has no meaning \
                 here: an arm spliced in from elsewhere is an alternative `case` cannot \
                 see, and so cannot prove it covers. Write it out as an arm of its own.",
            ));
        }
        let tag_span = self.span();
        let found = self.peek();
        let Token::Tag(label) = *found else {
            return Err(self.error(format!(
                "a `case` arm is labelled by a tag, as in \
                 case $x [`some: {{ |p| … }}]: but found {found}."
            )));
        };
        self.advance();
        self.parse_arm_colon(
            &format!("`` `{label} ``"),
            &format!("case $x [`{label}: {{ |v| … }}]"),
            &format!("the `{label} arm's tag"),
        )?;
        Ok(CaseArm {
            tag: Spanned::new(tag_span, label),
            body: self.parse_arm_body(Some(label))?,
        })
    }

    /// rest = '_' ':' (lambda | atom), the cursor on the `_`, or on the word
    /// that a glued colon made of it.
    fn parse_rest_arm(&mut self) -> Result<Box<Spanned<Ast<'s>>>, ParseError> {
        let example = "case $x [`ok: { |v| … }, _: { |other| … }]";
        if self.peek().as_plain_word() != Some("_") {
            return Err(self.glued_colon("`_`", example));
        }
        self.advance();
        self.parse_arm_colon("`_`", example, "`_`")?;
        self.parse_arm_body(None)
    }

    /// The `:` of an arm, standing apart from the body.
    fn parse_arm_colon(&mut self, key: &str, example: &str, after: &str) -> Result<(), ParseError> {
        if self
            .peek()
            .as_plain_word()
            .is_some_and(|w| w.starts_with(':'))
        {
            return Err(self.glued_colon(key, example));
        }
        if self.peek() != &Token::Colon {
            let found = self.peek();
            return Err(self.error(format!("expected `:` after {after}, found {found}.")));
        }
        self.advance();
        Ok(())
    }

    /// An arm's body, after its `:`. `tag` is `None` for the `_:` arm.
    fn parse_arm_body(&mut self, tag: Option<&str>) -> Result<Box<Spanned<Ast<'s>>>, ParseError> {
        let body = if self.peek() == &Token::LBrace {
            self.spanned(|p| p.nested(|p| p.parse_case_arm_lambda(tag)))?
        } else {
            self.spanned(Self::parse_atom)?
        };
        Ok(Box::new(body))
    }

    /// lambda = '{' '|' binder '|' program '}' — an arm's own body.
    ///
    /// Literal arms require exactly one parameter and use arm-specific
    /// arity diagnostics.
    fn parse_case_arm_lambda(&mut self, tag: Option<&str>) -> Result<Ast<'s>, ParseError> {
        let takes = tag.map_or_else(
            || "the `_:` arm takes 1 parameter, the whole variant, but this one has".to_owned(),
            |tag| {
                format!("a `case` arm takes 1 parameter, the tag's payload, but the `{tag} arm has")
            },
        );
        let open = self.span();
        self.advance(); // consume `{`
        if self.peek() != &Token::Pipe {
            let (label, hint) = match tag {
                Some(_) => (
                    "nothing binds the payload",
                    "a tag that carries nothing passes `()`: ignore it with `{ |_| … }`",
                ),
                None => ("nothing binds the variant", "ignore it with `{ |_| … }`"),
            };
            return Err(ParseError::new(Some(open), format!("{takes} none"))
                .with_hint(hint)
                .with_label(label));
        }
        self.advance(); // consume the opening `|`
        let (param_span, param) = self.parse_binder()?;
        let mut names = vec![None];
        let mut extra: Option<Span> = None;
        while self.peek() != &Token::Pipe {
            let (span, param) = self.parse_binder()?;
            extra = Some(extra.map_or(span, |first| first.join(span)));
            names.push(match param {
                Pattern::Name(name) => Some(name),
                _ => None,
            });
        }
        if extra.is_some() {
            let which = which(&names, 1, "parameter");
            let error = ParseError::new(extra, format!("{takes} {}", names.len()))
                .with_label(format!("nothing is passed for {which}"));
            return Err(match tag {
                Some(_) => error.with_hint(
                    "destructure a payload of several fields in that one parameter, as in \
                     `{ |[a: x, b: y]| … }`",
                ),
                None => error,
            });
        }
        self.advance(); // consume the closing `|`
        let body = self.parse_program()?;
        self.expect(&Token::RBrace)?;
        Ok(Ast::Block {
            params: vec![Spanned::new(param_span, param)],
            body,
        })
    }

    /// if = 'if' atom atom ('elsif' atom atom)* ('else' atom)?
    ///
    /// Conditions and bodies are any atom; the elaborator demands that a body be
    /// a block, or a name holding one.
    /// The leading `if` and every `elsif` collapse into one `branches` vector.
    fn parse_if(&mut self) -> Result<Ast<'s>, ParseError> {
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
                    else_ = Some(Box::new(self.spanned(Self::parse_atom)?));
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
    fn parse_if_branch(&mut self, keyword: &str) -> Result<IfBranch<'s>, ParseError> {
        self.skip_newlines();
        self.require_continuation(&format!("the `{keyword}` condition"))?;
        let first = self.pos;
        let (head, cond) = self.capture_span(Self::parse_atom)?;
        let next = &self.tokens[self.pos..];
        if is_operator(next) {
            return Err(self.runs_on(Place::Condition, first, head, next));
        }
        self.skip_newlines();
        self.require_continuation(&format!("the `{keyword}` body"))?;
        let block = self.peek() == &Token::LBrace;
        let body = Box::new(self.spanned(Self::parse_atom)?);
        let ended = self.at_cmd_end()
            || self.at_redirect()
            || matches!(self.peek().as_plain_word(), Some("elsif" | "else"));
        if !(block || ended) {
            return Err(self.runs_on(Place::Condition, first, head, next));
        }
        let cond = Box::new(Spanned::new(head, cond));
        Ok(IfBranch { cond, body })
    }

    fn parse_return_stage(&mut self) -> Result<Ast<'s>, ParseError> {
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

        let val = Box::new(self.spanned(Self::parse_atom)?);
        if !(self.at_cmd_end() || self.at_redirect()) {
            return Err(self.error("`return` takes at most one value"));
        }
        Ok(Ast::Return(Some(val)))
    }

    /// binding = 'let' pattern '=' chain
    ///
    /// `None` when the next token is not `let`, so the caller falls through to
    /// the chain statement.
    fn parse_binding_opt(&mut self) -> Result<Option<Ast<'s>>, ParseError> {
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
        let value = Box::new(self.spanned(Self::parse_chain)?);
        Ok(Some(Ast::Let {
            pattern: Spanned::new(pattern_span, pattern),
            value,
        }))
    }

    /// A spanned `let` binder or lambda parameter. Names must be distinct
    /// within each pattern; successive parameters may shadow.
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

    /// Each nested pattern passes through the depth guard and the words rule.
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
                self.advance();
                Ok(Pattern::Name((*name).into()))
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
        (word.contains('=') && *word != "=").then(|| {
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

        // Written keys only; tags and spliced strings reach `parse_static_key` for refusal.
        if self.key_colon_here() {
            self.parse_record_pattern()
        } else {
            self.parse_list_pattern()
        }
    }

    fn parse_list_pattern(&mut self) -> Result<Pattern, ParseError> {
        let mut elems = Vec::new();
        let mut rest = None;

        self.parse_bracket_items(Bracketed::ListPattern, |p| {
            if p.eat(&Token::Spread) {
                p.attached(SPREAD_ATTACHES)?;
                let Some(name) = p.peek().as_plain_word() else {
                    return Err(p
                        .error("`...` in a pattern needs a name after it")
                        .with_hint("name the rest: `[x, ...rest]`"));
                };
                if is_reserved(name) {
                    return Err(p.error(crate::syntax::reserved_keyword_message(name)));
                }
                if !lexer::is_ident(name) {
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
                return Ok(());
            }
            elems.push(p.parse_pattern()?);
            if p.peek() == &Token::Pipe {
                return Err(p
                    .error("`|` does not split a list pattern")
                    .with_hint("bind the rest with `...`, as in `[head, ...rest]`"));
            }
            Ok(())
        })?;

        Ok(Pattern::List { elems, rest })
    }

    fn parse_record_pattern(&mut self) -> Result<Pattern, ParseError> {
        let mut entries = Vec::new();

        self.parse_bracket_items(Bracketed::RecordPattern, |p| {
            let (key_span, key) = p.capture_span(Self::parse_static_key)?;
            // Compare parsed keys within this pattern: `[a: x, 'a': y]`
            // repeats a key; `[a: [a: x]]` uses two separate patterns.
            if entries.iter().any(|e: &FieldPattern| e.key == key.as_ref()) {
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
            entries.push(FieldPattern {
                key: key.into_owned(),
                pattern,
            });
            Ok(())
        })?;

        Ok(Pattern::Record(entries))
    }

    /// A written field name.
    fn parse_static_key(&mut self) -> Result<Cow<'s, str>, ParseError> {
        let key = match self.peek() {
            Token::Word(Word::Plain(k)) if lexer::is_ident(k) => Cow::Borrowed(*k),
            Token::SingleQuoted(k) => Cow::Borrowed(*k),
            Token::DoubleQuoted(parts) => constant_string(parts).cloned().ok_or_else(|| {
                self.error("a pattern's key is written out; \"…$x…\" is computed")
            })?,
            Token::Tag(label) => return Err(self.invalid_tag_key(label)),
            _ => {
                return Err(self.error("expected a key").with_hint(
                    "a key is a name, a 'quoted string' or a \"string\", as in `[name: x]`",
                ));
            }
        };
        self.advance();
        Ok(key)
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

    /// Tokens that open a computed key (`$var`, `"…$x…"`, `$[…]`, `!…`),
    /// excluding constant strings and bare `{…}`/`[…]`/`()`.
    fn at_computed_key(&self) -> bool {
        match self.peek() {
            Token::Variable { .. } | Token::Expr(_) | Token::Bang => true,
            Token::DoubleQuoted(parts) => constant_string(parts).is_none(),
            _ => false,
        }
    }

    /// Written key in a literal, which a computed one could have stood for.
    fn parse_label_key(&mut self) -> Result<Spanned<Cow<'s, str>>, ParseError> {
        if let Token::Word(Word::Plain(k)) = self.peek()
            && !lexer::is_ident(k)
        {
            return Err(if numeral::shape(k).is_some() {
                self.error(format!(
                    "`{k}` is shaped like a number, and a key is a name or a string"
                ))
                .with_hint(format!("quote it: `'{k}': value`"))
            } else {
                self.error("expected a key").with_hint(
                    "a key is a name, a 'quoted string', a \"string\" or `$var`, as in `[name: 1]`",
                )
            });
        }
        self.spanned(Self::parse_static_key)
    }

    /// primary = word | tag | block | collection
    ///
    /// The value grammar's `nested()` chokepoint.  Expressions and patterns
    /// guard their own prefixes too, at [`Self::parse_expr_operand`] and
    /// [`Self::parse_pattern`]; the lexer caps its delimiter nesting likewise.
    fn parse_primary(&mut self) -> Result<Ast<'s>, ParseError> {
        self.nested(|p| match p.peek() {
            Token::LBrace => {
                let numbers = std::mem::take(&mut p.numbers);
                let block = p.parse_block();
                p.numbers = numbers;
                block
            }
            Token::LBracket => p.parse_collection(),
            Token::LParen => p.parse_unit(),
            _ => p.parse_word(),
        })
    }

    /// `unit-literal = '(' ')'` — the whole of what `(` opens out here.  Parenthesised
    /// sub-expressions live in the arithmetic grammar of `$[…]` and nowhere else.
    fn parse_unit(&mut self) -> Result<Ast<'s>, ParseError> {
        self.expect(&Token::LParen)?;
        if self.eat(&Token::RParen) {
            return Ok(Ast::Unit);
        }
        Err(self.error(if self.numbers {
            "parentheses group only the operands of an operator: an entry or a payload takes \
             its own `$[…]`, as in ``$[`ok $[$n + 1]]``"
        } else {
            "parentheses group only inside `$[…]`; here `()` is the unit value. Did you \
             mean `$[…]` for arithmetic, or `!{…}` to run a command inline?"
        }))
    }

    /// An atom, and no atom touching it: the words rule.
    fn parse_atom(&mut self) -> Result<Ast<'s>, ParseError> {
        let (span, atom) = self.capture_span(Self::parse_atom_unchecked)?;
        self.end_unit(span)?;
        Ok(atom)
    }

    /// `atom = primary ('[' index-key ']')*`
    ///
    /// Postfix keys flatten into one `Ast::Index`. `$(name)` ends a name and takes none.
    fn parse_atom_unchecked(&mut self) -> Result<Ast<'s>, ParseError> {
        let delimited = self.at_delimited_name();
        let (node_span, node) = self.capture_span(Self::parse_primary)?;
        if delimited {
            return Ok(node);
        }
        let mut keys = Vec::new();
        while self.peek() == &Token::LBracket && self.glued(self.pos) {
            // Include brackets in the key span.
            keys.push(self.spanned(|p| {
                p.advance();
                if p.peek() == &Token::RBracket {
                    return Err(p.error("an index needs a key: `$x[name]` or `$x[0]`"));
                }
                let key = p.nested(Self::parse_index_key)?;
                p.expect(&Token::RBracket)?;
                Ok(key)
            })?);
        }
        if keys.is_empty() {
            return Ok(node);
        }
        Ok(Ast::Index {
            target: Box::new(Spanned::new(node_span, node)),
            keys,
        })
    }

    fn parse_index_key(&mut self) -> Result<IndexKey<'s>, ParseError> {
        // Parse computed keys as atoms so postfix `[...]` chains stay attached.
        if self.at_computed_key() {
            return self.parse_atom().map(|ast| IndexKey::Data(Box::new(ast)));
        }
        if let Some(numeral) = self.signed_numeral() {
            return Err(self.invalid_position(numeral));
        }
        match self.peek() {
            Token::Word(Word::Plain(word)) => {
                let key = if numeral::shape(word).is_some() {
                    IndexKey::Position(word.parse().map_err(|_| self.invalid_position(word))?)
                } else {
                    IndexKey::Label(Cow::Borrowed(word))
                };
                self.advance();
                Ok(key)
            }
            Token::Word(Word::Path(word)) => Err(self
                .error("a path is not an index key; quote a field name")
                .with_hint(format!("quote it: `$r['{word}']`"))),
            Token::Word(Word::Abbrev(path)) => Err(self
                .error("a `~` or `xdg:` path is not an index key; quote a field name")
                .with_hint(format!("quote it: `$r['{}']`", path.to_literal()))),
            Token::SingleQuoted(_) | Token::DoubleQuoted(_) | Token::Tag(_) => {
                self.parse_static_key().map(IndexKey::Label)
            }
            _ => Err(self.unexpected_value()),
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

    /// Token `i` starts where token `i - 1` ends: no gap, as in `$xs[0]` but
    /// not `cmd $xs [0]`.
    fn glued(&self, i: usize) -> bool {
        let Some(prev) = i.checked_sub(1).and_then(|j| self.tokens.get(j)) else {
            return false;
        };
        self.tokens
            .get(i)
            .is_some_and(|l| l.span.start == prev.span.end)
    }

    /// An atom starts `ahead` of the cursor, glued to the token before it.
    fn glued_atom(&self, ahead: usize) -> bool {
        is_atom_start(self.peek_at(ahead)) && self.glued(self.pos + ahead)
    }

    /// The numeral the sign at the cursor spells with the word it touches,
    /// when the pair is one.  `$[…]` lexes every sign as an operator; where a
    /// value is due, one is not.
    fn signed_numeral(&self) -> Option<&'s str> {
        let next = self.pos + 1;
        if !matches!(
            self.peek(),
            Token::Op(Operator::Binary(BinaryOp::Arith(
                ArithOp::Add | ArithOp::Sub
            )))
        ) || !matches!(self.peek_at(1), Token::Word(Word::Plain(_)))
            || !self.glued(next)
        {
            return None;
        }
        let numeral = &self.source[self.span().join(self.tokens[next].span).range()];
        numeral::shape(numeral).map(|_| numeral)
    }

    /// The words rule, checked once at the end of a unit: nothing may begin
    /// where it ends.  Called with the unit's last token just consumed;
    /// `unit` labels the error.
    fn end_unit(&mut self, unit: Span) -> Result<(), ParseError> {
        if self.glued_atom(0) {
            return Err(self.touching(unit));
        }
        Ok(())
    }

    /// Parse the touching run as balanced atoms, propagating any error inside it.
    fn touching(&mut self, first: Span) -> ParseError {
        let mut run = || -> Result<ParseError, ParseError> {
            let (second, _) = self.capture_span(Self::parse_arg_unchecked)?;
            let mut atoms = vec![first, second];
            while self.glued_atom(0) {
                atoms.push(self.capture_span(Self::parse_arg_unchecked)?.0);
            }
            Ok(ParseError {
                kind: ParseErrorKind::Touching {
                    atoms,
                    program: false,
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
        if self.glued(self.pos) {
            Ok(())
        } else {
            Err(self.error(message))
        }
    }

    /// A redirect and its target, which is any atom: the checker decides
    /// which values name a file, as `> $paths[log]` does.
    fn parse_redirect(&mut self) -> Result<Redirect<Ast<'s>>, ParseError> {
        let op_span = self.span();
        let Token::Redirect(op) = *self.peek() else {
            return Err(self.error("expected a redirect"));
        };
        self.advance();
        let wants = match op {
            Redirect::StderrToStdout => {
                self.end_unit(op_span)?;
                return Ok(Redirect::StderrToStdout);
            }
            Redirect::Stdout(..) | Redirect::Stderr(..) => "a file to write to",
            Redirect::Stdin(StdinSource::File(())) => "a file to read",
            Redirect::Stdin(StdinSource::Here(())) => "a string to feed",
        };
        if self.at_cmd_end() || self.at_redirect() {
            let message = format!("`{}` needs {wants}", op.spelling());
            return Err(ParseError::new(Some(op_span), message));
        }
        let bare = matches!(self.peek(), Token::Word(_));
        let (target_span, target) = self.capture_span(Self::parse_atom)?;
        let redirect = op.map(|()| target);
        if bare && let Redirect::Stdin(StdinSource::Here(here)) = &redirect {
            let message = match here {
                Ast::Word(Word::Path(_) | Word::Abbrev(_)) => {
                    "`<<` feeds a string to stdin, not a file: \
                     to read a file into stdin, use `< path`"
                }
                _ => crate::syntax::NO_HEREDOCS,
            };
            return Err(ParseError::new(Some(target_span), message));
        }
        Ok(redirect)
    }

    /// One redirect, its stream added to the stage's `bound` ones; a clash is
    /// reported at the whole second redirect.
    fn bind_redirect(
        &mut self,
        bound: &mut Redirects<()>,
    ) -> Result<Redirect<Ast<'s>>, ParseError> {
        let (span, redirect) = self.capture_span(Self::parse_redirect)?;
        bound
            .bind(redirect.map(|_| ()))
            .map_err(|m| ParseError::new(Some(span), m))?;
        Ok(redirect)
    }

    fn at_redirect(&self) -> bool {
        matches!(self.peek(), Token::Redirect(_))
    }

    /// arg = atom | '...' atom
    fn parse_arg(&mut self) -> Result<Operand<'s>, ParseError> {
        self.arg_of(Self::parse_atom)
    }

    /// [`Self::parse_arg`] without the words rule on its atom, which
    /// [`Self::touching`] needs to read the run it refuses.
    fn parse_arg_unchecked(&mut self) -> Result<Operand<'s>, ParseError> {
        self.arg_of(Self::parse_atom_unchecked)
    }

    fn arg_of(
        &mut self,
        atom: fn(&mut Self) -> Result<Ast<'s>, ParseError>,
    ) -> Result<Operand<'s>, ParseError> {
        let start = self.span();
        let elem = if self.eat(&Token::Spread) {
            if self.at_cmd_end() {
                return Err(ParseError::new(Some(start), SPREAD_NEEDS_A_VALUE));
            }
            self.attached(SPREAD_ATTACHES)?;
            Elem::Spread
        } else {
            Elem::Single
        };
        let item = atom(self)?;
        let span = start.join(self.prev_byte_span());
        Ok(Operand::Arg(elem(Spanned::new(span, item))))
    }

    fn parse_head(&mut self) -> Result<Head<'s>, ParseError> {
        if self.eat(&Token::Caret) {
            let caret = self.prev_byte_span();
            self.attached("`^` attaches to the program it runs: write `^ls`")?;
            if self.peek() == &Token::Spread {
                return Err(self
                    .error("`^` takes one word, the program")
                    .with_hint("`let [program, ...args] = $cmd; ^$program ...$args`"));
            }
            // After `^` a plain word is text, `true` and `7` included.
            let (span, atom) = match *self.peek() {
                Token::Word(Word::Plain(word)) if !self.glued_atom(1) => {
                    let span = self.span();
                    self.advance();
                    (span, Ast::Word(Word::Plain(word)))
                }
                _ => self.head_atom(true)?,
            };
            return Ok(self.program(caret.join(span), span, atom));
        }
        // `$[…]` is a value wherever it stands, whatever it unboxes to.
        if matches!(self.peek(), Token::Expr(_)) {
            return Ok(Head::Value(Box::new(self.head_atom(false)?.1)));
        }
        if let Some(error) = self.shell_assignment() {
            return Err(error);
        }
        // `true`, a word shaped like a number and a lone `~` are values too.
        let (span, atom) = self.head_atom(false)?;
        Ok(match atom {
            Ast::Word(Word::Path(_)) => self.program(span, span, atom),
            Ast::Word(Word::Abbrev(ref path)) if path.suffix.is_some() => {
                self.program(span, span, atom)
            }
            Ast::Word(Word::Plain(s)) if numeral::shape(s).is_none() => Head::Bare(s),
            other => Head::Value(Box::new(other)),
        })
    }

    /// A head's atom. A run touching there names a program if `^` was typed or
    /// an operand follows.
    fn head_atom(&mut self, caret: bool) -> Result<(Span, Ast<'s>), ParseError> {
        let start = self.span().start;
        let mut parsed = self.capture_span(Self::parse_atom);
        if let Err(error) = &mut parsed
            && let ParseErrorKind::Touching { atoms, program } = &mut error.kind
            && atoms[0].start == start
        {
            *program = caret || !self.at_cmd_end();
        }
        parsed
    }

    /// The head running the program `atom` names, typed as `typed`.
    fn program(&self, typed: Span, span: Span, atom: Ast<'s>) -> Head<'s> {
        let written = match atom {
            Ast::Word(_) | Ast::Literal(_) | Ast::Variable(_) => &self.source[typed.range()],
            _ => "^…",
        };
        Head::Program {
            text: Box::new(Spanned::new(span, atom)),
            written,
        }
    }

    /// Diagnose assignment-like bare heads (`x=5`, `X=1 cmd`); `^` bypasses this check.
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
    fn parse_command(&mut self) -> Result<(Ast<'s>, Vec<Redirect<Ast<'s>>>), ParseError> {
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
        let mut bound = Redirects::default();
        let redirects = self.parse_redirects(&mut bound)?;
        // A value head with nothing applied sheds the `Ast::Call` wrapper,
        // so downstream passes see the value itself.
        if self.at_cmd_end()
            && let Head::Value(value) = head.item
        {
            return Ok((*value, redirects));
        }
        let mut operands: Vec<_> = redirects.into_iter().map(Operand::Redirect).collect();
        while !self.at_cmd_end() {
            operands.push(if self.at_redirect() {
                Operand::Redirect(self.bind_redirect(&mut bound)?)
            } else {
                self.parse_arg()?
            });
        }
        Ok((Ast::Call { head, operands }, Vec::new()))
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

    /// word = WORD | NUMERAL | QUOTED | INTERP | deref | force | expr-block
    fn parse_word(&mut self) -> Result<Ast<'s>, ParseError> {
        match self.peek() {
            _ if let Some(numeral) = self.signed_numeral() => {
                let at = self.span();
                self.advance();
                self.advance();
                number(numeral, at.join(self.prev_byte_span()))
            }
            Token::Word(Word::Plain(w)) if self.numbers && numeral::shape(w).is_some() => {
                self.advance();
                number(w, self.prev_byte_span())
            }
            Token::Word(Word::Plain(w)) if let Ok(b) = w.parse() => {
                self.advance();
                Ok(Ast::Bool(b))
            }
            Token::Word(w) => {
                self.advance();
                Ok(Ast::Word(w.clone()))
            }
            Token::SingleQuoted(s) => {
                self.advance();
                Ok(Ast::Literal(Cow::Borrowed(s)))
            }
            Token::DoubleQuoted(parts) => {
                self.advance();
                self.parse_interpolation_parts(parts)
            }
            Token::Variable { name, .. } => {
                self.advance();
                Ok(name.parse().map_or(Ast::Variable(name), Ast::Bool))
            }
            Token::Expr(tokens) => {
                let at = self.span();
                self.advance();
                self.parse_expr_block(tokens, at)
            }
            Token::Bang => self.parse_bang(),
            Token::Tag(label) => {
                let at = self.span();
                self.advance();
                let payload = if self.tag_takes_payload() {
                    if self.glued(self.pos) {
                        return Err(self.touching(at));
                    }
                    Some(Box::new(self.spanned(Self::parse_atom)?))
                } else {
                    None
                };
                Ok(Ast::Tag { label, payload })
            }
            _ => Err(self.unexpected_value()),
        }
    }

    fn unexpected_value(&self) -> ParseError {
        match self.peek() {
            Token::Caret => self.error("`^name` stands only at the head of a command"),
            Token::Colon => self.stray_colon(),
            found => self.error(format!("expected a value, found {found}")),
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

    /// A backtick tag is greedy: the next atom is its payload, a spread
    /// excepted, and so is a numeral's sign in `$[…]`.
    fn tag_takes_payload(&self) -> bool {
        match self.peek() {
            Token::Op(_) => self.signed_numeral().is_some(),
            tok => *tok != Token::Spread && is_atom_start(tok),
        }
    }

    /// `force = '!' variable index* | '!' primary`
    ///
    /// `!$p[k]` forces the indexed field; `!{cmd}[k]` leaves `[k]` to `parse_atom_unchecked`.
    fn parse_bang(&mut self) -> Result<Ast<'s>, ParseError> {
        let (span, inner) = self.capture_span(|p| {
            let bang = p.span();
            p.advance(); // consume `!`
            if !p.glued_atom(0) {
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
        Ok(Ast::Force(Box::new(Spanned::new(span, inner))))
    }

    /// block = '{' program '}' | '{' '|' pattern+ '|' program '}'
    fn parse_block(&mut self) -> Result<Ast<'s>, ParseError> {
        self.expect(&Token::LBrace)?;
        if self.peek() == &Token::Newline && self.peek_at(1) == &Token::Pipe {
            self.advance();
            return Err(self.error(
                "a function's parameters open on the same line as `{`: \
                 write `{ |x|` and break the line after it",
            ));
        }
        let mut params = Vec::new();
        if self.eat(&Token::Pipe) {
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
        }
        let body = self.parse_program()?;
        self.expect(&Token::RBrace)?;
        Ok(Ast::Block { params, body })
    }

    /// Written keys make a record; a computed key or `[:,` makes a map.
    fn parse_collection(&mut self) -> Result<Ast<'s>, ParseError> {
        self.expect(&Token::LBracket)?;

        if self.eat(&Token::RBracket) {
            return Ok(Ast::List(vec![]));
        }
        let initial = if self.eat(&Token::Colon) {
            if self.eat(&Token::RBracket) {
                return Ok(Ast::Map(vec![]));
            }
            if !self.eat_comma(Bracketed::Collection)? {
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
            Ok(())
        })?;
        items
            .into_iter()
            .try_fold(initial, Literal::push)?
            .into_ast()
    }

    /// item = '...' atom | mapkey ':' atom | atom
    fn parse_collection_item(&mut self) -> Result<CollectionItem<'s>, ParseError> {
        if self.eat(&Token::Spread) {
            self.attached(SPREAD_ATTACHES)?;
            return Ok(CollectionItem::Spread(self.parse_entry_value()?));
        }
        if self.at_computed_key() {
            let first = self.pos;
            let (span, ast) = self.capture_span(Self::parse_atom)?;
            if self.eat(&Token::Colon) {
                return self.finish_entry(MapKeyForm::Data(Spanned::new(span, ast)));
            }
            return self
                .finish_entry_value(first, span, ast)
                .map(CollectionItem::Elem);
        }
        if self.key_colon_here() {
            let key = MapKeyForm::Label(self.parse_label_key()?);
            self.expect(&Token::Colon)?;
            return self.finish_entry(key);
        }
        if let Token::Word(Word::Plain(word)) = self.peek()
            && let Some(key) = word.strip_suffix(':')
            && self.glued(self.pos + 1)
        {
            return Err(self.glued_colon(&format!("`{key}`"), &format!("`{key}: value`")));
        }
        Ok(CollectionItem::Elem(self.parse_entry_value()?))
    }

    fn finish_entry(&mut self, key: MapKeyForm<'s>) -> Result<CollectionItem<'s>, ParseError> {
        if matches!(self.peek(), Token::Comma | Token::RBracket) {
            return Err(ParseError::new(
                Some(self.prev_byte_span()),
                "this key has no value after its `:`",
            )
            .with_hint("write the value after the `:`, as in `[name: 1]`"));
        }
        Ok(CollectionItem::Entry {
            key,
            value: self.parse_entry_value()?,
        })
    }

    /// An entry is one atom; a trailing argument, pipe, `?`, or redirect is refused.
    fn parse_entry_value(&mut self) -> Result<Spanned<Ast<'s>>, ParseError> {
        let first = self.pos;
        let (head, value) = self.capture_span(Self::parse_atom)?;
        self.finish_entry_value(first, head, value)
    }

    fn finish_entry_value(
        &self,
        first: usize,
        head: Span,
        value: Ast<'s>,
    ) -> Result<Spanned<Ast<'s>>, ParseError> {
        if !continues_command(self.peek()) {
            return Ok(Spanned::new(head, value));
        }
        Err(self.runs_on(Place::Entry, first, head, &self.tokens[self.pos..]))
    }

    /// The value at `head`, begun at token `first` and followed by `next`, is
    /// not all that stands in `place`.
    fn runs_on(&self, place: Place, first: usize, head: Span, next: &[Lexeme<'_>]) -> ParseError {
        let whole = head.join(self.run_end(place));
        let message = match place {
            Place::Entry => "an entry is one value, and `,` separates entries",
            Place::Condition => "a condition is one value",
        };
        ParseError {
            kind: ParseErrorKind::RunsOn {
                place,
                whole,
                head,
                reading: Reading::of(&self.tokens[first].token, next),
            },
            ..ParseError::new(Some(whole), message)
        }
    }

    /// The last token of the run at the cursor's depth: a condition's stops
    /// short of the body's `{`.
    fn run_end(&self, place: Place) -> Span {
        let mut depth = 0usize;
        let mut last = self.prev_byte_span();
        for pair in self.tokens[self.pos - 1..].windows(2) {
            let [before, l] = pair else { break };
            let forced = before.token == Token::Bang;
            match l.token {
                Token::LBrace if depth == 0 && place == Place::Condition && !forced => break,
                Token::LBracket | Token::LBrace | Token::LParen => depth += 1,
                Token::Newline | Token::Semi if depth == 0 => break,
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

    /// Written key candidate before `:`; tags and spliced strings in patterns
    /// reach `parse_static_key` for refusal.
    fn key_colon_here(&self) -> bool {
        matches!(
            self.peek(),
            Token::Word(Word::Plain(_))
                | Token::SingleQuoted(_)
                | Token::Tag(_)
                | Token::DoubleQuoted(_)
        ) && self.peek_at(1) == &Token::Colon
    }

    /// Lower the segments of a double-quoted string.  A splice is the tokens
    /// it would be outside the string, and parses as the same atom; their
    /// spans still address the outer source.
    fn parse_interpolation_parts(
        &self,
        parts: &'t [Spanned<StringPart<'s>>],
    ) -> Result<Ast<'s>, ParseError> {
        if let Some(s) = constant_string(parts) {
            return Ok(Ast::Literal(s.clone()));
        }

        let mut ast_parts = Vec::new();
        for part in parts {
            let segment = match &part.item {
                StringPart::Literal(s) => Ast::Literal(s.clone()),
                StringPart::Splice(tokens) => Self::run_complete(
                    self.depth,
                    false,
                    self.source,
                    tokens,
                    trailing_input,
                    Self::parse_atom,
                )?,
            };
            ast_parts.push(Spanned::with_span(part.span, segment));
        }

        Ok(Ast::Interpolation(ast_parts))
    }

    // ── Expression blocks (Pratt parser) ────────────────────────────

    /// Parse the pre-lexed body of `$[…]` as one expression.  `at` is the `$[…]`
    /// token itself, the only span an empty body can be reported against.
    fn parse_expr_block(&self, tokens: &'t [Lexeme<'s>], at: Span) -> Result<Ast<'s>, ParseError> {
        if tokens.is_empty() {
            return Err(ParseError::new(
                Some(at),
                "`$[…]` holds an expression: `$[1 + 2]`, `$[$n > 0]`",
            ));
        }
        Self::run_complete(
            self.depth,
            true,
            self.source,
            tokens,
            |found| format!("expected an operator before {found}: `$[…]` holds one expression"),
            |p| Ok(p.parse_expr_prec(0)?.item),
        )
    }

    /// Precedence-climbing loop over [`Token::Op`]s, the tokens the lexer emits
    /// for operators inside `$[…]` and nowhere else.  It needs no depth guard
    /// of its own: every depth-growing recursion bottoms out in
    /// [`Self::parse_expr_operand`], and the binary right-hand side is bounded
    /// by the precedence ladder.
    fn parse_expr_prec(&mut self, min_prec: u8) -> Result<Box<Spanned<Ast<'s>>>, ParseError> {
        let start = self.span();
        let mut left = Box::new(self.spanned(Self::parse_expr_operand)?);

        while let Token::Op(op) = *self.peek()
            && precedence(op) >= min_prec
        {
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
                        numeric_operand(&left, false)?;
                        numeric_operand(&right, o == BinaryOp::Arith(ArithOp::Sub))?;
                    }
                    Ast::Binary(left, o, right)
                }
            };
            left = Box::new(Spanned::new(start.join(self.prev_byte_span()), node));
        }
        if let Some((word, op)) = word_connective(self.peek()) {
            return Err(self.error(format!(
                "`{word}` is not an operator: `$[…]` writes it `{op}`"
            )));
        }
        Ok(left)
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
    fn parse_expr_operand(&mut self) -> Result<Ast<'s>, ParseError> {
        self.nested(|p| match p.peek() {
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
                Ok(expr.item)
            }
            _ if p.signed_numeral().is_some() => p.parse_atom(),
            Token::Op(Operator::Binary(BinaryOp::Arith(ArithOp::Sub))) => {
                let minus = p.span();
                p.advance();
                p.operand_after(minus, "-")?;
                let inner = Box::new(p.spanned(Self::parse_expr_operand)?);
                numeric_operand(&inner, false)?;
                Ok(Ast::Negate(inner))
            }
            Token::Word(Word::Plain("not")) => {
                let word = p.span();
                p.advance();
                p.end_unit(word)?;
                p.operand_after(word, "not")?;
                // An operand, not an expression: `not` binds tighter than
                // every binary operator, so `not $x == 0` is `(not $x) == 0`.
                Ok(Ast::Not(Box::new(p.spanned(Self::parse_expr_operand)?)))
            }
            Token::Op(op) => Err(p.error(format!(
                "`{op}` is an operator and needs an operand on each side"
            ))),
            _ => p.parse_atom(),
        })
    }
}

/// The number that `numeral` spells, at `at`.
fn number<'s>(numeral: &str, at: Span) -> Result<Ast<'s>, ParseError> {
    let int = numeral::shape(numeral) == Some(Shape::Int);
    let held = if int {
        numeral.parse().ok().map(Ast::Int)
    } else {
        numeral.parse().ok().and_then(Finite::new).map(Ast::Float)
    };
    held.ok_or_else(|| {
        let (kind, low, high) = if int {
            ("an Int", i64::MIN.to_string(), i64::MAX.to_string())
        } else {
            let end = |x| Finite::new(x).expect("finite").to_string();
            ("a Float", end(f64::MIN), end(f64::MAX))
        };
        ParseError::new(
            Some(at),
            format!("`{numeral}` is too large for {kind}, which runs from {low} to {high}"),
        )
        .with_hint(format!("quote it if you mean the text: `'{numeral}'`"))
    })
}

/// A word that is no number is a string in `$[…]` as everywhere, so under an
/// operator that wants numbers it is a certain type error — and almost always
/// a dropped `$`.  Refused here so the error can say so; `==` and `!=` accept
/// strings and are exempt.  Right of a binary `-`, the words of test(1)'s
/// `-lt` and kin are named for what they spell.
fn numeric_operand(operand: &Spanned<Ast<'_>>, right_of_minus: bool) -> Result<(), ParseError> {
    match &operand.item {
        Ast::Word(Word::Plain(w)) => Err(ParseError::new(
            operand.span,
            if right_of_minus && let Some(ral) = test_comparison(w) {
                format!("`-{w}` is test(1)'s comparison: `$[…]` writes it `{ral}`")
            } else if lexer::is_ident(w) {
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

/// What `$[…]` writes for test(1)'s `-eq` … `-ge`, given the word after the `-`.
fn test_comparison(word: &str) -> Option<&'static str> {
    Some(match word {
        "eq" => "==",
        "ne" => "!=",
        "lt" => "<",
        "le" => "<=",
        "gt" => ">",
        "ge" => ">=",
        _ => return None,
    })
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
enum Literal<'s> {
    List(Vec<Elem<Spanned<Ast<'s>>>>),
    Record(Vec<Keyed<Spanned<Cow<'s, str>>, Spanned<Ast<'s>>>>),
    Map(Vec<Keyed<Spanned<Ast<'s>>, Spanned<Ast<'s>>>>),
}

impl<'s> Literal<'s> {
    fn push(mut self, item: CollectionItem<'s>) -> Result<Self, ParseError> {
        match (&mut self, item) {
            (Self::List(elems), CollectionItem::Elem(a)) => elems.push(Elem::Single(a)),
            (Self::List(elems), CollectionItem::Spread(a)) => elems.push(Elem::Spread(a)),
            (Self::List(elems), entry @ CollectionItem::Entry { .. }) => {
                let items = std::mem::take(elems)
                    .into_iter()
                    .map(|elem| match elem {
                        Elem::Spread(a) => Ok(Keyed::Spread(a)),
                        Elem::Single(a) => Err(unkeyed_entry(a.span)),
                    })
                    .collect::<Result<_, _>>()?;
                return Self::Record(items).push(entry);
            }
            (Self::Record(items), CollectionItem::Spread(a)) => items.push(Keyed::Spread(a)),
            (
                Self::Record(items),
                CollectionItem::Entry {
                    key: MapKeyForm::Label(key),
                    value,
                },
            ) => items.push(Keyed::Entry(key, value)),
            (Self::Record(items), entry @ CollectionItem::Entry { .. }) => {
                let entries = std::mem::take(items)
                    .into_iter()
                    .map(|item| match item {
                        Keyed::Spread(a) => Keyed::Spread(a),
                        Keyed::Entry(key, value) => Keyed::Entry(key.map(Ast::Literal), value),
                    })
                    .collect();
                return Self::Map(entries).push(entry);
            }
            (Self::Record(_) | Self::Map(_), CollectionItem::Elem(a)) => {
                return Err(unkeyed_entry(a.span));
            }
            (Self::Map(entries), CollectionItem::Spread(a)) => entries.push(Keyed::Spread(a)),
            (Self::Map(entries), CollectionItem::Entry { key, value }) => {
                entries.push(Keyed::Entry(key.into_ast(), value));
            }
        }
        Ok(self)
    }

    /// Read against the bracket's *final* classification, never while it is
    /// being built: `push` walks list → record → map, so `[...[:], ...[:], x:
    /// 1, $k: 2]` is a map and its two spreads are entries, not bases.
    fn into_ast(self) -> Result<Ast<'s>, ParseError> {
        match self {
            Self::List(elems) => Ok(Ast::List(elems)),
            Self::Record(entries) => record_literal(entries),
            Self::Map(entries) => Ok(Ast::Map(entries)),
        }
    }
}

/// A record literal permits at most one spread, before all written fields:
/// `[...$r, k: v]` updates the base record.
fn record_literal<'s>(
    entries: Vec<Keyed<Spanned<Cow<'s, str>>, Spanned<Ast<'s>>>>,
) -> Result<Ast<'s>, ParseError> {
    let mut base: Option<(bool, Spanned<Ast<'s>>)> = None;
    let mut fields = Vec::new();
    for entry in entries {
        match entry {
            Keyed::Entry(key, value) => fields.push((key, value)),
            Keyed::Spread(a) if base.is_none() => base = Some((fields.is_empty(), a)),
            Keyed::Spread(second) => {
                return Err(ParseError::new(
                    second.span,
                    "a record can be written over one other record, not two",
                )
                .with_hint(
                    "write out the fields you need from this one, as in \
                     `[...$base, y: $other[y]]`, or merge them in a block",
                ));
            }
        }
    }
    if let Some((false, spread)) = &base {
        return Err(
            ParseError::new(spread.span, "a record's spread comes first")
                .with_hint("move it before the fields: `[...$r, k: v]`"),
        );
    }
    Ok(Ast::Record {
        base: base.map(|(_, a)| Box::new(a)),
        fields,
    })
}

fn constant_string<'s, 't>(parts: &'t [Spanned<StringPart<'s>>]) -> Option<&'t Cow<'s, str>> {
    static EMPTY: Cow<'static, str> = Cow::Borrowed("");
    match parts {
        [] => Some(&EMPTY),
        [
            Spanned {
                item: StringPart::Literal(s),
                ..
            },
        ] => Some(s),
        _ => None,
    }
}

impl<'s> MapKeyForm<'s> {
    fn into_ast(self) -> Spanned<Ast<'s>> {
        match self {
            Self::Label(key) => key.map(Ast::Literal),
            Self::Data(key) => key,
        }
    }
}

/// What a token the parse never reached means for a whole program or a
/// string splice.
fn trailing_input(found: &Token<'_>) -> String {
    // `parse_program` stops at `}` without consuming it, so a leftover one
    // means an unmatched brace — which may sit mid-program, where "trailing
    // input" would be doubly false.
    if *found == Token::RBrace {
        return "unmatched `}`: no enclosing block is open".into();
    }
    format!("trailing input: unexpected {found} after the parse completed")
}

/// A connective spelled as a word, and the operator `$[…]` writes for it.
fn word_connective<'s>(found: &Token<'s>) -> Option<(&'s str, &'static str)> {
    match found.as_plain_word()? {
        word @ "and" => Some((word, "&&")),
        word @ "or" => Some((word, "||")),
        _ => None,
    }
}

/// What may follow a command's first word: an argument, or what hands its
/// result on.
fn continues_command(tok: &Token<'_>) -> bool {
    is_atom_start(tok) || matches!(tok, Token::Pipe | Token::Question | Token::Redirect(_))
}

/// The plain words that are values at the head of a statement.
fn is_value(word: &str) -> bool {
    numeral::shape(word).is_some() || word.parse::<bool>().is_ok()
}

/// Whether `rest` opens with what `$[…]` reads as an operator.
fn is_operator(rest: &[Lexeme<'_>]) -> bool {
    match rest.first().map(|l| &l.token) {
        Some(Token::Word(Word::Plain(w) | Word::Path(w))) => is_operator_word(w),
        Some(Token::Redirect(redirect)) => matches!(
            redirect,
            Redirect::Stdin(StdinSource::File(())) | Redirect::Stdout(WriteMode::Write, ())
        ),
        // `!=`, which lexes as `!` and the word `=`.
        Some(Token::Bang) => rest
            .get(1)
            .is_some_and(|l| l.token.as_plain_word() == Some("=")),
        _ => false,
    }
}

/// An operator of `$[…]` that lexes as a word outside it.
pub(crate) fn is_operator_word(word: &str) -> bool {
    matches!(word, "+" | "-" | "*" | "/" | "%" | "==")
}

/// How a repair for an operator written outside `$[…]` opens.
pub(crate) const OPERATOR_COMPUTES: &str = "an operator computes in `$[…]`";

/// The tokens an atom may begin with.
fn is_atom_start(tok: &Token<'_>) -> bool {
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
/// Boolean.  A `^name` head never reaches a pattern, so `^try` still
/// resolves through PATH.
fn is_reserved(s: &str) -> bool {
    crate::syntax::is_keyword(s) || s.parse::<bool>().is_ok()
}

/// A literal's key before its entry is built: a static label or computed data.
enum MapKeyForm<'s> {
    Label(Spanned<Cow<'s, str>>),
    Data(Spanned<Ast<'s>>),
}

/// One item of a bracketed literal, read before the literal's shape is known.
enum CollectionItem<'s> {
    Spread(Spanned<Ast<'s>>),
    Elem(Spanned<Ast<'s>>),
    Entry {
        key: MapKeyForm<'s>,
        value: Spanned<Ast<'s>>,
    },
}

// ── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests;
