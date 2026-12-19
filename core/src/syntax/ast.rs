//! Abstract syntax tree: the parser's output, the elaborator's input, untyped
//! and shaped exactly like the surface syntax.
//!
//! Spans belong to [`Stmt`] wrappers and inner [`Spanned`] positions.
//! During elaboration an unspanned form inherits the enclosing span.

use crate::data::Finite;
use crate::path::TildePath;
use crate::source::Spanned;
use crate::syntax::numeral::{self, Shape};
use crate::syntax::{BinaryOp, Pattern, Redirects};
use serde::{Deserialize, Serialize};

/// Unquoted word, shaped once by the lexer. A separator under the host's
/// path rules (`/`, and `\` under Windows), or a `~` standing for home, marks
/// it as a path; a path head skips name lookup entirely.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Word {
    Plain(String),
    /// `./x`, `/bin/x`; under Windows `.\x`, `C:\x` too.
    Path(String),
    /// `~`, `~/x`
    Tilde(TildePath),
}

impl Word {
    pub(crate) fn as_plain(&self) -> Option<&str> {
        match self {
            Self::Plain(s) => Some(s),
            Self::Path(_) | Self::Tilde(_) => None,
        }
    }
}

/// An index key, classified by how it is written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IndexKey {
    Label(String),
    Position(usize),
    Data(Box<Ast>),
}

/// One syntactic form.
///
/// Surrounding syntax determines statement and value positions. `$[…]` is
/// a lexical mode for operators whose operands are ordinary atoms.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Ast {
    Word(Word),
    Literal(String),
    /// `$name`
    Variable(String),
    /// `pattern = expr`
    Let {
        pattern: Spanned<Pattern>,
        value: Spanned<Box<Self>>,
    },
    /// `return [<value>]` — the explicit lift from value to command.
    Return(Option<Spanned<Box<Self>>>),
    /// A head applied to arguments: `Exec` for command dispatch, `App` for a value.
    Call {
        head: Spanned<Head>,
        args: Vec<Spanned<Self>>,
    },
    /// A stage with redirects. `Exec` stores them on the invocation; other
    /// computations get a `Redirect` frame.
    Redirected {
        stage: Spanned<Box<Self>>,
        redirects: Box<Redirects<Self>>,
    },
    /// A control operator. Operand shape is fixed per [`ScopeAst`] variant;
    /// the parser checks arity.
    Scope(ScopeAst),
    /// `cmd1 | cmd2 | cmd3`
    Pipeline(Vec<Stmt>),
    /// `cmd1 ? cmd2 ? cmd3`
    Chain(Vec<Spanned<Self>>),
    /// `{ … }`
    Block(Vec<Stmt>),
    /// `{ |param| … }` — always exactly one parameter; the parser curries the
    /// rest into nested lambdas.
    Lambda {
        param: Spanned<Pattern>,
        body: Vec<Stmt>,
    },
    /// `()` — punctuation that denotes the unit value, like `[]` and `[:]`,
    /// and so not a word.
    Unit,
    /// `[a, b, c]`
    List(Vec<ListElem>),
    /// `[key: val, key: val]` — every key a static label.
    Record(Vec<RecordEntry>),
    /// `[:]`, `[:, key: val]`, `[$k: val]`: the keys are data.
    Map(Vec<MapEntry>),
    /// `"hello $name"`, one segment per literal fragment or `$…` insertion.
    Interpolation(Vec<Spanned<Self>>),
    /// `` `label `` or `` `label payload ``, where the payload is the next
    /// adjacent atom and `label` drops its backtick.
    Tag {
        label: String,
        payload: Option<Spanned<Box<Self>>>,
    },
    /// Sum elimination: the written tags determine the alternatives for
    /// exhaustiveness checking.
    Case {
        scrutinee: Spanned<Box<Self>>,
        arms: Vec<CaseArm>,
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
        keys: Vec<Spanned<IndexKey>>,
    },
    /// `!atom`; the span covers the `!` along with the operand.
    Force(Spanned<Box<Self>>),
    /// `f ...x` splices the elements into argv; `f [...x]` passes one list argument.
    Spread(Spanned<Box<Self>>),
    /// `if cond then [elsif cond then]* [else else_]`. Without `else`, the
    /// result is Unit; with it, all branches must agree on a type.
    If {
        branches: Vec<IfBranch>,
        else_: Option<Spanned<Box<Self>>>,
    },
}

/// One arm of an [`Ast::Case`]: a literal tag and the computation to run when
/// the scrutinee carries it.
///
/// The *set* of alternatives is syntax; an alternative's body is a function of
/// the payload.  So `body` is the arm's own `{ |p| … }` — an [`Ast::Lambda`] —
/// or a name holding one; elaboration refuses any other atom that would run
/// before the `case` chose.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaseArm {
    pub tag: Spanned<String>,
    pub(crate) body: Spanned<Box<Ast>>,
}

/// One branch of an [`Ast::If`]: a condition and the body to run when that
/// condition is the first to match.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IfBranch {
    pub(crate) cond: Spanned<Box<Ast>>,
    pub(crate) body: Spanned<Box<Ast>>,
}

/// One statement of a sequence: a program, a block body, a lambda body, a
/// pipeline stage.
///
/// The span covers the entire statement, from first token to last. A synthetic
/// statement leaves the elaborator's current span unchanged.
pub(crate) type Stmt = Spanned<Ast>;

/// A parsed command head, classified for dispatch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Head {
    /// Bare name, subject to value/handler/builtin/PATH lookup.
    Bare(String),
    /// `^name` — external programs only, and exempt from the reserved-word
    /// ban, so `^try` runs the program of that name.
    ExternalName(String),
    /// A [`Word::Path`] head: `./x`, `/bin/x`.
    Path(String),
    /// `~/x`; a lone `~` is a value head.
    TildePath(TildePath),
    /// A value head: `$f`, `!$f`, a block literal, `$[…]`, a literal word,
    /// a lone `~`.
    Value(Box<Ast>),
}

/// Element of a list literal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ListElem {
    Single(Spanned<Ast>),
    /// `...expr` — splice `expr`'s elements into this list.
    Spread(Spanned<Ast>),
}

/// Entry of a record literal; no variant can carry a computed key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RecordEntry {
    /// A written label and its value.
    Field {
        key: Spanned<String>,
        value: Spanned<Ast>,
    },
    /// `...expr` — splice another record's fields into this one.
    Spread(Spanned<Ast>),
}

/// Entry of a map literal; a key is data, so no variant can carry a tag.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MapEntry {
    /// A string key and its value.
    Entry {
        key: Spanned<Ast>,
        value: Spanned<Ast>,
    },
    /// `...expr` — splice another map's entries into this one.
    Spread(Spanned<Ast>),
}

/// Operand shape of a control-operator scope form, one variant per surface
/// keyword.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ScopeAst {
    /// `try BODY HANDLER` — run `body`; on error, dispatch to `handler`.
    Try { body: Box<Ast>, handler: Box<Ast> },
    /// `guard ACQUIRE BODY RELEASE` — acquire a resource, run the body, then release.
    Guard {
        acquire: Box<Ast>,
        body: Box<Ast>,
        release: Box<Ast>,
    },
    /// `within OPTS BODY` — install option overrides for the duration of `body`.
    Within { opts: Options, body: Box<Ast> },
    /// `grant CAPS BODY` — attenuate active capabilities across `body`.
    Grant { caps: Options, body: Box<Ast> },
    /// `audit BODY` — run `body` while recording an audit subtree.
    Audit { body: Box<Ast> },
    /// `spawn [TITLE] BODY` — run `body` on a worker of its own; the title
    /// names it to people.
    Spawn {
        title: Option<Box<Spanned<Ast>>>,
        body: Box<Ast>,
    },
    /// `gather BODY` — run `body`, owning the workers spawned inside it.
    Gather { body: Box<Ast> },
    /// `use PATH` — link a written path when the containing unit is checked.
    Use { path: Spanned<Box<Ast>> },
}

/// A form's written options: each label is syntax, each value a term.
pub type Options = Vec<(String, Spanned<Ast>)>;

// ── Utilities ────────────────────────────────────────────────────────────

/// Literal classification shared by parsing and elaboration. The numeral
/// grammar requires a decimal point for floats: `1e5` stays text, but `007`
/// and `1.50` denote numbers and print as `7` and `1.5`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum WordLiteral {
    Bool(bool),
    Int(i64),
    Float(Finite),
}

impl WordLiteral {
    pub(crate) fn classify(s: &str) -> Option<Self> {
        match s {
            "true" => Some(Self::Bool(true)),
            "false" => Some(Self::Bool(false)),
            _ => match numeral::shape(s)? {
                Shape::Int => s.parse().ok().map(Self::Int),
                // A Float is finite by construction; an overflowing
                // literal like 1.0e999 stays a plain word.
                Shape::Float => s.parse().ok().and_then(Finite::new).map(Self::Float),
            },
        }
    }
}
