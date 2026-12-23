//! Each layer retains the resolved positions and exclusion evidence from its host.
//! Restriction is truth meet ([`Meet`]); extension is information join ([`Join`]).
//! Omission denotes `t` in a layer and `⊥` in an extension. The guard and sandbox
//! fold the layers before turning [`Evidence`] into a decision.

use super::exec::{ExecRules, nest};
use super::fs::FsLayer;
use crate::authority::grant::value::{ExtendedGrant, Grant, Resolved};
use crate::data::FOValue;
use crate::data::datum::Datum;
use crate::fact::DecodeFailure;
use crate::path::{Excluded, GrantSpelling, RealPath, Subject, Trace};
use crate::{label, record, variant};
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

/// A resolved axis's extension of the unrestricted policy.
pub(crate) trait Axis: Join + Sized {
    /// `t ⊕ self`; `None`, which is `t`, where omission loses nothing.
    fn join_top(self) -> Option<Self>;
    /// Denotes `t`: restricts nothing.
    fn is_top(&self) -> bool;
}

/// An extension: an omitted axis states nothing (`⊥`), where an
/// omitted axis of a [`Grant<Resolved>`] restricts nothing (`t`).  Only
/// [`Grant::<Resolved>::extend`] consumes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extension(Grant<Resolved>);

impl Extension {
    /// `layer` read as an extension: an axis it omits now states nothing.
    pub(crate) fn of(layer: Grant<Resolved>) -> Self {
        Self(layer)
    }
}

fn extend<T: Axis>(base: Option<T>, extension: Option<T>) -> Option<T> {
    match (base, extension) {
        (base, None) => base,
        (None, Some(extension)) => extension.join_top(),
        (Some(base), Some(extension)) => Some(base.join(extension)),
    }
}

/// The `_ed-*` builtins a layer lets through.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, VariantArray, EnumString, IntoStaticStr,
)]
#[strum(serialize_all = "kebab-case")]
pub enum EditorVerb {
    Read,
    Write,
    Tui,
}

/// The shell verbs a layer lets through: `cd`, and birthing a process this
/// session stops owning.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, VariantArray, EnumString, IntoStaticStr,
)]
#[strum(serialize_all = "kebab-case")]
pub enum ShellVerb {
    Chdir,
    Detach,
}

/// Networking a layer withholds; the veto is sticky.
#[derive(Debug, Clone, Copy, PartialEq, Eq, VariantArray, EnumString, IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
pub enum Net {
    Offline,
}
label!(Net);

/// The GPU a layer withholds; the veto is sticky.
#[derive(Debug, Clone, Copy, PartialEq, Eq, VariantArray, EnumString, IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
pub enum Gpu {
    Withheld,
}
label!(Gpu);

/// A builtin verb subject to the stack's restrictions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flag {
    Editor(EditorVerb),
    Shell(ShellVerb),
}

impl Flag {
    /// Whether a layer lists the verb; `None` abstains.
    fn vote(self, layer: &Grant<Resolved>) -> Option<bool> {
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
variant!(Extent {
    Everywhere: "everywhere",
    Under { position: "position", passed: "passed" }: "under",
});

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
/// is [`Extent`] for an allowance and [`Excluded`]
/// for an exclusion.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct GrantPath<R> {
    pub written: GrantSpelling,
    pub real: R,
}
record!(<R: Datum> GrantPath<R> {
    written: "written",
    real: "real",
});

impl std::fmt::Display for GrantPath<Excluded> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.written.slashed())
    }
}

impl GrantPath<Extent> {
    /// What holds everywhere, as the root spelling says it.
    pub(crate) fn everywhere() -> Self {
        Self {
            written: GrantSpelling::root(),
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

impl Grant<Resolved> {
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

    /// An extension adds allowances and exclusions. An omitted base axis
    /// remains unrestricted, less the extension's exclusions.
    #[must_use]
    pub fn extend(self, Extension(extension): Extension) -> Self {
        Self {
            fs: extend(self.fs, extension.fs),
            exec: extend(self.exec, extension.exec),
            net: extend(self.net, extension.net),
            gpu: extend(self.gpu, extension.gpu),
            editor: extend(self.editor, extension.editor),
            shell: extend(self.shell, extension.shell),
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
        let runs = (self.exec.as_ref()).is_some_and(|exec| exec.0.allows().next().is_some());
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

    /// Write this layer using absolute paths. An exec axis admitting every
    /// program is expressed by extending an omitted exec axis.
    pub fn written(&self) -> ExtendedGrant {
        let mut grant = self.map(ExecRules::written, FsLayer::written);
        let extension = self
            .exec
            .as_ref()
            .filter(|exec| exec.runs_every())
            .map(|_| Grant {
                exec: grant.exec.take(),
                ..Grant::default()
            });
        ExtendedGrant { grant, extension }
    }
}

/// Layers pushed at once, none beneath another: they mean the meet of what
/// each means alone, so their order says nothing.
pub(crate) type Peers = Vec<Grant<Resolved>>;

/// A shell's stack holds independent lexical chains of attenuating layers.
///
/// Within one lexical chain (`grant { ... }` nesting), `fs::region` pairs each
/// `fs` layer with the running `exec` meet up to that layer, once over each of
/// the [`Peers`] beneath it; across independent chains ([`Meet::meet`]), each
/// chain's `fs::region` is computed over its own `exec` scan and the resulting
/// regions are met.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GrantStack {
    /// Oldest first; a layer pushed alone is its own only peer.
    peers: Vec<Peers>,
    /// Strictly increasing internal chain boundaries (`0 < cut < peers.len()`).
    cuts: Vec<usize>,
}

impl GrantStack {
    /// Where every shell starts; `grant { ... }` blocks and the session-wide
    /// `--capabilities` ceiling push attenuating layers on top.
    pub fn root() -> Self {
        Self::of_chain(vec![vec![Grant::<Resolved>::root()]])
    }

    pub(crate) fn of_chain(peers: Vec<Peers>) -> Self {
        Self {
            peers,
            cuts: Vec::new(),
        }
    }

    /// True iff some layer restricts (denotes other than `t`): what
    /// `Shell::has_active_capabilities` reports.
    pub fn is_restrictive(&self) -> bool {
        self.layers().any(Grant::<Resolved>::is_restrictive)
    }

    /// Whether every layer is the ambient root: a stack that holds no position
    /// and no identity, so means the same on every host.
    pub fn is_root(&self) -> bool {
        self.layers().all(|l| *l == Grant::<Resolved>::root())
    }

    /// Whether exec denotes `t` in every layer.
    pub fn exec_is_top(&self) -> bool {
        self.exec().all(Axis::is_top)
    }

    /// Whether fs denotes `t` in every layer.
    pub fn fs_is_top(&self) -> bool {
        self.fs().all(Axis::is_top)
    }

    /// Push `layer` onto the last chain.
    pub fn push(&mut self, layer: Grant<Resolved>) {
        self.push_peers(vec![layer]);
    }

    /// Push `layers` onto the last chain side by side.
    pub fn push_peers(&mut self, layers: Vec<Grant<Resolved>>) {
        if !layers.is_empty() {
            self.peers.push(layers);
        }
    }

    /// Push `above`: its first chain continues the last one here, the rest
    /// stay independent.
    pub(crate) fn push_stack(&mut self, above: Self) {
        let base = self.peers.len();
        self.cuts.extend(above.cuts.into_iter().map(|c| base + c));
        self.peers.extend(above.peers);
    }

    /// Remove the peers pushed at `at`, keeping any session layer or chain
    /// pushed above them meanwhile.
    pub(crate) fn remove(&mut self, at: usize) {
        self.peers.remove(at);
        for cut in self.cuts.iter_mut().filter(|cut| **cut > at) {
            *cut -= 1;
        }
        let len = self.peers.len();
        self.cuts.retain(|&cut| 0 < cut && cut < len);
        self.cuts.dedup();
    }

    /// The stack's depth: peers count once.
    pub fn len(&self) -> usize {
        self.peers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.peers.is_empty()
    }

    pub fn layers(&self) -> impl Iterator<Item = &Grant<Resolved>> {
        self.peers.iter().flatten()
    }

    /// Each chain's span of `peers`, oldest first.
    fn spans(cuts: &[usize], len: usize) -> impl Iterator<Item = Range<usize>> {
        let starts = std::iter::once(0).chain(cuts.iter().copied());
        let ends = cuts.iter().copied().chain([len]);
        starts
            .zip(ends)
            .map(|(start, end)| start..end)
            .filter(|span| !span.is_empty())
    }

    /// Each independent lexical chain, oldest first.
    pub(crate) fn chains(&self) -> impl Iterator<Item = &[Peers]> {
        Self::spans(&self.cuts, self.peers.len()).map(move |span| &self.peers[span])
    }

    /// Move out each independent lexical chain, oldest first.
    fn into_chains(self) -> impl Iterator<Item = Vec<Peers>> {
        let mut peers = self.peers.into_iter();
        let len = peers.len();
        let mut start = 0;
        self.cuts
            .into_iter()
            .chain((len != 0).then_some(len))
            .map(move |end| {
                let count = end - start;
                start = end;
                peers.by_ref().take(count).collect()
            })
    }

    /// The peers from `offset` on, chain by chain, less those that are all the
    /// ambient [`Grant::<Resolved>::root`].
    #[must_use]
    pub(crate) fn slice_from(&self, offset: usize) -> Self {
        Self::spans(&self.cuts, self.peers.len())
            .filter(|span| span.end > offset)
            .filter_map(|span| {
                let (below, above) =
                    self.peers[span.clone()].split_at(offset.saturating_sub(span.start));
                let above: Vec<Peers> = above
                    .iter()
                    .filter(|peers| peers.iter().any(|l| *l != Grant::<Resolved>::root()))
                    .cloned()
                    .collect();
                // `fs::region` paired `above` with each exec meet `below`; seeding
                // them makes a replacement read exactly what its original did.
                let runs = below.iter().fold(vec![None], |runs, peers| {
                    nest(&runs, peers).into_iter().map(|(_, r)| r).collect()
                });
                let seed = runs.iter().any(Option::is_some).then(|| {
                    let only = |exec| Grant::<Resolved> {
                        exec,
                        ..Grant::<Resolved>::root()
                    };
                    runs.into_iter().map(only).collect()
                });
                (!above.is_empty()).then(|| Self::of_chain(seed.into_iter().chain(above).collect()))
            })
            .fold(Self::default(), Meet::meet)
    }

    /// Reacquire exclusions' handles on this host; absent objects stay unheld.
    pub fn rehold(&mut self) {
        (self.peers.iter_mut().flatten()).for_each(Grant::<Resolved>::rehold);
    }

    /// The identity of every object the fs exclusions hold, `None` where one
    /// is unheld: what a test asks of a receiver's `rehold`.
    #[cfg(all(test, unix))]
    pub(crate) fn held_ids(&self) -> Vec<Option<crate::path::ObjectId>> {
        self.fs()
            .flat_map(FsLayer::denies)
            .flat_map(|deny| deny.real.held_ids())
            .collect()
    }

    /// Layers with no opinion are skipped, here and in `fs` below: the folds
    /// intersect what remains, and an empty run means no attenuation.
    pub(crate) fn exec(&self) -> impl Iterator<Item = &ExecRules> {
        self.layers().filter_map(|l| l.exec.as_ref())
    }

    pub(crate) fn fs(&self) -> impl Iterator<Item = &FsLayer> {
        self.layers().filter_map(|l| l.fs.as_ref())
    }

    /// The stack's network veto: any layer's binds the whole stack.
    pub fn net(&self) -> Option<Net> {
        self.layers().find_map(|l| l.net)
    }

    /// The stack's GPU veto: any layer's binds the whole stack.
    pub fn gpu(&self) -> Option<Gpu> {
        self.layers().find_map(|l| l.gpu)
    }

    /// Any layer can withhold `flag`; omitted axes abstain.
    pub fn permits(&self, flag: Flag) -> bool {
        self.layers().all(|l| flag.vote(l) != Some(false))
    }
}

/// The independent chains, each a list of peers, oldest first.
impl Datum for GrantStack {
    fn encode(self) -> FOValue {
        self.into_chains().collect::<Vec<_>>().encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let chains: Vec<Vec<Peers>> = Datum::decode(v)?;
        Ok(chains
            .into_iter()
            .map(Self::of_chain)
            .fold(Self::default(), Meet::meet))
    }
}

impl Meet for GrantStack {
    fn meet(mut self, other: Self) -> Self {
        if other.is_empty() {
            return self;
        }
        if self.is_empty() {
            return other;
        }
        self.cuts.push(self.peers.len());
        self.push_stack(other);
        self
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
