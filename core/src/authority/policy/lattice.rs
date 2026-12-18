//! The capability lattice: one layer of typed authority, and the folds over it.
//!
//! A [`GrantLayer`] bundles the per-effect policies, each already resolved:
//! its spellings were walked where it was decoded, so what it holds are
//! positions and the objects its exclusions name, and nothing judges a
//! spelling again.  Composition downward is the [`GrantStack`]: a `grant { ... }`
//! or a loaded profile pushes one more layer, and every judgment folds the
//! layers afresh, `exec::rules`, `fs::region`, [`GrantStack::permits`], rather
//! than flattening them into one layer first.  [`GrantLayer::extend`] is the
//! one place a layer still composes eagerly: `--extend` joins a [`Fragment`]
//! onto a base ceiling at load time, before any attenuation runs.
//!
//! A grant is authored as a record, its *grant value*, and resolved by one
//! front-end, `shell::grant::decode`, on the host that enforces it; a layer
//! keeps the resolution, never the record, and shows itself as the record
//! that resolves to it ([`GrantLayer::value`]).
//!
//! Every policy denotes a function from requests to Belnap's four values,
//! [`Evidence`].  Restriction is truth meet ([`Meet`]), extension information
//! join ([`Join`]); an omitted axis is `t` in a policy and `⊥` in a fragment,
//! and the two roles are two types.  Only the enforcing boundary closes
//! evidence to a decision ([`Evidence::permits`]).
//!
//! This is data, with no reader of its own: the in-process guard
//! (`crate::authority::guard`) and the OS sandbox (`crate::authority::sandbox`) are its two
//! consumers.

use super::exec::{ExecRules, rules};
use super::fs::FsLayer;
use crate::authority::grant::value::{Axes, GrantValue, LayerValue};
use crate::path::{FrozenPath, RealPath, Subject, Trace};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::ops::Range;
use strum::{EnumString, IntoStaticStr, VariantArray};

// ── Evidence and its operators ────────────────────────────────────────────

/// Belnap's FOUR as the product bilattice over the Booleans: positive and
/// negative support for one request.
///
/// Neither is not a deny; Both is not malformed: allowing a directory and
/// excluding a subtree produces Both inside the subtree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Evidence {
    pub positive: bool,
    pub negative: bool,
}

impl Evidence {
    pub const NEITHER: Self = Self {
        positive: false,
        negative: false,
    };
    pub const ALLOW: Self = Self {
        positive: true,
        negative: false,
    };
    pub const DENY: Self = Self {
        positive: false,
        negative: true,
    };
    pub const BOTH: Self = Self {
        positive: true,
        negative: true,
    };

    /// Belnap's `↓`, applied once, where a decision is enforced.
    pub fn permits(self) -> bool {
        self.positive && !self.negative
    }
}

/// `∧`: composes restricting layers; positive support must agree, negative
/// survives.  Identity `t` (ALLOW everywhere).
pub trait Meet {
    fn meet(self, other: Self) -> Self;
}

/// `⊕`: collects the evidence of two supplied fragments.  Identity `⊥`.
pub trait Join {
    fn join(self, other: Self) -> Self;
}

impl Meet for Evidence {
    fn meet(self, other: Self) -> Self {
        Self {
            positive: self.positive && other.positive,
            negative: self.negative || other.negative,
        }
    }
}

impl Join for Evidence {
    fn join(self, other: Self) -> Self {
        Self {
            positive: self.positive || other.positive,
            negative: self.negative || other.negative,
        }
    }
}

/// A resolved axis policy, as a fragment over the unrestricted policy.
pub(crate) trait Axis: Join + Sized {
    /// `t ⊕ self`; `None`, which is `t`, where omission loses nothing.
    fn join_top(self) -> Option<Self>;
    /// Denotes `t`: restricts nothing.
    fn is_top(&self) -> bool;
}

/// An extension fragment: an omitted axis states nothing (`⊥`), where an
/// omitted axis of a [`GrantLayer`] restricts nothing (`t`).  Only
/// [`GrantLayer::extend`] consumes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fragment(GrantLayer);

impl Fragment {
    /// `layer` read as an extension: an axis it omits now states nothing.
    pub(crate) fn of(layer: GrantLayer) -> Self {
        Self(layer)
    }
}

/// `base ◁ fragment` on one axis.
fn extend<T: Axis>(base: Option<T>, fragment: Option<T>) -> Option<T> {
    match (base, fragment) {
        (base, None) => base,
        (None, Some(fragment)) => fragment.join_top(),
        (Some(base), Some(fragment)) => Some(base.join(fragment)),
    }
}

/// The `_ed-*` builtins a layer lets through.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    VariantArray,
    EnumString,
    IntoStaticStr,
)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum EditorVerb {
    Read,
    Write,
    Tui,
}

/// The shell verbs a layer lets through: `cd`, and birthing a process this
/// session stops owning.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    VariantArray,
    EnumString,
    IntoStaticStr,
)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum ShellVerb {
    Chdir,
    Detach,
}

/// Networking a layer withholds; the veto is sticky.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    VariantArray,
    EnumString,
    IntoStaticStr,
)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum Net {
    Offline,
}

/// The GPU a layer withholds; the veto is sticky.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    VariantArray,
    EnumString,
    IntoStaticStr,
)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum Gpu {
    Withheld,
}

/// A verb a layer may withhold, gating a builtin rather than an access.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flag {
    Editor(EditorVerb),
    Shell(ShellVerb),
}

impl Flag {
    /// Whether a layer lists the verb; `None` abstains.
    fn vote(self, layer: &GrantLayer) -> Option<bool> {
        match self {
            Self::Editor(v) => layer.editor.as_ref().map(|s| s.contains(&v)),
            Self::Shell(v) => layer.shell.as_ref().map(|s| s.contains(&v)),
        }
    }

    /// The key as a grant spells it, for example `` shell: [`detach] ``.
    pub fn key(self) -> String {
        match self {
            Self::Editor(v) => format!("editor: [`{}]", <&str>::from(v)),
            Self::Shell(v) => format!("shell: [`{}]", <&str>::from(v)),
        }
    }
}

/// Where an allowance holds: everywhere (the root spelling `/`, on every
/// host, or a spelling whose walk reached the root on a host whose root is
/// `/`), or under a position.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Extent {
    Everywhere,
    Under {
        position: RealPath,
        /// What the walk to `position` passed ([`Trace::passed`]).
        passed: Vec<RealPath>,
    },
}

impl Extent {
    /// Whether this extent contains `subject`: everywhere contains every
    /// subject, a position what lies beneath it and never everywhere.
    pub(crate) fn contains(&self, subject: Subject<'_>) -> bool {
        match self {
            Self::Everywhere => true,
            Self::Under { position, .. } => subject.beneath(position),
        }
    }

    /// The position this extent holds from; `None` for everywhere, which no
    /// walk makes on Windows.
    pub(crate) fn real(&self) -> Option<&RealPath> {
        match self {
            Self::Everywhere => None,
            Self::Under { position, .. } => Some(position),
        }
    }

    /// The position this extent holds from, `/` for everywhere: a position
    /// where `/` is a root.
    #[cfg(unix)]
    pub(crate) fn position(&self) -> std::borrow::Cow<'_, RealPath> {
        self.real().map_or_else(
            || std::borrow::Cow::Owned(RealPath::universal()),
            std::borrow::Cow::Borrowed,
        )
    }
}

/// A grant spelling in force: as written, and what the walk made of it.  `R`
/// is [`Extent`] for an allowance and [`Excluded`](crate::path::Excluded)
/// for an exclusion.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct GrantPath<R> {
    pub written: FrozenPath,
    pub real: R,
}

impl GrantPath<Extent> {
    /// What holds everywhere, as the root spelling says it.
    pub(crate) fn everywhere() -> Self {
        Self {
            written: FrozenPath::root(),
            real: Extent::Everywhere,
        }
    }
}

impl GrantPath<Trace> {
    /// This walk read as an allowance's extent: everywhere if it reached the
    /// root, as the root spelling does, else the position it reached and what
    /// it passed on the way.
    pub(crate) fn extent(self) -> GrantPath<Extent> {
        let trace = &self.real;
        GrantPath {
            real: if trace.real().is_universal() {
                Extent::Everywhere
            } else {
                Extent::Under {
                    position: trace.real().clone(),
                    passed: trace.passed().to_vec(),
                }
            },
            written: self.written,
        }
    }
}

/// A layer in force: its rules, resolved, and the axes that name no path.
///
/// One representation: there is no authored copy beside it, and whatever shows
/// a layer reads `written` off its rules ([`value`](Self::value)).  `None` on
/// an axis is no opinion.  Crosses a wire as its traces, unheld, for
/// [`GrantLayer::rehold`] to take hold of again on the receiving host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GrantLayer {
    pub(crate) exec: Option<ExecRules>,
    pub(crate) fs: Option<FsLayer>,
    pub(crate) net: Option<Net>,
    pub(crate) gpu: Option<Gpu>,
    pub(crate) editor: Option<BTreeSet<EditorVerb>>,
    pub(crate) shell: Option<BTreeSet<ShellVerb>>,
}

impl GrantLayer {
    /// Ambient authority, the lattice top: all axes `None`, no attenuation.
    pub fn root() -> Self {
        Self::default()
    }

    pub(crate) fn fs(&self) -> Option<&FsLayer> {
        self.fs.as_ref()
    }

    pub(crate) fn exec(&self) -> Option<&ExecRules> {
        self.exec.as_ref()
    }

    /// `self ◁ fragment`: the ceiling a base and an extension make, before any
    /// restriction.  An exclusion of the fragment always wins; an allowance
    /// never removes authority; an axis the base omits stays unrestricted,
    /// less the fragment's exclusions.
    #[must_use]
    pub fn extend(self, fragment: Fragment) -> Self {
        let Fragment(fragment) = fragment;
        Self {
            fs: extend(self.fs, fragment.fs),
            exec: extend(self.exec, fragment.exec),
            net: extend(self.net, fragment.net),
            gpu: extend(self.gpu, fragment.gpu),
            editor: extend(self.editor, fragment.editor),
            shell: extend(self.shell, fragment.shell),
        }
    }

    /// True iff some supplied axis does not denote `t`.
    pub fn is_restrictive(&self) -> bool {
        fn restricts<T: Axis>(axis: Option<&T>) -> bool {
            axis.is_some_and(|a| !a.is_top())
        }
        restricts(self.fs.as_ref())
            || restricts(self.exec.as_ref())
            || restricts(self.net.as_ref())
            || restricts(self.gpu.as_ref())
            || restricts(self.editor.as_ref())
            || restricts(self.shell.as_ref())
    }

    /// Whether a reader of the stack needs this layer: it restricts, or its
    /// exec runs something, which stays readable under a nested fs
    /// restriction even where the layer denotes `t`.
    pub fn is_shown(&self) -> bool {
        let runs = (self.exec.as_ref()).is_some_and(|exec| exec.allows().next().is_some());
        self.is_restrictive() || runs
    }

    /// Take hold again of every exclusion's objects on this host.
    pub(crate) fn rehold(&mut self) {
        if let Some(fs) = &mut self.fs {
            fs.rehold();
        }
        if let Some(exec) = &mut self.exec {
            exec.rehold();
        }
    }

    /// This layer, its exec beside every program: the table an extension of
    /// an omitted exec axis makes, which no grant spells.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_every(self) -> Self {
        let every = ExecRules::new([super::exec::ExecAllow::Any], []);
        Self {
            exec: Some(self.exec.unwrap_or_default().join(every)),
            ..self
        }
    }

    /// The axes of the grant this layer is the decode of, each rule as
    /// written and resolved: an anchored place as the absolute spelling it
    /// froze to.  Exec is left out where it runs every program, which no
    /// grant spells.
    pub fn axes(&self) -> Axes {
        Axes {
            exec: (self.exec.as_ref())
                .filter(|exec| !exec.runs_every())
                .map(ExecRules::written),
            fs: self.fs.as_ref().map(FsLayer::written),
            net: self.net,
            gpu: self.gpu,
            editor: self.editor.clone(),
            shell: self.shell.clone(),
        }
    }

    /// This layer as data, decode's inverse on the host that decoded it.
    /// Every program arises only as `t ⊕ fragment`, beside the fragment's own
    /// rules, so those rules are the fragment: nothing beside the resolution
    /// is kept.
    pub fn value(&self) -> LayerValue {
        let every = (self.exec.as_ref()).filter(|exec| exec.runs_every());
        let fragment = every.map(|exec| Axes {
            exec: Some(exec.written()),
            ..Axes::default()
        });
        LayerValue {
            grant: GrantValue::from(self.axes()).into(),
            fragment: fragment.map(|axes| GrantValue::from(axes).into()),
        }
    }
}

/// A shell's stack holds independent lexical chains of attenuating layers.
///
/// Within one lexical chain (`grant { ... }` nesting), `fs::region` pairs each
/// `fs` layer with the running `exec` meet up to that layer; across independent
/// chains ([`Meet::meet`]), each chain's `fs::region` is computed over its own
/// `exec` scan and the resulting regions are met.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GrantStack {
    layers: Vec<GrantLayer>,
    /// Strictly increasing internal chain boundaries (`0 < cut < layers.len()`).
    cuts: Vec<usize>,
}

impl GrantStack {
    /// Where every shell starts; `grant { ... }` blocks and the session-wide
    /// `--capabilities` ceiling push attenuating layers on top.
    pub fn root() -> Self {
        Self::of_chain(vec![GrantLayer::root()])
    }

    pub(crate) fn of_chain(layers: Vec<GrantLayer>) -> Self {
        Self {
            layers,
            cuts: Vec::new(),
        }
    }

    /// True iff some layer restricts (denotes other than `t`): what
    /// `Shell::has_active_capabilities` reports.
    pub fn is_restrictive(&self) -> bool {
        self.layers.iter().any(GrantLayer::is_restrictive)
    }

    /// Whether every layer is the ambient root: a stack that holds no position
    /// and no identity, so means the same on every host.
    pub fn is_root(&self) -> bool {
        self.layers.iter().all(|l| *l == GrantLayer::root())
    }

    /// Whether no layer restricts exec: the one question of exec denoting `t`.
    pub fn exec_is_top(&self) -> bool {
        self.exec().all(Axis::is_top)
    }

    /// Whether no layer restricts fs: the one question of fs denoting `t`.
    pub fn fs_is_top(&self) -> bool {
        self.fs().all(Axis::is_top)
    }

    /// Push `layer` onto the last chain.
    pub fn push(&mut self, layer: GrantLayer) {
        self.layers.push(layer);
    }

    /// Remove the layer pushed at `at`, keeping any session layer or chain
    /// pushed above it meanwhile.
    pub(crate) fn remove(&mut self, at: usize) {
        self.layers.remove(at);
        for cut in self.cuts.iter_mut().filter(|cut| **cut > at) {
            *cut -= 1;
        }
        let len = self.layers.len();
        self.cuts.retain(|&cut| 0 < cut && cut < len);
        self.cuts.dedup();
    }

    pub fn len(&self) -> usize {
        self.layers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    pub fn layers(&self) -> impl Iterator<Item = &GrantLayer> {
        self.layers.iter()
    }

    /// Each chain's span of `layers`, oldest first.
    fn spans(&self) -> impl Iterator<Item = Range<usize>> {
        let starts = std::iter::once(0).chain(self.cuts.iter().copied());
        let ends = self.cuts.iter().copied().chain([self.layers.len()]);
        starts
            .zip(ends)
            .map(|(start, end)| start..end)
            .filter(|span| !span.is_empty())
    }

    /// Each independent lexical chain of layers, oldest first.
    pub(crate) fn chains(&self) -> impl Iterator<Item = &[GrantLayer]> {
        self.spans().map(move |span| &self.layers[span])
    }

    /// The layers from `offset` on, chain by chain, less the ambient
    /// [`GrantLayer::root`].
    #[must_use]
    pub(crate) fn slice_from(&self, offset: usize) -> Self {
        self.spans()
            .filter(|span| span.end > offset)
            .filter_map(|span| {
                let (below, above) =
                    self.layers[span.clone()].split_at(offset.saturating_sub(span.start));
                let above: Vec<GrantLayer> = above
                    .iter()
                    .filter(|l| **l != GrantLayer::root())
                    .cloned()
                    .collect();
                // `fs::region` paired `above` with the exec met `below`; seeding
                // it makes a replacement read exactly what its original did.
                let seed = rules(below).map(|exec| GrantLayer {
                    exec: Some(exec),
                    ..GrantLayer::root()
                });
                (!above.is_empty()).then(|| Self::of_chain(seed.into_iter().chain(above).collect()))
            })
            .fold(Self::default(), Meet::meet)
    }

    /// Take hold again of every exclusion's object on this host: the one walk
    /// a received stack costs, and the only thing a receiver does to it.  A
    /// parent's decode and a recipe's boot call it.  Never fails: an object not
    /// found at its position stays unheld.
    pub fn rehold(&mut self) {
        self.layers.iter_mut().for_each(GrantLayer::rehold);
    }

    /// The identity of every object the fs exclusions hold, `None` where one
    /// is unheld: what a test asks of a receiver's `rehold`.
    #[cfg(all(test, unix))]
    pub(crate) fn held_ids(&self) -> Vec<Option<crate::path::ObjectId>> {
        self.fs()
            .flat_map(|fs| fs.wire().denies)
            .flat_map(|deny| deny.real.held_ids())
            .collect()
    }

    /// Layers with no opinion are skipped, here and in `fs` below: the folds
    /// intersect what remains, and an empty run means no attenuation.
    pub(crate) fn exec(&self) -> impl Iterator<Item = &ExecRules> {
        self.layers.iter().filter_map(|l| l.exec.as_ref())
    }

    pub(crate) fn fs(&self) -> impl Iterator<Item = &FsLayer> {
        self.layers.iter().filter_map(|l| l.fs.as_ref())
    }

    /// The stack's network veto: any layer's binds the whole stack.
    pub fn net(&self) -> Option<Net> {
        self.layers.iter().find_map(|l| l.net)
    }

    /// The stack's GPU veto: any layer's binds the whole stack.
    pub fn gpu(&self) -> Option<Gpu> {
        self.layers.iter().find_map(|l| l.gpu)
    }

    /// A meet over the layers: one `false` vote anywhere withholds `flag`
    /// whatever sits above it, and silence permits.  A verb's gate, not an OS
    /// rule, so it reaches no sandbox projection.
    pub fn permits(&self, flag: Flag) -> bool {
        self.layers.iter().all(|l| flag.vote(l) != Some(false))
    }
}

impl Meet for GrantStack {
    fn meet(mut self, other: Self) -> Self {
        if other.layers.is_empty() {
            return self;
        }
        if self.layers.is_empty() {
            return other;
        }
        let base = self.layers.len();
        self.cuts.push(base);
        self.cuts.extend(other.cuts.into_iter().map(|c| base + c));
        self.layers.extend(other.layers);
        self
    }
}

impl IntoIterator for GrantStack {
    type Item = GrantLayer;
    type IntoIter = std::vec::IntoIter<GrantLayer>;
    fn into_iter(self) -> Self::IntoIter {
        self.layers.into_iter()
    }
}

// ── Axis impls ────────────────────────────────────────────────────────────

impl Join for Net {
    fn join(self, _: Self) -> Self {
        Self::Offline
    }
}

impl Axis for Net {
    fn join_top(self) -> Option<Self> {
        Some(Self::Offline)
    }

    fn is_top(&self) -> bool {
        false
    }
}

impl Join for Gpu {
    fn join(self, _: Self) -> Self {
        Self::Withheld
    }
}

impl Axis for Gpu {
    fn join_top(self) -> Option<Self> {
        Some(Self::Withheld)
    }

    fn is_top(&self) -> bool {
        false
    }
}

impl<V: Ord + VariantArray> Join for BTreeSet<V> {
    fn join(mut self, other: Self) -> Self {
        self.extend(other);
        self
    }
}

impl<V: Ord + VariantArray> Axis for BTreeSet<V> {
    fn join_top(self) -> Option<Self> {
        None
    }

    fn is_top(&self) -> bool {
        self.len() == V::VARIANTS.len()
    }
}
