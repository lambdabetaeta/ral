//! Each layer retains the resolved positions and exclusion evidence from its host.
//! Restriction is truth meet ([`Meet`]); extension is information join ([`Join`]).
//! A subject not named denotes `t` in a layer and `⊥` in an extension. The guard and sandbox
//! fold the layers before turning [`Evidence`] into a decision.

use super::exec::{ExecRules, nest};
use super::fs::FsLayer;
use super::table::{Allows, Denies, Table, Withheld};
use crate::authority::grant::value::{AnyWord, Grant, Item, Server, Side, items, said};
use crate::data::FOValue;
use crate::data::datum::Datum;
use crate::environ::{VarName, is_common};
use crate::fact::DecodeFailure;
use crate::path::{Excluded, GrantSpelling, MatchedBy, RealPath, Subject, Trace};
use std::ffi::OsStr;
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

/// A layer in which a subject that nothing named holds nothing (`⊥`), where a
/// grant's holds `any`.  Only [`Layer::extend`] consumes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extension(Layer);

impl Extension {
    /// `layer`, resolved as an extension.
    pub(crate) fn of(layer: Layer) -> Self {
        Self(layer)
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
    EnumString,
    Datum,
    IntoStaticStr,
    VariantArray,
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
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    EnumString,
    Datum,
    IntoStaticStr,
    VariantArray,
)]
#[strum(serialize_all = "kebab-case")]
pub enum ShellVerb {
    Chdir,
    Detach,
}

/// What a builtin asks the stack for by name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Datum)]
pub enum Flag {
    Editor(EditorVerb),
    Shell(ShellVerb),
    Server(Server),
}

impl Flag {
    /// The key as a side of a grant spells it, for example `` shell: [`detach] ``.
    pub fn key(&self) -> String {
        match self {
            Self::Editor(v) => format!("editor: [`{}]", <&str>::from(v)),
            Self::Shell(v) => format!("shell: [`{}]", <&str>::from(v)),
            Self::Server(server) => format!("net: [{server}]"),
        }
    }
}

/// What a grant gives or withholds by its name alone.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Datum)]
pub(crate) enum Privilege {
    /// The whole network, every server with it.
    Net,
    Gpu,
    /// A variable of the host, `None` being every one.
    Env(Option<VarName>),
    Verb(Flag),
}

impl Allows for Privilege {
    type Subject<'a> = &'a Self;

    fn contains(&self, subject: &Self) -> bool {
        self == subject
            || matches!(
                (self, subject),
                (Self::Net, Self::Verb(Flag::Server(_))) | (Self::Env(None), Self::Env(Some(_)))
            )
    }

    fn own(&self) -> &Self {
        self
    }

    fn absorbs(&self, other: &Self) -> bool {
        matches!((self, other), (Self::Env(None), Self::Env(Some(_))))
    }
}

impl Denies<Self> for Privilege {
    fn matches(&self, subject: &Self) -> Option<MatchedBy> {
        self.contains(subject).then_some(MatchedBy::Name)
    }
}

/// `any` is every power of its subject.
pub(crate) type Privileges = Table<Privilege, Privilege>;

impl Side {
    fn powers(&self) -> impl Iterator<Item = Privilege> {
        fn verbs<V: VariantArray>(list: Option<&[Item<V>]>) -> impl Iterator<Item = &V> {
            list.unwrap_or_default().iter().flat_map(|item| match item {
                Item::Any => V::VARIANTS,
                Item::One(verb) => std::slice::from_ref(verb),
            })
        }
        let editor = verbs(self.editor.as_deref()).map(|&v| Flag::Editor(v));
        let shell = verbs(self.shell.as_deref()).map(|&v| Flag::Shell(v));
        let net = self.net.iter().flatten().map(|item| match item {
            Item::Any => Privilege::Net,
            Item::One(server) => Privilege::Verb(Flag::Server(server.clone())),
        });
        let env = self.env.iter().flatten().map(|item| match item {
            Item::Any => Privilege::Env(None),
            Item::One(name) => Privilege::Env(Some(name.clone())),
        });
        net.chain(env)
            .chain(self.gpu.iter().flatten().map(|_| Privilege::Gpu))
            .chain(editor.chain(shell).map(Privilege::Verb))
    }
}

impl Grant {
    pub(crate) fn powers(&self) -> Privileges {
        Privileges::new(self.allow.powers(), self.deny.powers())
    }
}

/// Where an allowance holds: everywhere (the root spelling `/`, on every
/// host, or a spelling whose walk reached the root on a host whose root is
/// `/`), or under a position.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Datum)]
pub struct Extent {
    /// `None` for everywhere.
    pub position: Option<RealPath>,
    /// What the walk there passed ([`Trace::passed`]).
    pub passed: Vec<RealPath>,
}

impl Extent {
    /// Whether this extent contains `subject`: everywhere contains every
    /// subject, a position what lies beneath it and never everywhere.
    pub(crate) fn contains(&self, subject: Subject<'_>) -> bool {
        (self.real()).is_none_or(|position| subject.beneath(position))
    }

    /// The subject this extent is itself judged at.
    pub(crate) fn own(&self) -> Subject<'_> {
        (self.real()).map_or(Subject::Everywhere, Subject::Position)
    }

    /// The position this extent holds from; `None` for everywhere, which no
    /// walk makes on Windows.
    pub(crate) fn real(&self) -> Option<&RealPath> {
        self.position.as_ref()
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
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Datum)]
pub struct GrantPath<R> {
    pub written: GrantSpelling,
    pub real: R,
}

impl std::fmt::Display for GrantPath<Excluded> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.written.slashed())
    }
}

impl GrantPath<Extent> {
    /// What holds everywhere, as the root spelling says it.
    #[cfg(test)]
    pub(crate) fn everywhere() -> Self {
        Self {
            written: GrantSpelling::root(),
            real: Extent::default(),
        }
    }
}

/// Everywhere if the walk reached the root, as the root spelling does.
impl From<&Trace> for Extent {
    fn from(trace: &Trace) -> Self {
        Self {
            position: (!trace.real().is_universal()).then(|| trace.real().clone()),
            passed: trace.passed().to_vec(),
        }
    }
}

impl GrantPath<Trace> {
    /// This walk read as an allowance's extent.
    pub(crate) fn extent(self) -> GrantPath<Extent> {
        GrantPath {
            real: Extent::from(&self.real),
            written: self.written,
        }
    }
}

/// A grant resolved.
///
/// Allowances name resolved positions; exclusions also retain object evidence.
/// Decoding preserves the traces; `rehold` reacquires their handles.  The
/// default allows nothing: pushed, it withholds all positive authority.
#[derive(Debug, Clone, Default, PartialEq, Eq, Datum)]
pub struct Layer {
    pub(crate) files: FsLayer,
    pub(crate) run: ExecRules,
    pub(crate) powers: Privileges,
}

impl Layer {
    /// Ambient authority, the lattice top: `any` everywhere.
    pub fn root() -> Self {
        Self {
            files: FsLayer::any(),
            run: ExecRules::any(),
            powers: Grant::default().filled().powers(),
        }
    }

    /// The union on every list.
    #[must_use]
    pub fn extend(self, Extension(more): Extension) -> Self {
        Self {
            files: self.files.join(more.files),
            run: self.run.join(more.run),
            powers: self.powers.join(more.powers),
        }
    }

    /// True iff some subject does not denote `t`; any denial restricts.
    pub fn is_restrictive(&self) -> bool {
        let every_power =
            (Self::root().powers.allows()).all(|power| self.powers.admits(power).is_ok());
        let denies = self.powers.denies().next().is_some();
        !(self.files.is_top() && self.run.is_top() && every_power && !denies)
    }

    fn restricts_beyond_files(&self) -> bool {
        let withheld = |power| self.powers.withheld(&power).is_some();
        !self.run.is_top() || withheld(Privilege::Net) || withheld(Privilege::Gpu)
    }

    /// Whether a reader of the stack needs this layer.  One that denotes `t`
    /// may still name what runs, readable under a nested fs restriction.
    pub fn is_shown(&self) -> bool {
        *self != Self::root()
    }

    /// Take hold again of every exclusion's objects on this host.
    pub(crate) fn rehold(&mut self) {
        self.files.rehold();
        self.run.rehold();
    }

    /// This layer as a grant in absolute paths, which resolves back to it.
    pub fn written(&self) -> Grant {
        let Grant { allow, deny } = self.files.written();
        let [run, not_run] = self.run.written();
        let [net, not_net] = self.words(&[(Privilege::Net, Item::Any)]);
        let servers = self.powers.allows().filter_map(|power| match power {
            Privilege::Verb(Flag::Server(server)) => Some(Item::One(server.clone())),
            _ => None,
        });
        let net = net.unwrap_or_else(|| vec![Item::Any]);
        let net = said(net.into_iter().chain(servers).collect(), &[Item::Any]);
        let env = said(variables(self.powers.allows()), &[Item::Any]);
        let not_env = said(variables(self.powers.denies()), &[]);
        let [gpu, not_gpu] = self.words(&[(Privilege::Gpu, AnyWord::Any)]);
        let [editor, not_editor] = self.words(&every(Flag::Editor));
        let [shell, not_shell] = self.words(&every(Flag::Shell));
        Grant {
            allow: Side {
                run,
                net,
                env,
                gpu,
                editor,
                shell,
                ..allow
            },
            deny: Side {
                run: not_run,
                net: not_net,
                env: not_env,
                gpu: not_gpu,
                editor: not_editor,
                shell: not_shell,
                ..deny
            },
        }
    }

    /// What each side lists of a subject whose powers are `all`.
    fn words<T: Clone + PartialEq>(&self, all: &[(Privilege, T)]) -> [Option<Vec<T>>; 2] {
        let of = |side: fn(Evidence) -> bool| -> Vec<T> {
            let held = (all.iter()).filter(|(power, _)| side(self.powers.evidence(power)));
            held.map(|(_, word)| word.clone()).collect()
        };
        let (allow, deny) = (of(|e| e.positive), of(|e| e.negative));
        [(allow.len() < all.len()).then_some(allow), said(deny, &[])]
    }
}

/// The variables among `powers`, as a grant lists them.
fn variables<'a>(powers: impl Iterator<Item = &'a Privilege>) -> Vec<Item<VarName>> {
    items(powers.filter_map(|power| match power {
        Privilege::Env(name) => Some(name.clone()),
        _ => None,
    }))
}

/// Every verb of a subject, as a power and as a grant lists it.
fn every<V: VariantArray + Copy>(flag: fn(V) -> Flag) -> Vec<(Privilege, Item<V>)> {
    (V::VARIANTS.iter())
        .map(|&verb| (Privilege::Verb(flag(verb)), Item::One(verb)))
        .collect()
}

/// Layers pushed at once, none beneath another: they mean the meet of what
/// each means alone, so their order says nothing.
pub(crate) type Peers = Vec<Layer>;

/// A shell's stack holds independent lexical chains of attenuating layers.
///
/// Within one lexical chain (`grant { ... }` nesting), `fs::region` pairs each
/// `fs` layer with the running `exec` meet up to that layer, once over each of
/// the [`Peers`] beneath it; across independent chains ([`Meet::meet`]), each
/// chain's `fs::region` is computed over its own `exec` scan and the resulting
/// regions are met.
///
/// It is its chains, oldest first, each of its peers; none is empty. A layer
/// pushed alone is its own only peer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GrantStack(Vec<Vec<Peers>>);

impl GrantStack {
    /// Where every shell starts; `grant { ... }` blocks and the session-wide
    /// `--capabilities` ceiling push attenuating layers on top.
    pub fn root() -> Self {
        Self::of_chain(vec![vec![Layer::root()]])
    }

    /// One chain, less the depths at which nothing stands.
    pub(crate) fn of_chain(mut peers: Vec<Peers>) -> Self {
        peers.retain(|peers| !peers.is_empty());
        Self(if peers.is_empty() {
            vec![]
        } else {
            vec![peers]
        })
    }

    /// True iff some layer restricts (denotes other than `t`): what
    /// `Shell::has_active_capabilities` reports.
    pub fn is_restrictive(&self) -> bool {
        self.layers().any(Layer::is_restrictive)
    }

    /// Whether every layer is the ambient root: a stack that holds no position
    /// and no identity, so means the same on every host.
    pub fn is_root(&self) -> bool {
        self.layers().all(|l| *l == Layer::root())
    }

    /// Whether exec denotes `t` in every layer.
    pub fn exec_is_top(&self) -> bool {
        self.exec().next().is_none()
    }

    /// Whether fs denotes `t` in every layer.
    pub fn fs_is_top(&self) -> bool {
        self.fs().next().is_none()
    }

    /// Push `layer` onto the last chain.
    pub fn push(&mut self, layer: Layer) {
        self.push_peers(vec![layer]);
    }

    /// Push `layers` onto the last chain side by side.
    pub fn push_peers(&mut self, layers: Vec<Layer>) {
        self.push_stack(Self::of_chain(vec![layers]));
    }

    /// Push `above`: its first chain continues the last one here, the rest
    /// stay independent.
    pub(crate) fn push_stack(&mut self, Self(above): Self) {
        let mut above = above.into_iter();
        if let Some(last) = self.0.last_mut() {
            last.extend(above.next().into_iter().flatten());
        }
        self.0.extend(above);
    }

    /// Remove the peers pushed at `at`, keeping any session layer or chain
    /// pushed above them meanwhile.
    ///
    /// # Panics
    /// If no peers stand there.
    pub(crate) fn remove(&mut self, mut at: usize) {
        for chain in &mut self.0 {
            if at < chain.len() {
                chain.remove(at);
                self.0.retain(|chain| !chain.is_empty());
                return;
            }
            at -= chain.len();
        }
        panic!("the peers pushed at `at` still stand");
    }

    /// The stack's depth: peers count once.
    pub fn len(&self) -> usize {
        self.0.iter().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn layers(&self) -> impl Iterator<Item = &Layer> {
        self.0.iter().flatten().flatten()
    }

    /// Each independent lexical chain, oldest first.
    pub(crate) fn chains(&self) -> impl Iterator<Item = &[Peers]> {
        self.0.iter().map(Vec::as_slice)
    }

    /// Whether its oldest depths are those of `other`.
    pub(crate) fn starts_with(&self, other: &Self) -> bool {
        (self.0.iter().flatten().take(other.len())).eq(other.0.iter().flatten())
    }

    /// The peers from `offset` on, chain by chain, less those that are all the
    /// ambient [`Layer::root`].
    #[must_use]
    pub(crate) fn slice_from(&self, offset: usize) -> Self {
        let mut start = 0;
        self.chains()
            .filter_map(|chain| {
                let below = offset.saturating_sub(start).min(chain.len());
                start += chain.len();
                let (below, above) = chain.split_at(below);
                let above: Vec<Peers> = above
                    .iter()
                    .filter(|peers| peers.iter().any(|l| *l != Layer::root()))
                    .cloned()
                    .collect();
                if above.is_empty() {
                    return None;
                }
                // `fs::region` paired `above` with each exec meet `below`; seeding
                // them makes a replacement read exactly what its original did.
                let runs = below.iter().fold(vec![ExecRules::any()], |runs, peers| {
                    nest(&runs, peers).into_iter().map(|(_, r)| r).collect()
                });
                let seed = runs.iter().any(|run| *run != ExecRules::any()).then(|| {
                    let only = |run| Layer {
                        run,
                        ..Layer::root()
                    };
                    runs.into_iter().map(only).collect()
                });
                Some(Self::of_chain(seed.into_iter().chain(above).collect()))
            })
            .fold(Self::default(), Meet::meet)
    }

    /// Reacquire exclusions' handles on this host; absent objects stay unheld.
    pub fn rehold(&mut self) {
        (self.0.iter_mut().flatten().flatten()).for_each(Layer::rehold);
    }

    /// The identity of every object the fs exclusions hold, `None` where one
    /// is unheld: what a test asks of a receiver's `rehold`.
    #[cfg(all(test, unix))]
    pub(crate) fn held_ids(&self) -> Vec<Option<crate::path::ObjectId>> {
        self.fs()
            .flat_map(FsLayer::denies)
            .flat_map(|(_, deny)| deny.real.held_ids())
            .collect()
    }

    /// The tables of programs that restrict.
    pub(crate) fn exec(&self) -> impl Iterator<Item = &ExecRules> {
        (self.layers().map(|layer| &layer.run)).filter(|run| !run.is_top())
    }

    /// The tables of files that restrict.
    pub(crate) fn fs(&self) -> impl Iterator<Item = &FsLayer> {
        (self.layers().map(|layer| &layer.files)).filter(|files| !files.is_top())
    }

    /// Whether some grant, with those around it, leaves writing everywhere yet
    /// restricts programs, the network or the GPU.  Then no place says which
    /// sockets it means, and it opens none; nor does a grant within it.
    pub(crate) fn shuts_sockets(&self) -> bool {
        let everywhere = |layer: &&Layer| layer.files.writes_everywhere();
        // Each peer lies beneath what follows as if alone, so one is enough to go on.
        (self.chains().flatten())
            .take_while(|peers| peers.iter().any(|layer| everywhere(&layer)))
            .any(|peers| (peers.iter().filter(everywhere)).any(Layer::restricts_beyond_files))
    }

    /// Whether the host's variable `name` is shown under these layers: every
    /// grant gives the common ones.
    pub fn gives(&self, name: &OsStr) -> bool {
        let name = VarName::from(&*String::from_utf8_lossy(name.as_encoded_bytes()));
        is_common(&name) || self.withheld(&Privilege::Env(Some(name))).is_none()
    }

    /// Whether any layer withholds the network: one server allowed leaves programs offline.
    pub fn offline(&self) -> bool {
        self.withheld(&Privilege::Net).is_some()
    }

    /// Whether any layer withholds the GPU.
    pub fn gpu_withheld(&self) -> bool {
        self.withheld(&Privilege::Gpu).is_some()
    }

    /// Any layer can withhold `flag`.
    pub fn permits(&self, flag: Flag) -> bool {
        self.withheld(&Privilege::Verb(flag)).is_none()
    }

    /// Why the layers together withhold `power`, a denial first.
    pub(crate) fn withheld(&self, power: &Privilege) -> Option<Withheld<Privilege>> {
        let powers = self.layers().map(|layer| layer.powers.clone());
        powers.reduce(Meet::meet)?.withheld(power)
    }
}

/// The independent chains, each a list of peers, oldest first.
impl Datum for GrantStack {
    fn encode(self) -> FOValue {
        self.0.encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let chains: Vec<Vec<Peers>> = Datum::decode(v)?;
        let chains = chains.into_iter().map(Self::of_chain);
        Ok(chains.fold(Self::default(), Meet::meet))
    }
}

impl Meet for GrantStack {
    fn meet(mut self, other: Self) -> Self {
        self.0.extend(other.0);
        self
    }
}
