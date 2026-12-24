//! Abstract syntax tree: the parser's output, the elaborator's input, untyped
//! and shaped exactly like the surface syntax.
//!
//! Spans belong to [`Stmt`] wrappers and inner [`Spanned`] positions.
//! During elaboration an unspanned form inherits the enclosing span.

use crate::data::Finite;
use crate::path::Abbrev;
use crate::source::Spanned;
use crate::syntax::numeral::{self, Shape};
use crate::syntax::{BinaryOp, Pattern, Redirect};
use std::borrow::Cow;

/// Unquoted word, shaped once by the lexer. A separator under the host's
/// path rules (`/`, and `\` under Windows), or a `~` standing for home, marks
/// it as a path; a path head skips name lookup entirely.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Word<'a> {
    Plain(&'a str),
    /// `./x`, `/bin/x`; under Windows `.\x`, `C:\x` too.
    Path(&'a str),
    /// `~`, `~/x`, `xdg:config/x`
    Abbrev(Abbrev),
}

impl<'a> Word<'a> {
    pub(crate) fn as_plain(&self) -> Option<&'a str> {
        match self {
            Self::Plain(s) => Some(s),
            Self::Path(_) | Self::Abbrev(_) => None,
        }
    }
}

/// An index key, classified by how it is written.
#[derive(Debug, Clone, PartialEq)]
pub enum IndexKey<'a> {
    Label(Cow<'a, str>),
    Position(usize),
    Data(Box<Ast<'a>>),
}

/// One syntactic form.
///
/// Surrounding syntax determines statement and value positions. `$[…]` is
/// a lexical mode for operators whose operands are ordinary atoms.
#[derive(Debug, Clone, PartialEq)]
pub enum Ast<'a> {
    Word(Word<'a>),
    Literal(Cow<'a, str>),
    /// `$name`
    Variable(&'a str),
    /// `pattern = expr`
    Let {
        pattern: Spanned<Pattern>,
        value: Spanned<Box<Self>>,
    },
    /// `return [<value>]` — the explicit lift from value to command.
    Return(Option<Spanned<Box<Self>>>),
    /// A head and what follows it: `Exec` for command dispatch, `App` for a
    /// value. Each stream is redirected at most once.
    Call {
        head: Spanned<Head<'a>>,
        operands: Vec<Operand<'a>>,
    },
    /// Any other stage, then its redirects, each stream at most once.
    Redirected {
        stage: Spanned<Box<Self>>,
        redirects: Vec<Redirect<Self>>,
    },
    /// A control operator. Operand shape is fixed per [`ScopeAst`] variant;
    /// the parser checks arity.
    Scope(ScopeAst<'a>),
    /// `cmd1 | cmd2 | cmd3`
    Pipeline(Vec<Stmt<'a>>),
    /// `cmd1 ? cmd2 ? cmd3`
    Chain(Vec<Spanned<Self>>),
    /// `{ … }`
    Block(Vec<Stmt<'a>>),
    /// `{ |p q| … }`, of one parameter or more.
    Lambda {
        params: Vec<Spanned<Pattern>>,
        body: Vec<Stmt<'a>>,
    },
    /// `()` — punctuation that denotes the unit value, like `[]` and `[:]`,
    /// and so not a word.
    Unit,
    /// `[a, b, c]`
    List(Vec<ListElem<'a>>),
    /// `[key: val, key: val]` — every key a static label.
    Record(Vec<RecordEntry<'a>>),
    /// `[:]`, `[:, key: val]`, `[$k: val]`: the keys are data.
    Map(Vec<MapEntry<'a>>),
    /// `"hello $name"`, one segment per literal fragment or `$…` insertion.
    Interpolation(Vec<Spanned<Self>>),
    /// `` `label `` or `` `label payload ``, where the payload is the next
    /// adjacent atom and `label` drops its backtick.
    Tag {
        label: &'a str,
        payload: Option<Spanned<Box<Self>>>,
    },
    /// Sum elimination: the written tags determine the alternatives for
    /// exhaustiveness checking.
    Case {
        scrutinee: Spanned<Box<Self>>,
        arms: Vec<CaseArm<'a>>,
        /// The `_:` arm, applied to the variant itself when no tag matches.
        rest: Option<Spanned<Box<Self>>>,
    },
    /// `a op b` inside `$[…]`: arithmetic, ordering, equality.
    Binary(Spanned<Box<Self>>, BinaryOp, Spanned<Box<Self>>),
    /// `-e` inside `$[…]`, strict.
    Negate(Spanned<Box<Self>>),
    /// `not e` inside `$[…]`, strict.
    Not(Spanned<Box<Self>>),
    /// `a && b` — short-circuiting, so the RHS runs only when the LHS is true.
    And(Spanned<Box<Self>>, Spanned<Box<Self>>),
    /// `a || b` — short-circuiting, so the RHS runs only when the LHS is false.
    Or(Spanned<Box<Self>>, Spanned<Box<Self>>),
    /// `target[k1][k2]`; each key's span covers its brackets too.
    Index {
        target: Spanned<Box<Self>>,
        keys: Vec<Spanned<IndexKey<'a>>>,
    },
    /// `!atom`; the span covers the `!` along with the operand.
    Force(Spanned<Box<Self>>),
    /// `if cond then [elsif cond then]* [else else_]`. Without `else`, the
    /// result is Unit; with it, all branches must agree on a type.
    If {
        branches: Vec<IfBranch<'a>>,
        else_: Option<Spanned<Box<Self>>>,
    },
}

impl Ast<'_> {
    /// Written as a value: apart from the `!{…}` inside it, it reads and
    /// writes nothing.
    pub(crate) fn is_value(&self) -> bool {
        match self {
            Self::Word(_)
            | Self::Literal(_)
            | Self::Variable(_)
            | Self::Return(_)
            | Self::Block(_)
            | Self::Lambda { .. }
            | Self::Unit
            | Self::List(_)
            | Self::Record(_)
            | Self::Map(_)
            | Self::Interpolation(_)
            | Self::Tag { .. }
            | Self::Binary(..)
            | Self::Negate(_)
            | Self::Not(_)
            | Self::And(..)
            | Self::Or(..)
            | Self::Index { .. } => true,
            Self::Let { .. }
            | Self::Call { .. }
            | Self::Redirected { .. }
            | Self::Scope(_)
            | Self::Pipeline(_)
            | Self::Chain(_)
            | Self::Force(_)
            | Self::If { .. }
            | Self::Case { .. } => false,
        }
    }
}

/// One arm of an [`Ast::Case`]: a literal tag and the computation to run when
/// the scrutinee carries it.
///
/// The *set* of alternatives is syntax; an alternative's body is a function of
/// the payload.  So `body` is the arm's own `{ |p| … }` — an [`Ast::Lambda`] —
/// or a name holding one; elaboration refuses any other atom that would run
/// before the `case` chose.
#[derive(Debug, Clone, PartialEq)]
pub struct CaseArm<'a> {
    pub tag: Spanned<&'a str>,
    pub(crate) body: Spanned<Box<Ast<'a>>>,
}

/// One branch of an [`Ast::If`]: a condition and the body to run when that
/// condition is the first to match.
#[derive(Debug, Clone, PartialEq)]
pub struct IfBranch<'a> {
    pub(crate) cond: Spanned<Box<Ast<'a>>>,
    pub(crate) body: Spanned<Box<Ast<'a>>>,
}

/// One statement of a sequence: a program, a block body, a lambda body, a
/// pipeline stage.
///
/// The span covers the entire statement, from first token to last. A synthetic
/// statement leaves the elaborator's current span unchanged.
pub(crate) type Stmt<'a> = Spanned<Ast<'a>>;

/// A parsed command head, classified for dispatch.
#[derive(Debug, Clone, PartialEq)]
pub enum Head<'a> {
    /// Bare name, subject to value/handler/builtin/PATH lookup.
    Bare(&'a str),
    /// `^name` — external programs only, and exempt from the reserved-word
    /// ban, so `^try` runs the program of that name.
    ExternalName(&'a str),
    /// A [`Word::Path`] head: `./x`, `/bin/x`.
    Path(&'a str),
    /// `~/x`; a lone `~` or `xdg:NAME` is a value head.
    Abbrev(Abbrev),
    /// A value head: `$f`, `!$f`, a block literal, `$[…]`, a literal word,
    /// a lone `~`.
    Value(Box<Ast<'a>>),
}

/// What stands after a call's head, in written order.
#[derive(Debug, Clone, PartialEq)]
pub enum Operand<'a> {
    Arg(Spanned<Ast<'a>>),
    /// `f ...x` splices the elements into argv; `f [...x]` passes one list
    /// argument. The span covers the `...`.
    Spread(Spanned<Ast<'a>>),
    Redirect(Redirect<Ast<'a>>),
}

/// Element of a list literal.
#[derive(Debug, Clone, PartialEq)]
pub enum ListElem<'a> {
    Single(Spanned<Ast<'a>>),
    /// `...expr` — splice `expr`'s elements into this list.
    Spread(Spanned<Ast<'a>>),
}

/// Entry of a record literal; no variant can carry a computed key.
#[derive(Debug, Clone, PartialEq)]
pub enum RecordEntry<'a> {
    /// A written label and its value.
    Field {
        key: Spanned<Cow<'a, str>>,
        value: Spanned<Ast<'a>>,
    },
    /// `...expr` — splice another record's fields into this one.
    Spread(Spanned<Ast<'a>>),
}

/// Entry of a map literal; a key is data, so no variant can carry a tag.
#[derive(Debug, Clone, PartialEq)]
pub enum MapEntry<'a> {
    /// A string key and its value.
    Entry {
        key: Spanned<Ast<'a>>,
        value: Spanned<Ast<'a>>,
    },
    /// `...expr` — splice another map's entries into this one.
    Spread(Spanned<Ast<'a>>),
}

/// Operand shape of a control-operator scope form, one variant per surface
/// keyword.
#[derive(Debug, Clone, PartialEq)]
pub enum ScopeAst<'a> {
    /// `try BODY HANDLER` — run `body`; on error, dispatch to `handler`.
    /// `exits CODES BODY HANDLER` has `codes`: `handler` gets the
    /// status if it is among them, and nothing else is caught.
    Try {
        codes: Option<Box<Spanned<Ast<'a>>>>,
        body: Box<Spanned<Ast<'a>>>,
        handler: Box<Spanned<Ast<'a>>>,
    },
    /// `guard ACQUIRE BODY RELEASE` — acquire a resource, run the body, then release.
    Guard {
        acquire: Box<Spanned<Ast<'a>>>,
        body: Box<Spanned<Ast<'a>>>,
        release: Box<Spanned<Ast<'a>>>,
    },
    /// `within OPTS BODY` — install option overrides for the duration of `body`.
    Within {
        opts: Options<'a>,
        body: Box<Spanned<Ast<'a>>>,
    },
    /// `grant CAPS BODY` — attenuate active capabilities across `body`.
    Grant {
        caps: Options<'a>,
        body: Box<Spanned<Ast<'a>>>,
    },
    /// `audit BODY` — run `body` while recording an audit subtree.
    Audit { body: Box<Spanned<Ast<'a>>> },
    /// `spawn [TITLE] BODY` — run `body` on a worker of its own; the title
    /// names it to people.
    Spawn {
        title: Option<Box<Spanned<Ast<'a>>>>,
        body: Box<Spanned<Ast<'a>>>,
    },
    /// `gather BODY` — run `body`, owning the workers spawned inside it.
    Gather { body: Box<Spanned<Ast<'a>>> },
    /// `use PATH` — link a written path when the containing unit is checked.
    Use { path: Spanned<Box<Ast<'a>>> },
}

/// A form's written options: each label is syntax, each value a term.
pub type Options<'a> = Vec<(Cow<'a, str>, Spanned<Ast<'a>>)>;

// ── Utilities ────────────────────────────────────────────────────────────

/// Literal classification shared by parsing and elaboration. The numeral
/// grammar requires a decimal point for floats: `1e5` stays text, but `007`
/// and `1.50` denote numbers and print as `7` and `1.5`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum WordLiteral {
    Bool(bool),
    Int(i64),
    Float(Finite),
    /// A numeral its kind cannot hold: text as a word of a command line,
    /// refused everywhere else.
    TooLarge(Shape),
}

impl WordLiteral {
    pub(crate) fn classify(s: &str) -> Option<Self> {
        match s {
            "true" => Some(Self::Bool(true)),
            "false" => Some(Self::Bool(false)),
            _ => {
                let shape = numeral::shape(s)?;
                let held = match shape {
                    Shape::Int => s.parse().ok().map(Self::Int),
                    Shape::Float => s.parse().ok().and_then(Finite::new).map(Self::Float),
                };
                Some(held.unwrap_or(Self::TooLarge(shape)))
            }
        }
    }
}
