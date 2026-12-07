//! The type language of the Hindley-Milner checker.  Data only: unification
//! lives in `typecheck::unify`, rendering in `fmt`.
//!
//! The discipline is call-by-push-value — `Ty` classifies data at rest, `CompTy`
//! effectful processes, and the two meet at `Thunk` (CBPV's `U`) and `Return`
//! (`F`).

mod exec_arg;
mod fmt;
mod kind;
mod scheme;
mod site;
mod typed;

use std::sync::{Arc, LazyLock};

pub use exec_arg::RefusedArg;
pub(crate) use fmt::show;
pub(crate) use kind::Head;
pub use kind::Kind;
pub use scheme::{Binders, Scheme};
pub use site::{
    CompIx, CompShape, Fields, Fixings, GradeShape, Graph, Ix, Node, Nodes, Roots, Site, Tail,
    ValIx, ValShape,
};
pub(crate) use site::{Fixed, MAX_UNIFY_DEPTH, RawGraph, RawSite, Side, UnitId, on_graph_stack};
pub use typed::{
    Typed, closed_record, closed_variant, field_ty, open_record, open_variant, optional_ty,
    record_row, variant_row,
};

impl From<Side> for crate::fact::NumberOrText {
    fn from(side: Side) -> Self {
        match side {
            Side::Number => Self::Number,
            Side::Text => Self::Text,
        }
    }
}

/// The sigil that marks a tag: bare on the label itself, written where a
/// variant or a tag label is shown.
pub const TAG_PREFIX: char = '`';

/// Unification variable for value types.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct TyVar(pub u32);

/// Unification variable for row tails, in records and in variants alike.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct RowVar(pub u32);

/// Unification variable for computation types.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct CompTyVar(pub u32);

/// A variable of any of the four sorts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Var {
    Ty(TyVar),
    Comp(CompTyVar),
    Row(RowVar),
    Grade(GradeVar),
}

/// Declares an `Arc`-wrapped node handle of one sort.
macro_rules! handle {
    ($(#[$doc:meta])* $handle:ident over $node:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
        #[serde(transparent)]
        pub struct $handle(Arc<$node>);

        impl $handle {
            /// Wrap `node` in a shared handle.
            pub fn new(node: $node) -> Self {
                Self(Arc::new(node))
            }

            /// The one layer of structure this handle stands for.
            pub fn node(&self) -> &$node {
                &self.0
            }
        }
    };
}

handle! {
    /// A value type (`A` in CBPV).
    Ty over TyNode
}

handle! {
    /// A row of labelled fields or variant cases.
    Row over RowNode
}

handle! {
    /// A computation type (`B` in CBPV).
    CompTy over CompTyNode
}

/// One layer of a value type, whose children are handles.  `Var` is a
/// unification variable, gone by the end of inference.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum TyNode {
    Unit,
    Bytes,
    Bool,
    Int,
    Float,
    String,
    List(Ty),
    Map(Ty), // String-keyed
    Record(Row),
    /// Tagged sum, dual to `Record` and over the same `Row`.  Which alphabet a
    /// row's labels are drawn from is [`Label`]'s to say, and `unify_row`
    /// refuses a row that mixes the two.
    Variant(Row),
    Thunk(CompTy),
    /// A suspended producer of grade `ε` and value `α`: `await` of a
    /// `Handle^ε α` is an `F^ε α`.
    Handle(Grade, Ty),
    Var(TyVar),
}

/// The six types with no components, built once and cloned by refcount.
macro_rules! leaves {
    ($($name:ident => $variant:ident),* $(,)?) => {
        $(pub fn $name() -> Self {
            static LEAF: LazyLock<Ty> = LazyLock::new(|| Ty::new(TyNode::$variant));
            LEAF.clone()
        })*
    };
}

impl Ty {
    leaves! {
        unit => Unit,
        bytes => Bytes,
        bool => Bool,
        int => Int,
        float => Float,
        string => String,
    }

    pub fn list(elem: Self) -> Self {
        Self::new(TyNode::List(elem))
    }

    pub fn map(elem: Self) -> Self {
        Self::new(TyNode::Map(elem))
    }

    pub fn record(row: Row) -> Self {
        Self::new(TyNode::Record(row))
    }

    pub fn variant(row: Row) -> Self {
        Self::new(TyNode::Variant(row))
    }

    pub fn thunk(body: CompTy) -> Self {
        Self::new(TyNode::Thunk(body))
    }

    pub fn handle(grade: Grade, ty: Self) -> Self {
        Self::new(TyNode::Handle(grade, ty))
    }

    pub fn var(v: TyVar) -> Self {
        Self::new(TyNode::Var(v))
    }

    /// This record type with one more field.
    ///
    /// # Panics
    /// On a type that is not a record.
    #[must_use]
    pub fn extend(&self, field: &str, ty: Self) -> Self {
        let TyNode::Record(row) = self.node() else {
            panic!("extend: not a record type");
        };
        Self::record(Row::extend(Label::Field(field.into()), ty, row.clone()))
    }

    /// An argv: `List String`, and the one place that type is written down.
    /// Every argv boundary — a handler arm, a base frame, an external — takes
    /// this and nothing else, because every element crosses it rendered.
    pub fn argv() -> Self {
        Self::list(Self::string())
    }
}

/// One layer of a row: a finite sequence of labelled fields, closed by `Empty`
/// or left open by a tail variable.
///
/// `Unifier::unify_row` pairs labels wherever they sit on the two spines, as
/// the Rémy (1989) rewrite would, and each open tail takes the other side's
/// leftovers over one shared fresh tail.
///
/// `Empty` says *every label not on the spine is absent*.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum RowNode {
    Empty,
    Extend(Label, Ty, Row),
    Var(RowVar),
}

impl Row {
    pub fn empty() -> Self {
        static EMPTY: LazyLock<Row> = LazyLock::new(|| Row::new(RowNode::Empty));
        EMPTY.clone()
    }

    pub fn extend(label: Label, ty: Ty, rest: Self) -> Self {
        Self::new(RowNode::Extend(label, ty, rest))
    }

    pub fn var(v: RowVar) -> Self {
        Self::new(RowNode::Var(v))
    }

    /// The spine, outermost link first.
    fn spine(&self) -> impl Iterator<Item = &Self> {
        std::iter::successors(Some(self), |row| match row.node() {
            RowNode::Extend(_, _, rest) => Some(rest),
            _ => None,
        })
    }

    /// The spine's fields, each label once at its head payload: where
    /// selection and `unify_row` stop looking.
    pub fn fields(&self) -> impl Iterator<Item = (&Label, &Ty)> {
        let mut seen = std::collections::HashSet::new();
        self.spine()
            .map_while(|row| match row.node() {
                RowNode::Extend(label, ty, _) => Some((label, ty)),
                _ => None,
            })
            .filter(move |(label, _)| seen.insert(*label))
    }

    /// What closes the spine: `Empty`, or the variable that leaves it open.
    pub fn tail(&self) -> &Self {
        self.spine().last().unwrap_or(self)
    }

    /// Whether a label off the spine may yet turn out to be there.
    pub fn is_open(&self) -> bool {
        matches!(self.tail().node(), RowNode::Var(_))
    }
}

/// A row label together with the alphabet it is drawn from.
///
/// A record's field names and a variant's constructors are different labels
/// however they are spelled, so no spelling of one can pass for the other.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub enum Label {
    Field(String),
    Case(String),
}

impl Label {
    /// The label as written, without the backtick a tag is printed with.
    pub fn name(&self) -> &str {
        match self {
            Self::Field(s) | Self::Case(s) => s,
        }
    }
}

impl std::fmt::Display for Label {
    /// How a label reads back to the user: a tag wears its sigil.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Field(s) => write!(f, "{s}"),
            Self::Case(s) => write!(f, "{TAG_PREFIX}{s}"),
        }
    }
}

/// Unification variable for grades.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct GradeVar(pub u32);

/// What an `F` produces: a value, or its output.  Atomic — a variable binds
/// only to `Value` or `Output` — so grades need no occurs check and no kind.
///
/// Invariant, kept by the rules rather than the representation: `Output` is
/// only ever paired with `Unit`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub enum Grade {
    Value,
    Output,
    Var(GradeVar),
}

/// One layer of a computation type, whose children are handles.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum CompTyNode {
    /// `F A` under a grade: `F^p A` returns a value `A`; `F^w Unit` is a
    /// command, whose value is its output.
    Return(Grade, Ty),
    /// `A -> B`.
    Fun(Ty, CompTy),
    /// Unification variable.
    Var(CompTyVar),
}

impl CompTy {
    pub fn ret(grade: Grade, ty: Ty) -> Self {
        Self::new(CompTyNode::Return(grade, ty))
    }

    pub fn fun(param: Ty, body: Self) -> Self {
        Self::new(CompTyNode::Fun(param, body))
    }

    pub fn var(v: CompTyVar) -> Self {
        Self::new(CompTyNode::Var(v))
    }

    /// A computation returning `ty`.
    pub fn pure(ty: Ty) -> Self {
        Self::ret(Grade::Value, ty)
    }

    /// A command: it produces output and nothing else.
    pub fn command() -> Self {
        Self::ret(Grade::Output, Ty::unit())
    }

    /// `Fun(p₁, Fun(p₂, …, tail))`.
    pub fn arrows(
        params: impl IntoIterator<Item = Ty, IntoIter: DoubleEndedIterator>,
        tail: Self,
    ) -> Self {
        params
            .into_iter()
            .rev()
            .fold(tail, |body, param| Self::fun(param, body))
    }
}
