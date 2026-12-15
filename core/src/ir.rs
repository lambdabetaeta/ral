//! Call-by-push-value intermediate representation: the target of
//! elaboration ([`crate::elaborator`]), the input to evaluation.
//!
//! [`Val`] is inert data and [`Comp`] is effectful, so a value can never
//! diverge or perform I/O.  The [`Spanned`] wrapper puts a source range on
//! every [`Comp`] and on each sub-`Val` position the typechecker narrows
//! onto, so a span rides with the value rather than the parent; `None`
//! means the node is synthetic — a builtin, the prelude, generated code.

mod env;
mod op;
mod pattern;
mod redirect;
mod value;

pub use env::{Binding, Env};
pub use value::{ListRef, MapRef, VClosRef, ValClos, View};
#[cfg(test)]
pub(crate) use value::{block_over, captured, deep_block_chain};

pub use op::{ArithOp, BinaryOp, CompareOp, EqOp};
pub use pattern::{FieldPattern, Pattern};
pub use redirect::{Redirect, Redirects, StderrTarget, StdinSource, WriteMode};

use crate::builtin::BuiltinEntry;
use crate::data::{Bytes, Finite, Str};
use crate::path::TildePath;
use crate::shell::concurrency::Handle;
use crate::source::{SourceOrigin, Span, Spanned};
use crate::ty::Site;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt::Debug;
use std::sync::{Arc, OnceLock};

// ── Representations ─────────────────────────────────────────────────────

/// The leaves an IR tree carries.
pub trait IrData: Debug + Clone + PartialEq {
    type Bytes: Debug + Clone + PartialEq + Serialize + DeserializeOwned;
    type Scheme: Debug + Clone + PartialEq + Serialize + DeserializeOwned;
    /// The type solved at a boundary call.
    type Site: Debug + Clone + PartialEq + Serialize + DeserializeOwned;
    /// A record or map node's fields: sorted and distinct at run time, the
    /// pairs as written on the wire, where admission checks them.
    type Fields: FieldMap<Data = Self>
        + FromIterator<(Name, Element<Self>)>
        + Debug
        + Clone
        + PartialEq;
    /// Leave the value in place for Rust to drop unless the representation defers it.
    fn release(_: &mut Val<Self>) {}
}

/// A list, record or map element. `imbl` drops it with the last reference to its chunk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent, bound = "")]
pub struct Element<D: IrData = RuntimeData>(Spanned<Val<D>>);

impl<D: IrData> std::ops::Deref for Element<D> {
    type Target = Spanned<Val<D>>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<D: IrData> From<Spanned<Val<D>>> for Element<D> {
    fn from(value: Spanned<Val<D>>) -> Self {
        Self(value)
    }
}

impl<D: IrData> Drop for Element<D> {
    fn drop(&mut self) {
        D::release(&mut self.0.item);
    }
}

/// The fields of a record or map node, as its representation reads them.
pub trait FieldMap {
    type Data: IrData;
    /// In stored order: ascending by key at run time.
    fn entries(&self) -> impl DoubleEndedIterator<Item = (&Name, &Spanned<Val<Self::Data>>)>;
}

impl<D: IrData> FieldMap for imbl::OrdMap<Name, Element<D>> {
    type Data = D;
    fn entries(&self) -> impl DoubleEndedIterator<Item = (&Name, &Spanned<Val<D>>)> {
        self.iter().map(|(name, elem)| (name, &**elem))
    }
}

impl<D: IrData> FieldMap for Vec<(Name, Element<D>)> {
    type Data = D;
    fn entries(&self) -> impl DoubleEndedIterator<Item = (&Name, &Spanned<Val<D>>)> {
        self.iter().map(|(name, elem)| (name, &**elem))
    }
}

/// Runtime byte strings, closed definition schemes, checked sites and persistent
/// field maps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeData {}

impl IrData for RuntimeData {
    type Bytes = Bytes;
    type Scheme = std::sync::Arc<crate::ty::Scheme>;
    type Site = Arc<Site>;
    type Fields = imbl::OrdMap<Name, Element>;
    fn release(val: &mut Val) {
        value::release(val);
    }
}

// ── Values ──────────────────────────────────────────────────────────────

/// An identifier the IR binds or mentions: a variable, a pattern name, a
/// bare command head, a variant label. Shared, not copied — a bind, a
/// capture and a label clone a pointer.
pub type Name = Arc<str>;

/// A binder only the compiler writes: no source text can name it.
pub(crate) fn synthetic(tag: &str, n: usize) -> Name {
    format!("%{tag}{n}").into()
}

pub(crate) fn is_synthetic(name: &str) -> bool {
    name.starts_with('%')
}

/// Every name a shape mentions, bound or free: sorted, distinct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occ(Arc<[Name]>);

impl Occ {
    pub(crate) fn of(shape: &impl Mentions) -> Self {
        let mut refs = Vec::new();
        shape.mentions(&mut refs);
        refs.sort_unstable();
        refs.dedup();
        Self(refs.into_iter().cloned().collect())
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn contains(&self, name: &str) -> bool {
        self.0.binary_search_by(|n| n.as_ref().cmp(name)).is_ok()
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = &Name> {
        self.0.iter()
    }
}

/// What a node's shape mentions, bound or free — no wildcard arm anywhere in
/// any `impl`, so a new variant is a compile error here rather than a
/// silently missed name. Over-approximate: every name, bound or free, taken
/// branch or not.
///
/// A nested [`Node`] contributes its own stored [`Occ`] rather than being
/// walked again, so computing occ for a whole program is linear in its size.
pub(crate) trait Mentions {
    fn mentions<'a>(&'a self, out: &mut Vec<&'a Name>);
}

/// IR that closes. What it mentions is computed on first use, so a node built
/// at run time pays for it only if something restricts to it.
#[derive(Debug, Clone)]
pub struct Node<S> {
    shape: S,
    occ: OnceLock<Occ>,
}

impl<S> Node<S> {
    pub(crate) fn new(shape: S) -> Arc<Self> {
        Arc::new(Self::from(shape))
    }

    pub fn shape(&self) -> &S {
        &self.shape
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

/// The wire carries the shape alone, so no occ is ever read off it.
impl<S> From<S> for Node<S> {
    fn from(shape: S) -> Self {
        Self {
            shape,
            occ: OnceLock::new(),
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

pub type ThunkNode<D = RuntimeData> = Node<Arc<Comp<D>>>;
pub type GroupNode<D = RuntimeData> = Node<Box<[(Name, Arc<Comp<D>>)]>>;
pub type ListNode<D = RuntimeData> = Node<imbl::Vector<Element<D>>>;
/// A node's fields under `D`'s representation. Derives see no projection of
/// `D` through the alias, so none adds a bound that recurses through `Val`.
pub type FieldsOf<D> = <D as IrData>::Fields;
/// A run-time record or map node's fields: sorted and distinct.
pub type Fields = FieldsOf<RuntimeData>;
pub type FieldsNode = Node<Fields>;
/// A record update's entries, in written order; the checker refuses equal keys.
pub type UpdateFields<D = RuntimeData> = Box<[(Name, Spanned<Val<D>>)]>;

impl<D: IrData> Mentions for Arc<Comp<D>> {
    fn mentions<'a>(&'a self, out: &mut Vec<&'a Name>) {
        self.as_ref().mentions(out);
    }
}

impl<D: IrData> Mentions for Box<[(Name, Arc<Comp<D>>)]> {
    // Every member's: the group is one unit.
    fn mentions<'a>(&'a self, out: &mut Vec<&'a Name>) {
        for (_name, member) in self {
            member.mentions(out);
        }
    }
}

impl<D: IrData> Mentions for Box<[Spanned<Val<D>>]> {
    fn mentions<'a>(&'a self, out: &mut Vec<&'a Name>) {
        for elem in self {
            elem.item.mentions(out);
        }
    }
}

impl<D: IrData> Mentions for imbl::Vector<Element<D>> {
    fn mentions<'a>(&'a self, out: &mut Vec<&'a Name>) {
        for elem in self {
            elem.item.mentions(out);
        }
    }
}

impl<F: FieldMap> Mentions for F {
    fn mentions<'a>(&'a self, out: &mut Vec<&'a Name>) {
        for (_key, value) in self.entries() {
            value.item.mentions(out);
        }
    }
}

/// The head word of a command, in the shape the source wrote it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum CommandName {
    Bare(Name),
    /// A literal path, bearing a separator under the host's rules
    /// ([`crate::path::names_a_path`]): skips the lookup chain, exec'd as
    /// written.
    Path(String),
    /// `~/x`, carried unexpanded until command resolution.
    TildePath(TildePath),
}

impl CommandName {
    /// A head named by a string at run time, classified as the lexer
    /// classifies a source word: a path when it bears a separator under the
    /// host's rules, else a bare name.  A `~` here is text, not home: home is
    /// source syntax, which a string has left behind.
    pub(crate) fn of(name: &str) -> Self {
        if crate::path::names_a_path(name) {
            Self::Path(name.into())
        } else {
            Self::Bare(name.into())
        }
    }

    /// The head as the source wrote it — what a diagnostic raised before the
    /// run can name it.  A `~` stays a `~`: expanding it wants a live `HOME`,
    /// which is command resolution's business rather than the checker's.
    pub(crate) fn written(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Self::Bare(name) => std::borrow::Cow::Borrowed(name),
            Self::Path(name) => std::borrow::Cow::Borrowed(name),
            Self::TildePath(path) => std::borrow::Cow::Owned(path.to_literal()),
        }
    }
}

/// The CBPV value category: inert data, requiring no evaluation.  The typed
/// literals exist so that `$[…]` lowers into plain `Bind` sequences rather
/// than round-tripping through string parsing.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(bound = "")]
pub enum Val<D: IrData = RuntimeData> {
    Unit,
    String(Str),
    Int(i64),
    Float(Finite),
    Bool(bool),
    Variable(Name),
    /// A suspended computation, eliminated by [`CompKind::Force`]: `⟨M,
    /// ρ|occ(M)⟩`.
    Thunk(Arc<ThunkNode<D>>),
    /// A plain list literal: no spread, so every element is here already.
    List(Arc<ListNode<D>>),
    /// `[key: val, …]`: static labels, no spread.
    Record(#[serde(with = "pairs")] Arc<Node<FieldsOf<D>>>),
    /// `[:, key: val, …]`: keys written out, no spread.
    Map(#[serde(with = "pairs")] Arc<Node<FieldsOf<D>>>),
    /// The label has no leading backtick; a bare tag carries `Unit`.
    Variant {
        label: Name,
        payload: Box<Self>,
    },
    /// A byte string; the elaborator writes none.
    Bytes(D::Bytes),
    /// A builtin; only at a value closure's root.
    #[serde(skip)]
    Builtin(Arc<BuiltinEntry>),
    /// A handle; only at a value closure's root.
    #[serde(skip)]
    Handle(Handle),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(bound = "")]
pub enum Key<D: IrData = RuntimeData> {
    Label(Str),
    Position(usize),
    Data(Val<D>),
}

impl<D: IrData> Val<D> {
    /// `thunk M`, from an already-built `M`.
    pub(crate) fn thunk(comp: Arc<Comp<D>>) -> Self {
        Self::Thunk(Node::new(comp))
    }

    /// A plain list literal with no spread.
    pub(crate) fn list(items: impl IntoIterator<Item = Spanned<Self>>) -> Self {
        Self::List(Node::new(items.into_iter().map(Element::from).collect()))
    }

    /// The value under its tag spine.
    pub(crate) fn terminal(&self) -> &Self {
        let mut val = self;
        while let Self::Variant { payload, .. } = val {
            val = payload;
        }
        val
    }

    /// Mentions no name, so no environment can change what it means. Stops at
    /// the first name met, so a built node answers at its first variable
    /// without computing its occurrences.
    pub(crate) fn mentions_nothing(&self) -> bool {
        /// Queues `children`, refusing at the first variable among them.
        fn defer<'v, D: IrData>(
            children: impl Iterator<Item = &'v Val<D>>,
            pending: &mut Vec<&'v Val<D>>,
        ) -> bool {
            for child in children {
                if matches!(child.terminal(), Val::Variable(_)) {
                    return false;
                }
                pending.push(child);
            }
            true
        }
        let mut pending = vec![self];
        while let Some(val) = pending.pop() {
            match val.terminal() {
                Self::Variable(_) => return false,
                Self::Thunk(node) if !node.occ().is_empty() => return false,
                Self::List(node) => {
                    if !defer(node.shape().iter().map(|elem| &elem.item), &mut pending) {
                        return false;
                    }
                }
                Self::Record(node) | Self::Map(node) => {
                    if !defer(
                        node.shape().entries().map(|(_, elem)| &elem.item),
                        &mut pending,
                    ) {
                        return false;
                    }
                }
                Self::Thunk(_)
                | Self::Unit
                | Self::String(_)
                | Self::Int(_)
                | Self::Float(_)
                | Self::Bool(_)
                | Self::Bytes(_)
                | Self::Builtin(_)
                | Self::Handle(_) => {}
                Self::Variant { .. } => unreachable!("the tag spine was peeled above"),
            }
        }
        true
    }

    /// Visit the names a closure over this value must bind, in syntax order:
    /// those outside thunks.
    pub(crate) fn for_each_direct<E>(
        &self,
        f: &mut impl FnMut(&Name) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut pending = Vec::new();
        let mut val = self;
        loop {
            match val.terminal() {
                Self::Variable(name) => f(name)?,
                Self::List(node) => pending.extend(node.shape().iter().rev().map(|e| &e.item)),
                Self::Record(node) | Self::Map(node) => {
                    pending.extend(node.shape().entries().rev().map(|(_, e)| &e.item));
                }
                Self::Variant { .. } => unreachable!("the tag spine was peeled above"),
                Self::Unit
                | Self::Bool(_)
                | Self::Int(_)
                | Self::Float(_)
                | Self::String(_)
                | Self::Bytes(_)
                | Self::Builtin(_)
                | Self::Handle(_)
                | Self::Thunk(_) => {}
            }
            let Some(next) = pending.pop() else {
                return Ok(());
            };
            val = next;
        }
    }
}

impl FieldsNode {
    pub(crate) fn from_entries(
        entries: impl IntoIterator<Item = (Name, Spanned<Val>)>,
    ) -> Arc<Self> {
        Self::new(
            entries
                .into_iter()
                .map(|(key, value)| (key, Element::from(value)))
                .collect(),
        )
    }
}

impl Val<RuntimeData> {
    /// `[key: val, …]`; the last of a repeated key wins.
    pub(crate) fn record(entries: impl IntoIterator<Item = (Name, Spanned<Self>)>) -> Self {
        Self::Record(FieldsNode::from_entries(entries))
    }

    /// `[:, key: val, …]`; the last of a repeated key wins.
    pub(crate) fn map(entries: impl IntoIterator<Item = (Name, Spanned<Self>)>) -> Self {
        Self::Map(FieldsNode::from_entries(entries))
    }
}

/// Iterative along the tag spine, which can be arbitrarily deep.
impl<D: IrData> Clone for Val<D> {
    fn clone(&self) -> Self {
        let mut labels = Vec::new();
        let mut val = self;
        while let Self::Variant { label, payload } = val {
            labels.push(label);
            val = payload;
        }
        let terminal = match val {
            Self::Unit => Self::Unit,
            Self::String(s) => Self::String(s.clone()),
            Self::Int(n) => Self::Int(*n),
            Self::Float(f) => Self::Float(*f),
            Self::Bool(b) => Self::Bool(*b),
            Self::Variable(name) => Self::Variable(name.clone()),
            Self::Thunk(node) => Self::Thunk(Arc::clone(node)),
            Self::List(node) => Self::List(Arc::clone(node)),
            Self::Record(node) => Self::Record(Arc::clone(node)),
            Self::Map(node) => Self::Map(Arc::clone(node)),
            Self::Bytes(b) => Self::Bytes(b.clone()),
            Self::Builtin(entry) => Self::Builtin(Arc::clone(entry)),
            Self::Handle(handle) => Self::Handle(handle.clone()),
            Self::Variant { .. } => unreachable!("the tag spine was peeled above"),
        };
        labels
            .into_iter()
            .rev()
            .fold(terminal, |payload, label| Self::Variant {
                label: label.clone(),
                payload: Box::new(payload),
            })
    }
}

/// A node's fields on the wire: a sequence of pairs, collected as written (a
/// run-time map keeps the last of a repeated key; the raw form keeps them all).
mod pairs {
    use super::{Element, FieldMap, Name, Node};
    use serde::{Deserialize, Deserializer, Serializer};
    use std::sync::Arc;

    pub fn serialize<F: FieldMap, S: Serializer>(
        node: &Arc<Node<F>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(node.shape().entries())
    }

    pub fn deserialize<'de, F, De>(deserializer: De) -> Result<Arc<Node<F>>, De::Error>
    where
        F: FieldMap + FromIterator<(Name, Element<F::Data>)>,
        De: Deserializer<'de>,
    {
        Vec::<(Name, Element<F::Data>)>::deserialize(deserializer)
            .map(|pairs| Node::new(pairs.into_iter().collect()))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(bound = "")]
pub enum ValListElem<D: IrData = RuntimeData> {
    Single(Spanned<Val<D>>),
    /// `...x`, spliced into the surrounding list, its `...` included in an argument span.
    Spread(Spanned<Val<D>>),
}

impl<D: IrData> ValListElem<D> {
    /// The slot's value, whichever form the slot takes.
    pub(crate) fn slot(&self) -> &Spanned<Val<D>> {
        match self {
            Self::Single(v) | Self::Spread(v) => v,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(bound = "")]
pub enum MapEntryV<D: IrData = RuntimeData> {
    Entry(Spanned<Val<D>>, Spanned<Val<D>>),
    Spread(Spanned<Val<D>>),
}

/// A command's argv — the same slots a list literal has, a `...` splicing a
/// list in place.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(bound = "")]
#[serde(transparent)]
pub struct Argv<D: IrData = RuntimeData>(Vec<ValListElem<D>>);

impl<D: IrData> Default for Argv<D> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<D: IrData> Argv<D> {
    /// The slots as a literal positional list, or `None` if any is a
    /// `Spread` — dynamic arity, so callers fall back to weaker checks.
    pub(crate) fn positional(&self) -> Option<Vec<&Spanned<Val<D>>>> {
        self.0
            .iter()
            .map(|e| match e {
                ValListElem::Single(v) => Some(v),
                ValListElem::Spread(_) => None,
            })
            .collect()
    }

    /// How many arguments there are, unless a spread makes that dynamic.
    pub(crate) fn arity(&self) -> Option<usize> {
        self.positional().map(|p| p.len())
    }
}

impl<D: IrData> std::ops::Deref for Argv<D> {
    type Target = [ValListElem<D>];
    fn deref(&self) -> &[ValListElem<D>] {
        &self.0
    }
}

impl<D: IrData> From<Vec<ValListElem<D>>> for Argv<D> {
    fn from(elems: Vec<ValListElem<D>>) -> Self {
        Self(elems)
    }
}

impl<D: IrData> FromIterator<ValListElem<D>> for Argv<D> {
    fn from_iter<I: IntoIterator<Item = ValListElem<D>>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

impl<D: IrData> Extend<ValListElem<D>> for Argv<D> {
    fn extend<I: IntoIterator<Item = ValListElem<D>>>(&mut self, iter: I) {
        self.0.extend(iter);
    }
}

impl<D: IrData> IntoIterator for Argv<D> {
    type Item = ValListElem<D>;
    type IntoIter = std::vec::IntoIter<ValListElem<D>>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a, D: IrData> IntoIterator for &'a Argv<D> {
    type Item = &'a ValListElem<D>;
    type IntoIter = std::slice::Iter<'a, ValListElem<D>>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

// ── Phrases ─────────────────────────────────────────────────────────────

/// A phrase of a checked unit, with its representation's stored schemes.
pub type UnitPhrase<D = RuntimeData> = Spanned<Phrase<DefineSchemes<<D as IrData>::Scheme>, D>>;

/// A whole program (or `source`d file): the phrases run in order, each
/// extending the environment the next one sees.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(bound = "")]
pub struct Toplevel<D: IrData = RuntimeData> {
    pub phrases: Vec<UnitPhrase<D>>,
    /// Stored session data the checker solved this unit's uses of, each to be
    /// admitted against that type before the first phrase runs.
    pub admits: Vec<(String, D::Site)>,
}

/// A checked module and where it was read from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(bound = "")]
pub struct Module<D: IrData = RuntimeData> {
    pub top: Toplevel<D>,
    pub origin: SourceOrigin,
}

/// A `Phrase::Define`'s names, each with its checker-closed scheme.
pub type DefineSchemes<S = std::sync::Arc<crate::ty::Scheme>> = Vec<(String, S)>;

/// One top-level statement, checked unless `S` says it is not: the schemes
/// are the checker's, so elaboration holds none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(bound(serialize = "S: Serialize", deserialize = "S: Deserialize<'de>"))]
pub enum Phrase<S = DefineSchemes, D: IrData = RuntimeData> {
    /// `let p = M` at the top level: run M, extend the session environment.
    /// `schemes` has one entry per name `pattern` binds, closed and
    /// generalised by the checker — a destructuring `let` carries one per
    /// component.
    Define {
        pattern: Arc<Pattern>,
        comp: Arc<Comp<D>>,
        schemes: S,
    },
    /// Any other statement.
    Run(Arc<Comp<D>>),
}

/// Public bindings in the final environment, with their winning definition spans.
pub(crate) fn public_exports<S, D: IrData>(
    phrases: &[Spanned<Phrase<DefineSchemes<S>, D>>],
) -> std::collections::BTreeMap<&str, (&S, Option<Span>)> {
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
                .map(move |(name, scheme)| (name.as_str(), (scheme, span)))
        })
        .collect()
}

/// What elaboration yields, and the checker alone turns into a [`Toplevel`].
pub type Unchecked<D = RuntimeData> = Vec<Spanned<Phrase<(), D>>>;

impl<D: IrData> CompKind<D> {
    /// `comp` to `pattern`, then `rest`.
    pub(crate) fn bind(
        pattern: Pattern,
        comp: impl Into<Arc<Comp<D>>>,
        rest: impl Into<Arc<Comp<D>>>,
    ) -> Self {
        Self::Bind {
            comp: comp.into(),
            pattern: Arc::new(pattern),
            rest: rest.into(),
        }
    }
}

impl<D: IrData> Toplevel<D> {
    /// True if this is a single external/builtin command call.
    ///
    /// A fact about the input's shape, which hosts read to tailor what they say
    /// about a failure: exactly one phrase, `Run(c)`, with `c` an `Exec`.  A
    /// tail `Run` is never captured, so nothing wraps it.
    pub(crate) fn is_single_command(&self) -> bool {
        let [phrase] = self.phrases.as_slice() else {
            return false;
        };
        let Phrase::Run(comp) = &phrase.item else {
            return false;
        };
        matches!(comp.item, CompKind::Exec(_))
    }

    /// The scheme each top-level name was closed at, the last `let` of a name
    /// winning as it does in the environment the phrases build.
    pub(crate) fn exported_schemes(&self) -> Vec<(String, D::Scheme)> {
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
        let mut out = Vec::new();
        for phrase in &self.phrases {
            match &phrase.item {
                Phrase::Define { comp, .. } | Phrase::Run(comp) => comp.mentions(&mut out),
            }
        }
        out.into_iter().map(AsRef::as_ref).collect()
    }
}

// ── Computations ────────────────────────────────────────────────────────

/// A computation with the source span elaboration gave it — the type the
/// evaluator interprets.
pub type Comp<D = RuntimeData> = Spanned<CompKind<D>>;

impl<D: IrData> Comp<D> {
    /// The λ this code opens with, through a `Rec` projection.  Syntax, not
    /// type: a block of function type need not open with one, so only a
    /// description of a value reads it.
    pub(crate) fn lam(&self) -> Option<(&Name, &Arc<Self>)> {
        match &self.item {
            CompKind::Lam { param, body } => Some((param, body)),
            CompKind::Rec { group, index } => group.shape()[*index].1.lam(),
            _ => None,
        }
    }
}

impl<D: IrData> Mentions for Comp<D> {
    fn mentions<'a>(&'a self, out: &mut Vec<&'a Name>) {
        stacker::maybe_grow(64 * 1024, 2 * 1024 * 1024, || match &self.item {
            CompKind::Lam { param: _, body } | CompKind::Capture(body) => body.mentions(out),
            CompKind::Bind {
                comp,
                pattern: _,
                rest,
            }
            | CompKind::Seq { first: comp, rest } => {
                comp.mentions(out);
                rest.mentions(out);
            }
            CompKind::App { head, args } => {
                head.mentions(out);
                args.mentions(out);
            }
            CompKind::Exec(exec) => {
                exec.head.mentions(out);
                exec.argv.mentions(out);
                exec.redirects.mentions(out);
            }
            CompKind::Pipeline { stages } => {
                for stage in stages {
                    stage.mentions(out);
                }
            }
            CompKind::Prim(prim) => {
                for value in prim.operands() {
                    value.mentions(out);
                }
            }
            CompKind::Force(v) | CompKind::Return(v) => {
                v.mentions(out);
            }
            // The group is a nested node: its own occ, not a walk.
            CompKind::Rec { group, index: _ } => out.extend(group.occ().names()),
            CompKind::Builtin { builtin, args } => {
                out.push(builtin);
                out.extend(args.iter());
            }
            // A linked module is closed under the prelude, not the importer.
            CompKind::Tilde(_) | CompKind::Use(_) => {}
            CompKind::If { cond, then, else_ } => {
                cond.item.mentions(out);
                then.item.mentions(out);
                else_.item.mentions(out);
            }
            CompKind::Case { scrutinee, arms } => {
                scrutinee.item.mentions(out);
                for arm in arms {
                    arm.body.item.mentions(out);
                }
            }
            CompKind::Try { body, handler } => {
                body.mentions(out);
                handler.mentions(out);
            }
            CompKind::Guard {
                acquire,
                body,
                release,
            } => {
                acquire.mentions(out);
                body.mentions(out);
                release.mentions(out);
            }
            CompKind::Within { opts, body } => {
                out.extend(opts.occ().names());
                body.mentions(out);
            }
            CompKind::Grant { caps, body } => {
                out.extend(caps.occ().names());
                body.mentions(out);
            }
            CompKind::Audit { body } | CompKind::Gather { body } => body.mentions(out),
            CompKind::Spawn { title, body } => {
                if let Some(t) = title {
                    t.item.mentions(out);
                }
                body.mentions(out);
            }
            CompKind::Redirect { body, redirects } => {
                body.mentions(out);
                redirects.mentions(out);
            }
        });
    }
}

impl<D: IrData> Mentions for Val<D> {
    fn mentions<'a>(&'a self, out: &mut Vec<&'a Name>) {
        stacker::maybe_grow(64 * 1024, 2 * 1024 * 1024, || match self {
            Self::Unit
            | Self::String(_)
            | Self::Int(_)
            | Self::Float(_)
            | Self::Bool(_)
            | Self::Bytes(_)
            | Self::Builtin(_)
            | Self::Handle(_) => {}
            Self::Variable(name) => out.push(name),
            Self::Thunk(node) => out.extend(node.occ().names()),
            Self::List(node) => out.extend(node.occ().names()),
            Self::Record(node) | Self::Map(node) => out.extend(node.occ().names()),
            Self::Variant { payload, .. } => payload.mentions(out),
        });
    }
}

impl<D: IrData> Mentions for [ValListElem<D>] {
    fn mentions<'a>(&'a self, out: &mut Vec<&'a Name>) {
        for elem in self {
            elem.slot().item.mentions(out);
        }
    }
}

/// Both dispatch forms contribute their head name.  A `^name` head can
/// never reach a binding, so collecting it over-approximates — the same
/// safe direction as an untaken branch.
impl Mentions for CommandWord {
    fn mentions<'a>(&'a self, out: &mut Vec<&'a Name>) {
        if let CommandName::Bare(name) = self.name() {
            out.push(name);
        }
    }
}

impl<D: IrData> Mentions for Redirects<Val<D>> {
    fn mentions<'a>(&'a self, out: &mut Vec<&'a Name>) {
        for v in self.operands() {
            v.mentions(out);
        }
    }
}

/// The CBPV computation category — the evaluator steps a program by
/// matching on this.  Variant docs use Levy's CBPV notation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(bound = "")]
pub enum CompKind<D: IrData = RuntimeData> {
    // CBPV core.
    /// return V — produce a value.
    Return(Val<D>),
    /// force V — run a thunk.
    Force(Val<D>),
    /// λ — evaluates to a closure.
    Lam {
        param: Name,
        body: Arc<Comp<D>>,
    },
    /// `M V₁ … Vₙ`, `n ≥ 1`: the arguments are pushed, then `head` runs —
    /// taken when the head is a value (`$f x`, `{ |x| body } x`, a bound
    /// name).  It carries no redirects, those being a shell effect and not a
    /// property of application; trailing ones become a
    /// [`CompKind::Redirect`] around it.
    App {
        head: Arc<Comp<D>>,
        args: Box<[Spanned<Val<D>>]>,
    },
    /// M to p. N: run `comp`, bind its result, continue with `rest`.
    Bind {
        comp: Arc<Comp<D>>,
        pattern: Arc<Pattern>,
        rest: Arc<Comp<D>>,
    },
    /// M ⨟ N: run `first`, discard its result, continue with `rest`.
    Seq {
        first: Arc<Comp<D>>,
        rest: Arc<Comp<D>>,
    },
    /// The `index`-th member of a recursive group: `x⃗ : U C⃗ ⊢ Mᵢ : Cᵢ`, and the
    /// node has type `C_index`. A group of one is Levy's `rec x. M`.
    Rec {
        group: Arc<GroupNode<D>>,
        index: usize,
    },
    /// `if V T E` with `V : Bool` and `T, E : U C`; the chosen arm is forced.
    /// Every form that suspends a command takes a thunk, so an arm is a literal
    /// block or a thunk in hand.
    If {
        cond: Spanned<Val<D>>,
        then: Spanned<Val<D>>,
        else_: Spanned<Val<D>>,
    },
    /// Levy's sum eliminator: one arm per tag, each a thunk of a function of
    /// the payload.  The alternatives are a finite list fixed at parse time, so
    /// exhaustiveness is always decided statically.
    Case {
        scrutinee: Spanned<Val<D>>,
        arms: Vec<CaseArm<D>>,
    },
    /// `try BODY HANDLER` — catch an error out of `body` and pass it to
    /// `handler`, a thunk of one argument.
    Try {
        body: Val<D>,
        handler: Val<D>,
    },
    /// Shield `acquire`, then install the release before calling `body resource`.
    /// Shield `release resource exit_case`; preserve the body's outcome unless release halts.
    Guard {
        acquire: Val<D>,
        body: Val<D>,
        release: Val<D>,
    },
    /// Checker-inserted value boundary: run `body` with its byte channel
    /// captured and hand those bytes over exactly, as `Bytes`. Total, and
    /// lossless. No surface syntax.
    Capture(Arc<Comp<D>>),
    Prim(Prim<D>),
    // Shell layer.
    /// Shell command invocation, and the effect boundary — nothing outside
    /// this variant reaches the dispatch chain or an external program.
    /// Redirects live on the call, not around it: they are installed once the
    /// head is admitted, and the capture wrap goes around them.
    Exec(Exec<D>),
    /// Two or more concurrent stages: stdout of stage N feeds stdin of stage N+1.
    Pipeline {
        stages: Vec<Arc<Comp<D>>>,
    },
    /// Redirect frame for a body that cannot fuse its own redirects — a
    /// CBPV `App`, or a nested effect frame.  `body` is an `Arc<Comp>` and
    /// not a thunk-shaped `Val`, so the invoke arm needs no runtime fallback.
    Redirect {
        body: Arc<Comp<D>>,
        redirects: Redirects<Val<D>>,
    },
    /// `within OPTS BODY` — install option overrides for the duration of `body`.
    /// `opts` is a spread-free record node, as `grant`'s capabilities are.
    Within {
        #[serde(with = "pairs")]
        opts: Arc<Node<FieldsOf<D>>>,
        body: Val<D>,
    },
    /// `grant CAPS BODY` — attenuate the active capability set across `body`.
    Grant {
        #[serde(with = "pairs")]
        caps: Arc<Node<FieldsOf<D>>>,
        body: Val<D>,
    },
    /// `spawn [TITLE] BODY` — run `body` on a worker of its own and return its
    /// handle; the title names it to people.
    Spawn {
        title: Option<Spanned<Val<D>>>,
        body: Val<D>,
    },
    /// `gather BODY` — run `body`, owning the workers spawned inside it:
    /// they are joined at its return and ended at its halt.
    Gather {
        body: Val<D>,
    },
    /// `audit BODY` — record an audit subtree over `body` and reify it as a
    /// `[outcome: `ok v | `err e, trail]` record.
    Audit {
        body: Val<D>,
    },
    /// A `~` or `~/x` in value position: the home directory with the suffix
    /// appended. Never a value, since reading the store is an effect.
    Tilde(TildePath),
    /// A module linked at check time, run under the prelude alone.
    Use(Arc<Module<D>>),
    // Skipped variant stays last so it never shifts a wire index.
    /// δ: run the builtin bound to `builtin` on the values its η's λs bind to `args`.
    #[serde(skip)]
    Builtin {
        builtin: Name,
        args: Box<[Name]>,
    },
}

/// A fixed operation on values: no name is looked up and nothing runs inside it;
/// it may fail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(bound = "")]
pub enum Prim<D: IrData = RuntimeData> {
    /// Arithmetic, comparison, or equality.
    Binary(BinaryOp, Val<D>, Val<D>),
    /// Numeric negation, without choosing a zero's type.
    Negate(Val<D>),
    Not(Val<D>),
    /// Scalar rendering for interpolation.
    Render(Val<D>),
    Concat(Box<[Val<D>]>),
    /// Drop one trailing line terminator, then decode strict UTF-8.
    Decode(Val<D>),
    Index {
        target: Val<D>,
        key: Spanned<Key<D>>,
    },
    Update {
        base: Spanned<Val<D>>,
        fields: UpdateFields<D>,
    },
    List(Box<[ValListElem<D>]>),
    Map(Box<[MapEntryV<D>]>),
}

impl<D: IrData> Prim<D> {
    pub fn operands(&self) -> impl Iterator<Item = &Val<D>> {
        let mut operands = Vec::new();
        match self {
            Self::Binary(_, lhs, rhs) => operands.extend([lhs, rhs]),
            Self::Negate(value) | Self::Not(value) | Self::Render(value) | Self::Decode(value) => {
                operands.push(value);
            }
            Self::Concat(parts) => operands.extend(parts.iter()),
            Self::Index { target, key } => {
                operands.push(target);
                if let Key::Data(value) = &key.item {
                    operands.push(value);
                }
            }
            Self::Update { base, fields } => {
                operands.push(&base.item);
                operands.extend(fields.iter().map(|(_, value)| &value.item));
            }
            Self::List(elems) => operands.extend(elems.iter().map(|elem| &elem.slot().item)),
            Self::Map(entries) => {
                for entry in entries {
                    match entry {
                        MapEntryV::Entry(key, value) => operands.extend([&key.item, &value.item]),
                        MapEntryV::Spread(value) => operands.push(&value.item),
                    }
                }
            }
        }
        operands.into_iter()
    }
}

/// One arm of a [`CompKind::Case`]: a tag and a thunk of a function of its
/// payload — a literal `{ |p| … }`, or a thunk in hand.
///
/// The label is stored bare, as [`Val::Variant`] stores it, so matching is a
/// string comparison and not a row-label round trip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(bound = "")]
pub struct CaseArm<D: IrData = RuntimeData> {
    pub tag: Spanned<String>,
    pub(crate) body: Spanned<Val<D>>,
}

/// Body of a [`CompKind::Exec`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(bound = "")]
pub struct Exec<D: IrData = RuntimeData> {
    pub(crate) head: CommandWord,
    /// Each element crosses rendered, whichever boundary it reaches — a
    /// handler arm, a base frame, or the syscall itself.
    pub(crate) argv: Argv<D>,
    pub(crate) redirects: Redirects<Val<D>>,
    /// The type the checker solved at a boundary call, which the boundary admits
    /// the value it lets in against.  Unchecked, `None` everywhere; checked,
    /// `None` means no boundary head, since that is decided by name resolution
    /// at run time.
    pub(crate) site: Option<D::Site>,
}

/// Dispatch shape of an [`Exec`] head — a variant rather than a flag on
/// `Name`, so the IR shape carries the decision instead of burying it in a
/// boolean.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum CommandWord {
    /// Resolved at evaluation time: env, then handlers, then PATH.
    Name(CommandName),
    /// `^name` — like a path head, the external of that spelling directly:
    /// skips the env, every native, and the handler stack alike.
    External(CommandName),
}

impl CommandWord {
    /// The head name, common to both variants.
    pub fn name(&self) -> &CommandName {
        match self {
            Self::Name(n) | Self::External(n) => n,
        }
    }
}

// ── Site map ────────────────────────────────────────────────────────────

/// Rebuilds trees with each [`Exec`] site replaced by its image under `seal`.
/// A recursive group is rebuilt once, so all its projections share one image.
pub(crate) struct SiteMap<F, D: IrData = RuntimeData> {
    seal: F,
    groups: Images<D>,
}

/// Each group by address, beside its image; held so the address stays its own.
type Images<D> = HashMap<*const GroupNode<D>, (Arc<GroupNode<D>>, Arc<GroupNode<D>>)>;

impl<F: FnMut(&D::Site) -> D::Site, D: IrData> SiteMap<F, D> {
    pub(crate) fn new(seal: F) -> Self {
        Self {
            seal,
            groups: HashMap::new(),
        }
    }

    pub(crate) fn comp(&mut self, comp: &Comp<D>) -> Comp<D> {
        stacker::maybe_grow(64 * 1024, 2 * 1024 * 1024, || {
            let item = match &comp.item {
                CompKind::Return(v) => CompKind::Return(self.val(v)),
                CompKind::Force(v) => CompKind::Force(self.val(v)),
                CompKind::Lam { param, body } => CompKind::Lam {
                    param: param.clone(),
                    body: self.arc(body),
                },
                CompKind::App { head, args } => CompKind::App {
                    head: self.arc(head),
                    args: args.iter().map(|arg| self.spanned(arg)).collect(),
                },
                CompKind::Bind {
                    comp,
                    pattern,
                    rest,
                } => CompKind::Bind {
                    comp: self.arc(comp),
                    pattern: Arc::clone(pattern),
                    rest: self.arc(rest),
                },
                CompKind::Seq { first, rest } => CompKind::Seq {
                    first: self.arc(first),
                    rest: self.arc(rest),
                },
                CompKind::Rec { group, index } => CompKind::Rec {
                    group: self.group(group),
                    index: *index,
                },
                CompKind::If { cond, then, else_ } => CompKind::If {
                    cond: self.spanned(cond),
                    then: self.spanned(then),
                    else_: self.spanned(else_),
                },
                CompKind::Case { scrutinee, arms } => CompKind::Case {
                    scrutinee: self.spanned(scrutinee),
                    arms: arms
                        .iter()
                        .map(|arm| CaseArm {
                            tag: arm.tag.clone(),
                            body: self.spanned(&arm.body),
                        })
                        .collect(),
                },
                CompKind::Try { body, handler } => CompKind::Try {
                    body: self.val(body),
                    handler: self.val(handler),
                },
                CompKind::Guard {
                    acquire,
                    body,
                    release,
                } => CompKind::Guard {
                    acquire: self.val(acquire),
                    body: self.val(body),
                    release: self.val(release),
                },
                CompKind::Capture(body) => CompKind::Capture(self.arc(body)),
                CompKind::Prim(prim) => CompKind::Prim(self.prim(prim)),
                CompKind::Exec(exec) => CompKind::Exec(Exec {
                    head: exec.head.clone(),
                    argv: exec.argv.iter().map(|elem| self.elem(elem)).collect(),
                    redirects: exec.redirects.map(|v| self.val(v)),
                    site: exec.site.as_ref().map(&mut self.seal),
                }),
                CompKind::Pipeline { stages } => CompKind::Pipeline {
                    stages: stages.iter().map(|stage| self.arc(stage)).collect(),
                },
                CompKind::Redirect { body, redirects } => CompKind::Redirect {
                    body: self.arc(body),
                    redirects: redirects.map(|v| self.val(v)),
                },
                CompKind::Within { opts, body } => CompKind::Within {
                    opts: self.fields(opts),
                    body: self.val(body),
                },
                CompKind::Grant { caps, body } => CompKind::Grant {
                    caps: self.fields(caps),
                    body: self.val(body),
                },
                CompKind::Spawn { title, body } => CompKind::Spawn {
                    title: title.as_ref().map(|t| self.spanned(t)),
                    body: self.val(body),
                },
                CompKind::Gather { body } => CompKind::Gather {
                    body: self.val(body),
                },
                CompKind::Audit { body } => CompKind::Audit {
                    body: self.val(body),
                },
                CompKind::Tilde(path) => CompKind::Tilde(path.clone()),
                CompKind::Use(module) => CompKind::Use(Arc::clone(module)),
                CompKind::Builtin { builtin, args } => CompKind::Builtin {
                    builtin: builtin.clone(),
                    args: args.clone(),
                },
            };
            Spanned::with_span(comp.span, item)
        })
    }

    fn arc(&mut self, comp: &Arc<Comp<D>>) -> Arc<Comp<D>> {
        Arc::new(self.comp(comp))
    }

    fn group(&mut self, group: &Arc<GroupNode<D>>) -> Arc<GroupNode<D>> {
        let key = Arc::as_ptr(group);
        if let Some((_, image)) = self.groups.get(&key) {
            return Arc::clone(image);
        }
        let image = Node::new(
            group
                .shape()
                .iter()
                .map(|(name, member)| (name.clone(), self.arc(member)))
                .collect(),
        );
        self.groups
            .insert(key, (Arc::clone(group), Arc::clone(&image)));
        image
    }

    fn val(&mut self, val: &Val<D>) -> Val<D> {
        stacker::maybe_grow(64 * 1024, 2 * 1024 * 1024, || match val {
            Val::Thunk(node) => Val::thunk(self.arc(node.shape())),
            Val::List(node) => Val::list(node.shape().iter().map(|v| self.spanned(v))),
            Val::Record(node) => Val::Record(self.fields(node)),
            Val::Map(node) => Val::Map(self.fields(node)),
            Val::Variant { label, payload } => Val::Variant {
                label: label.clone(),
                payload: Box::new(self.val(payload)),
            },
            Val::Unit
            | Val::String(_)
            | Val::Int(_)
            | Val::Float(_)
            | Val::Bool(_)
            | Val::Bytes(_)
            | Val::Variable(_)
            | Val::Builtin(_)
            | Val::Handle(_) => val.clone(),
        })
    }

    fn spanned(&mut self, value: &Spanned<Val<D>>) -> Spanned<Val<D>> {
        Spanned::with_span(value.span, self.val(&value.item))
    }

    fn elem(&mut self, elem: &ValListElem<D>) -> ValListElem<D> {
        match elem {
            ValListElem::Single(v) => ValListElem::Single(self.spanned(v)),
            ValListElem::Spread(v) => ValListElem::Spread(self.spanned(v)),
        }
    }

    fn fields(&mut self, node: &Node<FieldsOf<D>>) -> Arc<Node<FieldsOf<D>>> {
        Node::new(
            node.shape()
                .entries()
                .map(|(name, value)| (name.clone(), Element::from(self.spanned(value))))
                .collect(),
        )
    }

    fn prim(&mut self, prim: &Prim<D>) -> Prim<D> {
        match prim {
            Prim::Binary(op, lhs, rhs) => Prim::Binary(*op, self.val(lhs), self.val(rhs)),
            Prim::Negate(v) => Prim::Negate(self.val(v)),
            Prim::Not(v) => Prim::Not(self.val(v)),
            Prim::Render(v) => Prim::Render(self.val(v)),
            Prim::Concat(parts) => Prim::Concat(parts.iter().map(|v| self.val(v)).collect()),
            Prim::Decode(v) => Prim::Decode(self.val(v)),
            Prim::Index { target, key } => Prim::Index {
                target: self.val(target),
                key: Spanned::with_span(
                    key.span,
                    match &key.item {
                        Key::Data(v) => Key::Data(self.val(v)),
                        Key::Label(label) => Key::Label(label.clone()),
                        Key::Position(index) => Key::Position(*index),
                    },
                ),
            },
            Prim::Update { base, fields } => Prim::Update {
                base: self.spanned(base),
                fields: fields
                    .iter()
                    .map(|(name, v)| (name.clone(), self.spanned(v)))
                    .collect(),
            },
            Prim::List(elems) => Prim::List(elems.iter().map(|elem| self.elem(elem)).collect()),
            Prim::Map(entries) => Prim::Map(
                entries
                    .iter()
                    .map(|entry| match entry {
                        MapEntryV::Entry(k, v) => {
                            MapEntryV::Entry(self.spanned(k), self.spanned(v))
                        }
                        MapEntryV::Spread(v) => MapEntryV::Spread(self.spanned(v)),
                    })
                    .collect(),
            ),
        }
    }
}

/// An `Occ` naming exactly `names`, for tests elsewhere in the crate that
/// need one without elaborating a program: a list node's occ *is* its
/// sorted, distinct set of mentioned variables.
#[cfg(test)]
pub(crate) fn test_occ(names: &[&str]) -> Occ {
    let elems: imbl::Vector<Element> = names
        .iter()
        .map(|n| Element::from(Spanned::synthetic(Val::Variable(Arc::from(*n)))))
        .collect();
    ListNode::new(elems).occ().clone()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use tests::every_variant as test_comps;
