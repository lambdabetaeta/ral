//! Call-by-push-value intermediate representation: the target of
//! elaboration ([`crate::elaborator`]), the input to evaluation.
//!
//! [`Val`] is inert; effects occur in [`Comp`]. [`Spanned`] carries the
//! source range of computations and of value positions used for diagnostic
//! blame; `None` marks a synthetic position.

use crate::data::{Finite, Str};
use crate::fact::DecodeFailure;
use crate::path::Abbrev;
use crate::source::{Source, SourceOrigin, Span, Spanned};
use crate::syntax::{
    BinaryOp, Elem, Keyed, Name, Pattern, Redirects, StderrTarget, StdinSource, has_stack,
    on_term_stack,
};
use crate::ty::{Scheme, SiteCell};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::ops::Deref;
use std::sync::{Arc, OnceLock};
use strum::IntoStaticStr;

// ── Values ──────────────────────────────────────────────────────────────

/// A binder only the compiler writes: no source text can name it.
pub(crate) fn synthetic(tag: &str, n: usize) -> Name {
    format!("!{tag}{n}").into()
}

pub(crate) fn is_synthetic(name: &str) -> bool {
    name.starts_with('!')
}

/// Every name a shape mentions free, in taken branches or not: sorted,
/// distinct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occ(Arc<[Name]>);

impl Occ {
    pub(crate) fn of(shape: &(impl Mentions + ?Sized)) -> Self {
        let mut free = FreeNames::default();
        shape.mentions(&mut free);
        let mut refs = free.met;
        refs.sort_unstable();
        refs.dedup();
        Self(refs.into_iter().cloned().collect())
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn contains(&self, name: &str) -> bool {
        self.0.binary_search_by(|n| n.as_ref().cmp(name)).is_ok()
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = &Name> {
        self.0.iter()
    }
}

/// The free names met so far, and how many enclosing binders bind each name.
#[derive(Default)]
pub(crate) struct FreeNames<'a> {
    met: Vec<&'a Name>,
    bound: FxHashMap<&'a Name, usize>,
}

impl<'a> FreeNames<'a> {
    fn meet(&mut self, name: &'a Name) {
        if self.bound.get(name).is_none_or(|&binders| binders == 0) {
            self.met.push(name);
        }
    }

    fn under(&mut self, names: &[&'a Name], body: impl FnOnce(&mut Self)) {
        for &name in names {
            *self.bound.entry(name).or_default() += 1;
        }
        body(self);
        for &name in names {
            *self.bound.entry(name).or_default() -= 1;
        }
    }
}

/// A shape that names occur in: its free ones, in taken branches or not. A
/// nested [`Node`] answers from its cached [`Occ`].
pub(crate) trait Mentions {
    fn mentions<'a>(&'a self, out: &mut FreeNames<'a>);
}

impl Mentions for Comp {
    fn mentions<'a>(&'a self, out: &mut FreeNames<'a>) {
        Part::Comp(self).mentions(out);
    }
}

impl Mentions for Arc<Comp> {
    fn mentions<'a>(&'a self, out: &mut FreeNames<'a>) {
        self.as_ref().mentions(out);
    }
}

/// Every member's, under all their names: the group is one unit.
impl Mentions for Box<[(Name, Arc<Comp>)]> {
    fn mentions<'a>(&'a self, out: &mut FreeNames<'a>) {
        let names: Vec<_> = self.iter().map(|(name, _)| name).collect();
        out.under(&names, |out| {
            for (_name, member) in self {
                member.mentions(out);
            }
        });
    }
}

impl Mentions for Fields {
    fn mentions<'a>(&'a self, out: &mut FreeNames<'a>) {
        for (_key, value) in self.iter() {
            Part::Val(&value.item).mentions(out);
        }
    }
}

/// An IR shape with lazily computed name occurrences.
#[derive(Debug, Clone)]
pub struct Node<S> {
    shape: S,
    occ: OnceLock<Occ>,
    /// The text that a block, a group or a module was written in, which lives
    /// as long as it does.
    source: OnceLock<Arc<Source>>,
}

impl<S> Node<S> {
    pub(crate) fn new(shape: S) -> Arc<Self> {
        Arc::new(Self::from(shape))
    }

    pub fn shape(&self) -> &S {
        &self.shape
    }

    /// Hold `source`, the text that this was written in; false if it does already.
    pub(crate) fn hold(&self, source: &Arc<Source>) -> bool {
        self.source.set(Arc::clone(source)).is_ok()
    }

    pub(crate) fn occ(&self) -> &Occ
    where
        S: Mentions,
    {
        self.occ.get_or_init(|| Occ::of(&self.shape))
    }
}

impl<S: PartialEq> PartialEq for Node<S> {
    fn eq(&self, other: &Self) -> bool {
        self.shape == other.shape
    }
}

/// Occurrences start uncached and the text unheld, including after decoding.
impl<S> From<S> for Node<S> {
    fn from(shape: S) -> Self {
        Self {
            shape,
            occ: OnceLock::new(),
            source: OnceLock::new(),
        }
    }
}

impl<S: Serialize> Serialize for Node<S> {
    fn serialize<Ser: serde::Serializer>(&self, serializer: Ser) -> Result<Ser::Ok, Ser::Error> {
        self.shape.serialize(serializer)
    }
}

impl<'de, S: Deserialize<'de>> Deserialize<'de> for Node<S> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        S::deserialize(deserializer).map(Self::from)
    }
}

pub type ThunkNode = Node<Arc<Comp>>;
pub type GroupNode = Node<Box<[(Name, Arc<Comp>)]>>;
/// A record or map node's fields: ascending by key and distinct, which
/// admission checks of a decoded one.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Fields(Vec<(Name, Spanned<Val>)>);
pub type FieldsNode = Node<Fields>;
/// A record update's entries, in written order; the checker refuses equal keys.
pub type UpdateFields = Box<[(Name, Spanned<Val>)]>;

/// The CBPV value category: inert terms, including the typed literals of `$[…]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, IntoStaticStr)]
pub enum Val {
    Unit,
    String(Str),
    Int(i64),
    Float(Finite),
    Bool(bool),
    Variable(Name),
    /// A suspended computation, eliminated by [`CompKind::Force`]: `⟨M,
    /// ρ|occ(M)⟩`.
    Thunk(Arc<ThunkNode>),
    /// A plain list literal: no spread, so every element is here already.
    List(Box<[Spanned<Self>]>),
    /// `[key: val, …]`: static labels, no spread.
    Record(Arc<FieldsNode>),
    /// `[:, key: val, …]`: keys written out, no spread.
    Map(Arc<FieldsNode>),
    /// The label has no leading backtick; a bare tag carries `Unit`.
    Variant {
        label: Name,
        payload: Box<Self>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, IntoStaticStr)]
pub enum Key {
    Label(Str),
    Position(usize),
    Data(Val),
}

impl Val {
    /// `thunk M`, from an already-built `M`.
    pub(crate) fn thunk(comp: Arc<Comp>) -> Self {
        Self::Thunk(Node::new(comp))
    }

    /// A plain list literal with no spread.
    pub(crate) fn list(items: impl IntoIterator<Item = Spanned<Self>>) -> Self {
        Self::List(items.into_iter().collect())
    }
}

impl Deref for Fields {
    type Target = [(Name, Spanned<Val>)];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Fields {
    pub(crate) fn keys(&self) -> impl Iterator<Item = &Name> + Clone {
        self.iter().map(|(key, _)| key)
    }

    pub(crate) fn get(&self, key: &str) -> Option<&Spanned<Val>> {
        let at = self.0.binary_search_by(|(name, _)| name.as_ref().cmp(key));
        at.ok().map(|at| &self.0[at].1)
    }
}

/// The last of a repeated key wins.
impl FromIterator<(Name, Spanned<Val>)> for Fields {
    fn from_iter<I: IntoIterator<Item = (Name, Spanned<Val>)>>(entries: I) -> Self {
        let distinct: BTreeMap<_, _> = entries.into_iter().collect();
        Self(distinct.into_iter().collect())
    }
}

impl FieldsNode {
    pub(crate) fn from_entries(
        entries: impl IntoIterator<Item = (Name, Spanned<Val>)>,
    ) -> Arc<Self> {
        Self::new(entries.into_iter().collect())
    }
}

impl Val {
    /// `[key: val, …]`; the last of a repeated key wins.
    pub(crate) fn record(entries: impl IntoIterator<Item = (Name, Spanned<Self>)>) -> Self {
        Self::Record(FieldsNode::from_entries(entries))
    }

    /// `[:, key: val, …]`; the last of a repeated key wins.
    pub(crate) fn map(entries: impl IntoIterator<Item = (Name, Spanned<Self>)>) -> Self {
        Self::Map(FieldsNode::from_entries(entries))
    }
}

// ── Phrases ─────────────────────────────────────────────────────────────

/// A phrase of a checked unit, with its representation's stored schemes.
pub type UnitPhrase = Spanned<Phrase>;

/// A whole program (or `source`d file): the phrases run in order, each
/// extending the environment the next one sees.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Toplevel {
    pub phrases: Vec<UnitPhrase>,
    /// Stored session data the checker solved this unit's uses of, each to be
    /// admitted against that type before the first phrase runs.
    pub admits: Vec<(Name, SiteCell)>,
}

/// A checked module and where it was read from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Module {
    pub top: Node<Toplevel>,
    pub origin: SourceOrigin,
}

/// A `Phrase::Define`'s names, each with its checker-closed scheme.
pub type DefineSchemes<S = Arc<Scheme>> = Vec<(Name, S)>;

/// One top-level statement, checked unless `S` says it is not: the schemes
/// are the checker's, so elaboration holds none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, IntoStaticStr)]
pub enum Phrase<S = DefineSchemes> {
    /// `let p = M` at the top level: run M, extend the session environment.
    /// `schemes` has one entry per name `pattern` binds, closed and
    /// generalised by the checker — a destructuring `let` carries one per
    /// component.
    Define {
        pattern: Arc<Pattern>,
        comp: Arc<Comp>,
        schemes: S,
    },
    /// Any other statement.
    Run(Arc<Comp>),
}

/// Public bindings in the final environment, with their winning definition spans.
pub(crate) fn public_exports<S>(
    phrases: &[Spanned<Phrase<DefineSchemes<S>>>],
) -> BTreeMap<&Name, (&S, Option<Span>)> {
    phrases
        .iter()
        .filter_map(|phrase| match &phrase.item {
            Phrase::Define { schemes, .. } => Some((schemes, phrase.span)),
            Phrase::Run(_) => None,
        })
        .flat_map(|(schemes, span)| {
            schemes
                .iter()
                .filter(|(name, _)| !name.starts_with('_'))
                .map(move |(name, scheme)| (name, (scheme, span)))
        })
        .collect()
}

/// Elaborated phrases before type checking produces a [`Toplevel`].
pub type Unchecked = Vec<Spanned<Phrase<()>>>;

impl CompKind {
    /// Runs no block and no command, so it can neither read nor write.
    pub(crate) fn forces_nothing(&self) -> bool {
        on_term_stack(|| match self {
            Self::Return(_) | Self::Prim(_) | Self::Abbrev(_) => true,
            Self::If { then, else_, .. } => {
                then.item.forces_nothing() && else_.item.forces_nothing()
            }
            Self::Bind { comp, rest, .. } => {
                comp.item.forces_nothing() && rest.item.forces_nothing()
            }
            _ => false,
        })
    }

    /// `comp` to `pattern`, then `rest`.
    pub(crate) fn bind(
        pattern: Pattern,
        comp: impl Into<Arc<Comp>>,
        rest: impl Into<Arc<Comp>>,
    ) -> Self {
        Self::Bind {
            comp: comp.into(),
            pattern: Arc::new(pattern),
            rest: rest.into(),
        }
    }
}

impl Toplevel {
    /// `self`, each of its blocks holding `source`, the text it was written in.
    pub(crate) fn holding(self, source: &Arc<Source>) -> Self {
        let Ok(()) = Part::Unit(&self).each(&mut |_way, part| {
            part.hold(source);
            Ok::<_, Infallible>(())
        });
        self
    }

    /// True for exactly one `Run(Exec(..))` phrase, regardless of runtime dispatch.
    pub(crate) fn is_single_command(&self) -> bool {
        let [phrase] = self.phrases.as_slice() else {
            return false;
        };
        let Phrase::Run(comp) = &phrase.item else {
            return false;
        };
        let mut comp: &Comp = comp;
        while let CompKind::Bind {
            comp: bound, rest, ..
        } = &comp.item
            && bound.item.forces_nothing()
        {
            comp = rest;
        }
        matches!(comp.item, CompKind::Exec(_))
    }

    /// The scheme each top-level name was closed at, the last `let` of a name
    /// winning as it does in the environment the phrases build.
    pub(crate) fn exported_schemes(&self) -> DefineSchemes {
        let last: std::collections::BTreeMap<_, _> = self
            .phrases
            .iter()
            .filter_map(|phrase| match &phrase.item {
                Phrase::Define { schemes, .. } => Some(schemes),
                Phrase::Run(_) => None,
            })
            .flatten()
            .map(|(name, scheme)| (name.clone(), scheme.clone()))
            .collect();
        last.into_iter().collect()
    }

    /// Every name any phrase can reference — the phrase-level analogue of
    /// [`Mentions`], for the same lease ledger.
    pub(crate) fn referenced_names(&self) -> Vec<&str> {
        let mut out = FreeNames::default();
        for phrase in &self.phrases {
            match &phrase.item {
                Phrase::Define { comp, .. } | Phrase::Run(comp) => comp.mentions(&mut out),
            }
        }
        out.met.into_iter().map(AsRef::as_ref).collect()
    }
}

// ── Computations ────────────────────────────────────────────────────────

/// A computation with the source span elaboration gave it — the type the
/// evaluator interprets.
pub type Comp = Spanned<CompKind>;

/// The CBPV computation category — the evaluator steps a program by
/// matching on this.  Variant docs use Levy's CBPV notation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, IntoStaticStr)]
pub enum CompKind {
    // CBPV core.
    /// return V — produce a value.
    Return(Val),
    /// force V — run a thunk.
    Force(Val),
    /// λ — evaluates to a closure.
    Lam {
        param: Name,
        body: Arc<Comp>,
    },
    /// `M V₁ … Vₙ`, `n ≥ 1`: push the arguments, then run `head`.
    /// Trailing redirects wrap application in [`CompKind::Redirect`].
    App {
        head: Arc<Comp>,
        args: Box<[Spanned<Val>]>,
    },
    /// M to p. N: run `comp`, bind its result, continue with `rest`.
    Bind {
        comp: Arc<Comp>,
        pattern: Arc<Pattern>,
        rest: Arc<Comp>,
    },
    /// M ⨟ N: run `first`, discard its result, continue with `rest`.
    Seq {
        first: Arc<Comp>,
        rest: Arc<Comp>,
    },
    /// The `index`-th member of a recursive group: `x⃗ : U C⃗ ⊢ Mᵢ : Cᵢ`, and the
    /// node has type `C_index`. A group of one is Levy's `rec x. M`.
    Rec {
        group: Arc<GroupNode>,
        index: usize,
    },
    /// `if V then M₁ else M₂` with `V : Bool` and `M₁, M₂ : C`.
    If {
        cond: Spanned<Val>,
        then: Arc<Comp>,
        else_: Arc<Comp>,
    },
    /// Levy's sum eliminator: one arm per tag, each a computation `Aᵢ → C`
    /// of the payload, and `rest`, a computation of the variant itself for the
    /// tags no arm names.  The alternatives are a finite list fixed at parse
    /// time, so exhaustiveness is always decided statically.
    Case {
        scrutinee: Spanned<Val>,
        arms: Vec<CaseArm>,
        rest: Option<Arc<Comp>>,
    },
    /// `try BODY HANDLER` — catch an error out of `body` and pass it to
    /// `handler`, a thunk of one argument.  `exits` has `codes`: `handler` gets
    /// its status if it is among them, and nothing else is caught.
    Try {
        codes: Option<Spanned<Val>>,
        body: Spanned<Val>,
        handler: Spanned<Val>,
    },
    /// Shield `acquire`, then install the release before calling `body resource`.
    /// Shield `release resource exit_case`; preserve the body's outcome unless release halts.
    Guard {
        acquire: Spanned<Val>,
        body: Spanned<Val>,
        release: Spanned<Val>,
    },
    /// Checker-inserted capture of `body`'s byte channel as lossless `Bytes`.
    Capture(Arc<Comp>),
    Prim(Prim),
    // Shell layer.
    /// Shell command invocation. Install its redirects after head admission,
    /// inside any enclosing capture.
    Exec(Exec),
    /// Two or more concurrent stages: stdout of stage N feeds stdin of stage N+1.
    Pipeline {
        stages: Vec<Arc<Comp>>,
    },
    /// Redirect frame around a computation such as `App` or a nested scope.
    Redirect {
        body: Arc<Comp>,
        redirects: Redirects<Val>,
    },
    /// `within OPTS BODY` — install option overrides for the duration of `body`.
    /// `opts` is a spread-free record node, as `grant`'s capabilities are.
    Within {
        opts: Arc<FieldsNode>,
        body: Spanned<Val>,
    },
    /// `grant CAPS BODY` — attenuate the active capability set across `body`.
    Grant {
        caps: Arc<FieldsNode>,
        body: Spanned<Val>,
    },
    /// `spawn [TITLE] BODY` — run `body` on a worker of its own and return its
    /// handle; the title names it to people.
    Spawn {
        title: Option<Spanned<Val>>,
        body: Spanned<Val>,
    },
    /// `gather BODY` — run `body`, owning the workers spawned inside it:
    /// they are joined at its return and ended at its halt.
    Gather {
        body: Spanned<Val>,
    },
    /// `audit BODY` — record an audit subtree over `body` and reify it as a
    /// `[outcome: `ok v | `err e, trail]` record.
    Audit {
        body: Spanned<Val>,
    },
    /// A `~` or `xdg:NAME` word in value position: its directory with the
    /// suffix appended. Never a value, since reading the store is an effect.
    Abbrev(Abbrev),
    /// A module linked at check time, run under the prelude alone.
    Use(Arc<Module>),
}

/// Drop glue recurses too. With little stack left, the part that makes a flat
/// form high is dropped on more.
impl Drop for CompKind {
    fn drop(&mut self) {
        if has_stack() {
            return;
        }
        let (Self::Bind { rest: high, .. }
        | Self::Seq { rest: high, .. }
        | Self::If { else_: high, .. }
        | Self::Lam { body: high, .. }) = self
        else {
            return;
        };
        let high = std::mem::replace(high, Arc::new(Spanned::synthetic(Self::Return(Val::Unit))));
        on_term_stack(|| drop(high));
    }
}

/// A fixed operation on values: no name is looked up and nothing runs inside it;
/// it may fail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, IntoStaticStr)]
pub enum Prim {
    /// Arithmetic, comparison, or equality.
    Binary(BinaryOp, Spanned<Val>, Spanned<Val>),
    /// Numeric negation, without choosing a zero's type.
    Negate(Val),
    Not(Val),
    /// Scalar rendering for interpolation.
    Render(Val),
    Concat(Box<[Val]>),
    /// Drop one trailing line terminator, then decode strict UTF-8.
    Decode(Val),
    Index {
        target: Val,
        key: Spanned<Key>,
    },
    Update {
        base: Spanned<Val>,
        fields: UpdateFields,
    },
    List(Box<[Elem<Spanned<Val>>]>),
    Map(Box<[Keyed<Spanned<Val>, Spanned<Val>>]>),
}

/// One arm of a [`CompKind::Case`]: a tag and a computation `Aᵢ → C` of its
/// payload — an unwrapped literal `{ |p| … }`, or a `Force` of a held value.
///
/// The bare label compares directly with [`Val::Variant`]'s label.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaseArm {
    pub tag: Spanned<Name>,
    pub(crate) body: Arc<Comp>,
}

/// Body of a [`CompKind::Exec`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Exec {
    pub(crate) head: CommandWord,
    /// Each element crosses rendered, whichever boundary it reaches — a
    /// handler arm, an argv builtin, or the syscall itself.
    pub(crate) argv: Box<[Elem<Spanned<Val>>]>,
    pub(crate) redirects: Redirects<Val>,
    /// The type the checker solved at a boundary call, which the boundary admits
    /// the value it lets in against.  Unchecked, `None` everywhere; checked,
    /// `None` means no boundary head, since that is decided by name resolution
    /// at run time.
    pub(crate) site: Option<SiteCell>,
}

/// The head of an [`Exec`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, IntoStaticStr)]
pub(crate) enum CommandWord {
    /// Resolved at evaluation time: env, then handlers, then a program.
    Name(Name),
    /// `^V`, and a path head: the program `text` names, past env, natives and
    /// handlers alike.
    Program {
        text: Spanned<Val>,
        /// The head as typed, or `^…` for a computed one.
        written: Name,
    },
}

impl CommandWord {
    pub(crate) fn written(&self) -> &Name {
        match self {
            Self::Name(written) | Self::Program { written, .. } => written,
        }
    }
}

// ── Parts ───────────────────────────────────────────────────────────────

/// A term component. Name collection and admission share [`Self::each`],
/// which matches every field so new fields cannot be omitted.
#[derive(Clone, Copy)]
pub(crate) enum Part<'a> {
    Comp(&'a Comp),
    Val(&'a Val),
    Thunk(&'a ThunkNode),
    Group(&'a GroupNode),
    /// Which member of its group a [`CompKind::Rec`] is.
    Member(usize, &'a GroupNode),
    Fields(&'a FieldsNode),
    Update(&'a UpdateFields),
    Head(&'a CommandWord),
    Site(&'a SiteCell),
    Unit(&'a Toplevel),
    Definition(&'a Pattern, &'a DefineSchemes),
    Scheme(&'a Scheme),
}

/// Path to a term component as spelled in the encoding.
#[derive(Clone, Copy)]
pub(crate) enum TermPath<'w> {
    Here,
    Field(&'w Self, &'static str),
    Index(&'w Self, usize),
    Payload(&'w Self, &'static str),
}

impl TermPath<'_> {
    fn field(&self, name: &'static str) -> TermPath<'_> {
        TermPath::Field(self, name)
    }

    fn index(&self, index: usize) -> TermPath<'_> {
        TermPath::Index(self, index)
    }

    /// Into the variant that `shape` is.
    fn within(&self, shape: impl Into<&'static str>) -> TermPath<'_> {
        TermPath::Payload(self, shape.into())
    }

    /// `failure`, met at the end of this way.
    pub(crate) fn locate(&self, failure: DecodeFailure) -> DecodeFailure {
        match *self {
            Self::Here => failure,
            Self::Field(from, name) => from.locate(failure.field(name)),
            Self::Index(from, index) => from.locate(failure.index(index.into())),
            Self::Payload(from, tag) => from.locate(failure.payload(tag)),
        }
    }
}

impl<'a> From<&'a Comp> for Part<'a> {
    fn from(comp: &'a Comp) -> Self {
        Self::Comp(comp)
    }
}

impl<'a> From<&'a Toplevel> for Part<'a> {
    fn from(unit: &'a Toplevel) -> Self {
        Self::Unit(unit)
    }
}

impl<'a> From<&'a Scheme> for Part<'a> {
    fn from(scheme: &'a Scheme) -> Self {
        Self::Scheme(scheme)
    }
}

impl<'a> Part<'a> {
    /// Show `see` each part directly beneath this one, and the way there.
    ///
    /// # Errors
    /// The first that `see` returns.
    pub(crate) fn each<E>(
        self,
        see: &mut impl FnMut(&TermPath<'_>, Self) -> Result<(), E>,
    ) -> Result<(), E> {
        let here = TermPath::Here;
        match self {
            Self::Comp(Spanned { item, span: _ }) => Self::of_kind(item, &here.field("item"), see),
            Self::Val(value) => {
                let at = here.within(value);
                match value {
                    Val::Unit
                    | Val::String(_)
                    | Val::Int(_)
                    | Val::Float(_)
                    | Val::Bool(_)
                    | Val::Variable(_) => Ok(()),
                    Val::Thunk(node) => see(&at, Self::Thunk(node)),
                    Val::List(items) => (items.iter().enumerate())
                        .try_for_each(|(i, item)| Self::spanned(item, &at.index(i), see)),
                    Val::Record(node) | Val::Map(node) => see(&at, Self::Fields(node)),
                    Val::Variant { label: _, payload } => {
                        see(&at.field("payload"), Self::Val(payload))
                    }
                }
            }
            Self::Thunk(node) => see(&here, Self::Comp(node.shape())),
            Self::Group(node) => {
                (node.shape().iter().enumerate()).try_for_each(|(i, (_name, member))| {
                    see(&here.index(i).index(1), Self::Comp(member))
                })
            }
            Self::Fields(node) => {
                (node.shape().iter().enumerate()).try_for_each(|(i, (_key, value))| {
                    Self::spanned(value, &here.index(i).index(1), see)
                })
            }
            Self::Update(entries) => {
                (entries.iter().enumerate()).try_for_each(|(i, (_key, value))| {
                    Self::spanned(value, &here.index(i).index(1), see)
                })
            }
            Self::Unit(Toplevel { phrases, admits }) => {
                let at = here.field("phrases");
                for (i, Spanned { item, span: _ }) in phrases.iter().enumerate() {
                    match (item, at.index(i).field("item").within(item)) {
                        (
                            Phrase::Define {
                                pattern,
                                comp,
                                schemes,
                            },
                            at,
                        ) => {
                            see(&at.field("schemes"), Self::Definition(pattern, schemes))?;
                            see(&at.field("comp"), Self::Comp(comp))?;
                        }
                        (Phrase::Run(comp), at) => see(&at, Self::Comp(comp))?,
                    }
                }
                let at = here.field("admits");
                (admits.iter().enumerate())
                    .try_for_each(|(i, (_name, site))| see(&at.index(i).index(1), Self::Site(site)))
            }
            Self::Definition(_pattern, schemes) => {
                (schemes.iter().enumerate()).try_for_each(|(i, (_name, scheme))| {
                    see(&here.index(i).index(1), Self::Scheme(scheme))
                })
            }
            Self::Head(head @ CommandWord::Program { text, .. }) => {
                Self::spanned(text, &here.within(head).field("text"), see)
            }
            Self::Head(CommandWord::Name(_))
            | Self::Member(..)
            | Self::Site(_)
            | Self::Scheme(_) => Ok(()),
        }
    }

    fn spanned<E>(
        Spanned { item, span: _ }: &'a Spanned<Val>,
        at: &TermPath<'_>,
        see: &mut impl FnMut(&TermPath<'_>, Self) -> Result<(), E>,
    ) -> Result<(), E> {
        see(&at.field("item"), Self::Val(item))
    }

    fn of_kind<E>(
        kind: &'a CompKind,
        at: &TermPath<'_>,
        see: &mut impl FnMut(&TermPath<'_>, Self) -> Result<(), E>,
    ) -> Result<(), E> {
        let at = at.within(kind);
        match kind {
            CompKind::Return(value) | CompKind::Force(value) => see(&at, Self::Val(value)),
            CompKind::Lam { param: _, body } => see(&at.field("body"), Self::Comp(body)),
            CompKind::App { head, args } => {
                see(&at.field("head"), Self::Comp(head))?;
                let at = at.field("args");
                (args.iter().enumerate())
                    .try_for_each(|(i, arg)| Self::spanned(arg, &at.index(i), see))
            }
            CompKind::Bind {
                comp,
                pattern: _,
                rest,
            } => {
                see(&at.field("comp"), Self::Comp(comp))?;
                see(&at.field("rest"), Self::Comp(rest))
            }
            CompKind::Seq { first, rest } => {
                see(&at.field("first"), Self::Comp(first))?;
                see(&at.field("rest"), Self::Comp(rest))
            }
            CompKind::Rec { group, index } => {
                see(&at.field("index"), Self::Member(*index, group))?;
                see(&at.field("group"), Self::Group(group))
            }
            CompKind::If { cond, then, else_ } => {
                Self::spanned(cond, &at.field("cond"), see)?;
                see(&at.field("then"), Self::Comp(then))?;
                see(&at.field("else_"), Self::Comp(else_))
            }
            CompKind::Case {
                scrutinee,
                arms,
                rest,
            } => {
                Self::spanned(scrutinee, &at.field("scrutinee"), see)?;
                for (i, CaseArm { tag: _, body }) in arms.iter().enumerate() {
                    see(&at.field("arms").index(i).field("body"), Self::Comp(body))?;
                }
                (rest.iter()).try_for_each(|rest| see(&at.field("rest"), Self::Comp(rest)))
            }
            CompKind::Try {
                codes,
                body,
                handler,
            } => {
                (codes.iter())
                    .try_for_each(|codes| Self::spanned(codes, &at.field("codes"), see))?;
                Self::spanned(body, &at.field("body"), see)?;
                Self::spanned(handler, &at.field("handler"), see)
            }
            CompKind::Guard {
                acquire,
                body,
                release,
            } => {
                Self::spanned(acquire, &at.field("acquire"), see)?;
                Self::spanned(body, &at.field("body"), see)?;
                Self::spanned(release, &at.field("release"), see)
            }
            CompKind::Capture(body) => see(&at, Self::Comp(body)),
            CompKind::Prim(prim) => Self::of_prim(prim, &at, see),
            CompKind::Exec(Exec {
                head,
                argv,
                redirects,
                site,
            }) => {
                see(&at.field("head"), Self::Head(head))?;
                Self::elems(argv, &at.field("argv"), see)?;
                Self::redirects(redirects, &at.field("redirects"), see)?;
                (site.iter()).try_for_each(|site| see(&at.field("site"), Self::Site(site)))
            }
            CompKind::Pipeline { stages } => (stages.iter().enumerate())
                .try_for_each(|(i, stage)| see(&at.field("stages").index(i), Self::Comp(stage))),
            CompKind::Redirect { body, redirects } => {
                see(&at.field("body"), Self::Comp(body))?;
                Self::redirects(redirects, &at.field("redirects"), see)
            }
            CompKind::Within { opts, body } => {
                see(&at.field("opts"), Self::Fields(opts))?;
                Self::spanned(body, &at.field("body"), see)
            }
            CompKind::Grant { caps, body } => {
                see(&at.field("caps"), Self::Fields(caps))?;
                Self::spanned(body, &at.field("body"), see)
            }
            CompKind::Spawn { title, body } => {
                (title.iter())
                    .try_for_each(|title| Self::spanned(title, &at.field("title"), see))?;
                Self::spanned(body, &at.field("body"), see)
            }
            CompKind::Gather { body } | CompKind::Audit { body } => {
                Self::spanned(body, &at.field("body"), see)
            }
            CompKind::Abbrev(_) => Ok(()),
            CompKind::Use(module) => {
                let Module { top, origin: _ } = &**module;
                see(&at.field("top"), Self::Unit(top.shape()))
            }
        }
    }

    fn of_prim<E>(
        prim: &'a Prim,
        at: &TermPath<'_>,
        see: &mut impl FnMut(&TermPath<'_>, Self) -> Result<(), E>,
    ) -> Result<(), E> {
        let at = at.within(prim);
        match prim {
            Prim::Binary(_op, lhs, rhs) => {
                Self::spanned(lhs, &at.index(1), see)?;
                Self::spanned(rhs, &at.index(2), see)
            }
            Prim::Negate(value) | Prim::Not(value) | Prim::Render(value) | Prim::Decode(value) => {
                see(&at, Self::Val(value))
            }
            Prim::Concat(parts) => (parts.iter().enumerate())
                .try_for_each(|(i, part)| see(&at.index(i), Self::Val(part))),
            Prim::Index {
                target,
                key: Spanned { item: key, span: _ },
            } => {
                see(&at.field("target"), Self::Val(target))?;
                match key {
                    Key::Data(value) => {
                        see(&at.field("key").field("item").within(key), Self::Val(value))
                    }
                    Key::Label(_) | Key::Position(_) => Ok(()),
                }
            }
            Prim::Update { base, fields } => {
                Self::spanned(base, &at.field("base"), see)?;
                see(&at.field("fields"), Self::Update(fields))
            }
            Prim::List(elems) => Self::elems(elems, &at, see),
            Prim::Map(entries) => entries.iter().enumerate().try_for_each(|(i, entry)| {
                match (entry, at.index(i).within(entry)) {
                    (Keyed::Entry(key, value), at) => {
                        Self::spanned(key, &at.index(0), see)?;
                        Self::spanned(value, &at.index(1), see)
                    }
                    (Keyed::Spread(value), at) => Self::spanned(value, &at, see),
                }
            }),
        }
    }

    fn elems<E>(
        elems: &'a [Elem<Spanned<Val>>],
        at: &TermPath<'_>,
        see: &mut impl FnMut(&TermPath<'_>, Self) -> Result<(), E>,
    ) -> Result<(), E> {
        (elems.iter().enumerate())
            .try_for_each(|(i, elem)| Self::spanned(elem.slot(), &at.index(i).within(elem), see))
    }

    fn redirects<E>(
        redirects: &'a Redirects<Val>,
        at: &TermPath<'_>,
        see: &mut impl FnMut(&TermPath<'_>, Self) -> Result<(), E>,
    ) -> Result<(), E> {
        let Redirects {
            stdin,
            stdout,
            stderr,
        } = redirects;
        if let Some(source @ (StdinSource::File(value) | StdinSource::Here(value))) = stdin {
            see(&at.field("stdin").within(source), Self::Val(value))?;
        }
        if let Some((_mode, value)) = stdout {
            see(&at.field("stdout").index(1), Self::Val(value))?;
        }
        match stderr {
            Some(target @ StderrTarget::File(_mode, value)) => see(
                &at.field("stderr").within(target).index(1),
                Self::Val(value),
            ),
            Some(StderrTarget::Stdout) | None => Ok(()),
        }
    }

    fn hold(self, source: &Arc<Source>) {
        let new = match self {
            Self::Thunk(node) => node.hold(source),
            // Met once from each of its members.
            Self::Group(node) => node.hold(source),
            // A linked module's blocks hold its own.
            Self::Unit(_) => false,
            _ => true,
        };
        if new {
            on_term_stack(|| {
                let Ok(()) = self.each(&mut |_way, part| {
                    part.hold(source);
                    Ok::<_, Infallible>(())
                });
            });
        }
    }

    fn mentions(self, out: &mut FreeNames<'a>) {
        match self {
            Self::Val(Val::Variable(name)) | Self::Head(CommandWord::Name(name)) => out.meet(name),
            Self::Thunk(node) => node.occ().names().for_each(|name| out.meet(name)),
            Self::Group(node) => node.occ().names().for_each(|name| out.meet(name)),
            Self::Fields(node) => node.occ().names().for_each(|name| out.meet(name)),
            Self::Comp(Spanned {
                item: CompKind::Lam { param, body },
                span: _,
            }) => on_term_stack(|| out.under(&[param], |out| Part::Comp(body).mentions(out))),
            Self::Comp(Spanned {
                item:
                    CompKind::Bind {
                        comp,
                        pattern,
                        rest,
                    },
                span: _,
            }) => on_term_stack(|| {
                Part::Comp(comp).mentions(out);
                out.under(&pattern.names(), |out| Part::Comp(rest).mentions(out));
            }),
            // A linked module is closed under the prelude, not the importer.
            Self::Unit(_)
            | Self::Member(..)
            | Self::Site(_)
            | Self::Definition(..)
            | Self::Scheme(_) => {}
            Self::Comp(_) | Self::Val(_) | Self::Update(_) | Self::Head(_) => {
                on_term_stack(|| {
                    let Ok(()) = self.each(&mut |_way, part| {
                        part.mentions(out);
                        Ok::<_, Infallible>(())
                    });
                });
            }
        }
    }
}

/// An `Occ` naming exactly `names`, for tests elsewhere in the crate that
/// need one without elaborating a program.
#[cfg(test)]
pub(crate) fn test_occ(names: &[&str]) -> Occ {
    let names = names.iter().map(|n| Name::from(*n));
    let fields: Fields = names
        .map(|n| (n.clone(), Spanned::synthetic(Val::Variable(n))))
        .collect();
    Occ::of(&fields)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use tests::{every_variant as test_comps, sites as test_sites};
