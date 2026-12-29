//! Exec judgments and the meet of resolved exec tables, shared by the guard
//! and the sandbox's [`KernelRules`].

use super::fs::{Baseline, FsAllow};
use super::lattice::{Extent, GrantPath};
use super::table::{Allows, Denies, Table, Withheld};
use super::{GrantStack, Join, Layer, Meet};
use crate::authority::grant::freeze::Selector;
use crate::authority::grant::toolchains::Toolchain;
use crate::authority::grant::value::{Item, Target, items, said};
use crate::data::FOValue;
use crate::data::datum::Datum;
use crate::fact::DecodeFailure;
use crate::path::{
    self, Authority, Depth, Excluded, GrantSpelling, Located, MatchedBy, Reading, RealPath, Trace,
    Unjudged, command_name_key,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// A program admitted for execution and reading under the same stack.
#[derive(Debug)]
#[must_use]
pub(crate) struct Admitted {
    program: Program<Reading>,
}

impl Admitted {
    pub(crate) fn program(&self) -> &Program<Reading> {
        &self.program
    }

    pub(in crate::authority) fn into_program(self) -> Program<Reading> {
        self.program
    }
}

/// Why a stack refused a call.
#[derive(Debug)]
pub(crate) enum ExecDenial {
    Run(Withheld<ExecDeny>),
    /// Allowed to run, but what it reads is not readable (law 7).
    Read(Withheld<GrantPath<Excluded>>),
}

impl GrantStack {
    /// `↓run = ↓exec ∧ ↓read` (law 7): the exec table, then what running
    /// reads, whose judgment of a file vouches for the handle.  A refused
    /// program is dropped, its handle with it.
    pub(crate) fn admit(
        &self,
        baseline: &Baseline,
        program: Program,
    ) -> Result<Admitted, ExecDenial> {
        let called = match &program {
            Program::Tool(_) => None,
            Program::File { arg0, .. } => Some(arg0.as_path()),
        };
        run_withheld(&rules(self), called, program.subject())?;
        let program = match program {
            Program::Tool(name) => {
                self.tool_read(baseline).map_err(ExecDenial::Read)?;
                Program::Tool(name)
            }
            Program::File { arg0, located } => {
                let located =
                    (self.read_region(baseline).judge(*located)).map_err(ExecDenial::Read)?;
                Program::File {
                    arg0,
                    located: Box::new(located),
                }
            }
        };
        Ok(Admitted { program })
    }

    /// [`admit`](Self::admit) of `called`, where a walk of it reached no object: the
    /// same two judgments at the walk's transcript, minting nothing.
    pub(crate) fn admit_name(
        &self,
        baseline: &Baseline,
        called: &Path,
        trace: &Trace,
    ) -> Result<(), ExecDenial> {
        let subject = Subject::Program(path::Subject::Access(trace));
        run_withheld(&rules(self), Some(called), subject)?;
        self.read(baseline, trace).map_err(ExecDenial::Read)
    }

    /// A bundled tool runs ral's image, which only an fs exclusion withholds.
    fn tool_read(&self, baseline: &Baseline) -> Result<(), Withheld<GrantPath<Excluded>>> {
        baseline
            .image()
            .map_or(Ok(()), |own| self.read_not_excluded(baseline, own))
    }
}

/// Why `rules` withholds the run of `subject`, `called` so where it is a file,
/// before what running it reads is asked.
fn run_withheld(
    rules: &ExecRules,
    called: Option<&Path>,
    subject: Subject<'_>,
) -> Result<(), ExecDenial> {
    (called.map_or(Ok(()), |called| rules.admits_name(called)))
        .and_then(|()| rules.0.admits(subject))
        .map_err(ExecDenial::Run)
}

/// What a grant judges, and what the launcher runs.
pub(crate) enum Program<A: Authority = Unjudged> {
    /// A bundled tool, run as ral itself.
    Tool(&'static str),
    /// A held host file. `arg0` preserves the invocation spelling; the kernel
    /// passes a `#!` interpreter the real path.
    File {
        arg0: PathBuf,
        located: Box<Located<A>>,
    },
}

impl<A: Authority> Program<A> {
    pub(crate) fn subject(&self) -> Subject<'_> {
        match self {
            Self::Tool(name) => Subject::Tool(name),
            Self::File { located, .. } => Subject::Program(path::Subject::Access(located.trace())),
        }
    }
}

impl<A: Authority> std::fmt::Debug for Program<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tool(name) => f.debug_tuple("Tool").field(name).finish(),
            Self::File { arg0, located } => f
                .debug_struct("File")
                .field("arg0", arg0)
                .field("trace", located.trace())
                .finish(),
        }
    }
}

/// A file by its real path, a bundled tool by name.
impl<A: Authority> std::fmt::Display for Program<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tool(name) => write!(f, "bundled {name}"),
            Self::File { located, .. } => located.real().fmt(f),
        }
    }
}

/// What a grant judges: a program, by where it is; a directory, by where it
/// is; a bundled tool, by name; or what holds every bundled tool, or every
/// program.  Also what a rule is itself judged at.
#[derive(Clone, Copy)]
pub(crate) enum Subject<'a> {
    Program(path::Subject<'a>),
    Dir(path::Subject<'a>),
    Tool(&'a str),
    Bundled,
    Any,
}

/// What an exec allowance admits.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Datum)]
pub(crate) enum ExecAllow {
    /// Every program.
    Any,
    Dir(GrantPath<Extent>),
    /// A [`Dir`](Self::Dir) of `` `system ``'s, too large to be searched for
    /// denied names at each launch.
    Library(GrantPath<Extent>),
    /// One file, at one position, never everywhere.  `found_as` is the bare
    /// name it was found under: provenance, never consulted by judgement.
    /// Entries differing only in `found_as` hold the same subjects, each
    /// holding the other's `own()`, so the meet's nesting obligation holds.
    File {
        file: GrantPath<Extent>,
        found_as: Option<String>,
    },
    Tool(String),
    /// Every bundled tool.
    Bundled,
}

impl ExecAllow {
    /// This allowance as the kernel holds it; `None` for bundled tools.
    fn kernel(&self) -> Option<KernelAllow> {
        match self {
            Self::Any => Some(KernelAllow::Any),
            Self::Dir(dir) | Self::Library(dir) => Some(KernelAllow::Dir(dir.real.clone())),
            Self::File { file, .. } => file.real.real().cloned().map(KernelAllow::File),
            Self::Tool(_) | Self::Bundled => None,
        }
    }

    /// The key a grant writes, resolved; `None` for every program, which is
    /// `any` and no key.
    fn key(&self) -> Option<Key<'_>> {
        match self {
            Self::Any => None,
            Self::Dir(dir) => Some(Key::Dir(&dir.written)),
            Self::Library(_) => Some(Key::System),
            Self::File {
                found_as: Some(name),
                ..
            }
            | Self::Tool(name) => Some(Key::Name(name)),
            Self::Bundled => Some(Key::Bundled),
            Self::File { file, .. } => Some(Key::File(&file.written)),
        }
    }
}

/// What an exec exclusion refuses.
///
/// `Name` comes first: the derived order is the order a refusal cites, and a
/// denied bare name is cited as written before the file it was found as.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Datum)]
pub(crate) enum ExecDeny {
    Name(Veto),
    /// Every bundled tool, and no file of a tool's name.
    Bundled,
    Dir(GrantPath<Excluded>),
    File(GrantPath<Excluded>),
}

/// A bare exclusion, a veto on the name everywhere: the name as written, and
/// the [`command_name_key`] it judges by.  It crosses as the name alone, and
/// the key is derived again where it lands.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Veto {
    written: String,
    key: String,
}

impl Datum for Veto {
    fn encode(self) -> FOValue {
        self.written.encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        String::decode(v).map(Self::of)
    }
}

impl Veto {
    pub(crate) fn of(name: impl Into<String>) -> Self {
        let written = name.into();
        Self {
            key: command_name_key(&written),
            written,
        }
    }

    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    pub(crate) fn refuses(&self, name: &str) -> bool {
        self.key() == command_name_key(name)
    }

    /// The name as written and as judged: Seatbelt folds case, but keeps apart
    /// some names that the key joins, `kapı` and `kapi` among them.
    #[cfg(target_os = "macos")]
    pub(crate) fn spellings(&self) -> std::collections::BTreeSet<&str> {
        [self.written.as_str(), self.key()].into()
    }
}

impl ExecDeny {
    fn rehold(&mut self) {
        match self {
            Self::Dir(path) | Self::File(path) => path.real.rehold(),
            Self::Name(_) | Self::Bundled => {}
        }
    }

    pub(crate) fn target(&self) -> Target {
        self.key().into()
    }

    /// The key a grant writes, resolved.
    fn key(&self) -> Key<'_> {
        match self {
            Self::Name(veto) => Key::Name(&veto.written),
            Self::Bundled => Key::Bundled,
            Self::Dir(dir) => Key::Dir(&dir.written),
            Self::File(file) => Key::File(&file.written),
        }
    }
}

/// As a grant writes it, resolved: `` `dir `absolute '/opt' ``.
impl std::fmt::Display for ExecDeny {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.target(), f)
    }
}

/// A rule's key resolved: a bare name, the bundled tools, or the spelling a
/// file or directory froze to.  Ordered as a grant lists them, names first.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Key<'a> {
    Name(&'a str),
    Bundled,
    File(&'a GrantSpelling),
    Dir(&'a GrantSpelling),
    System,
}

impl From<Key<'_>> for Target {
    fn from(key: Key<'_>) -> Self {
        match key {
            Key::Name(name) => Self::Name(name.to_owned()),
            Key::Bundled => Self::Bundled,
            Key::File(written) => Self::File(written.into()),
            Key::Dir(written) => Self::Dir(written.into()),
            Key::System => Self::Select(Selector::Toolchain(Toolchain::System)),
        }
    }
}

impl Allows for ExecAllow {
    type Subject<'a> = Subject<'a>;

    /// A tool has no place on disk, and only a program or a directory
    /// speaks to a directory allowance.
    fn contains(&self, subject: Subject<'_>) -> bool {
        match (self, subject) {
            (Self::Any, _) | (Self::Bundled, Subject::Tool(_) | Subject::Bundled) => true,
            (Self::Dir(dir) | Self::Library(dir), Subject::Program(at) | Subject::Dir(at)) => {
                dir.real.contains(at)
            }
            (Self::File { file, .. }, Subject::Program(at)) => {
                (file.real.real()).is_some_and(|real| holds_file(real, at))
            }
            (Self::Tool(tool), Subject::Tool(name)) => tool == name,
            _ => false,
        }
    }

    fn own(&self) -> Subject<'_> {
        match self {
            Self::Any => Subject::Any,
            Self::Dir(dir) | Self::Library(dir) => Subject::Dir(dir.real.own()),
            Self::File { file, .. } => Subject::Program(file.real.own()),
            Self::Tool(name) => Subject::Tool(name),
            Self::Bundled => Subject::Bundled,
        }
    }
}

/// A file allowance holds a program at its own position, and nothing else.
fn holds_file(real: &RealPath, at: path::Subject<'_>) -> bool {
    at.position().is_some_and(|at| *real == *at)
}

/// An exec allowance as the kernel is handed it: no bundled tool, which the
/// kernel sees as ral's own binary.  It holds what its [`ExecAllow`] holds.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum KernelAllow {
    Any,
    Dir(Extent),
    File(RealPath),
}

impl Allows for KernelAllow {
    type Subject<'a> = Subject<'a>;

    fn contains(&self, subject: Subject<'_>) -> bool {
        match (self, subject) {
            (Self::Any, _) => true,
            (Self::Dir(dir), Subject::Program(at) | Subject::Dir(at)) => dir.contains(at),
            (Self::File(real), Subject::Program(at)) => holds_file(real, at),
            _ => false,
        }
    }

    fn own(&self) -> Subject<'_> {
        match self {
            Self::Any => Subject::Any,
            Self::Dir(dir) => Subject::Dir(dir.own()),
            Self::File(real) => Subject::Program(path::Subject::Position(real)),
        }
    }
}

impl ExecDeny {
    /// The one reading both tables give an exclusion.  A tool has no place
    /// on disk, and only a directory exclusion speaks to a directory.  A
    /// name's key is folded already, so it holds every spelling as stored.
    pub(crate) fn matches(&self, subject: Subject<'_>) -> Option<MatchedBy> {
        match (self, subject) {
            (Self::Dir(dir), Subject::Program(at) | Subject::Dir(at)) => {
                dir.real.matches(at, Depth::Within)
            }
            (Self::File(file), Subject::Program(at)) => file.real.matches(at, Depth::Exact),
            (Self::Name(veto), Subject::Tool(name)) => {
                veto.refuses(name).then_some(MatchedBy::Name)
            }
            (Self::Name(veto), Subject::Program(at)) => veto
                .refuses(at.position()?.name()?)
                .then_some(MatchedBy::Name),
            (Self::Bundled, Subject::Tool(_) | Subject::Bundled) => Some(MatchedBy::Name),
            _ => None,
        }
    }
}

impl Denies<ExecAllow> for ExecDeny {
    fn matches(&self, subject: Subject<'_>) -> Option<MatchedBy> {
        Self::matches(self, subject)
    }
}

impl Denies<KernelAllow> for ExecDeny {
    fn matches(&self, subject: Subject<'_>) -> Option<MatchedBy> {
        Self::matches(self, subject)
    }
}

/// Exec authority, as a function from programs to evidence.
#[derive(Clone, Debug, Default, PartialEq, Eq, Datum)]
pub(crate) struct ExecRules(pub(crate) Table<ExecAllow, ExecDeny>);

impl Join for ExecRules {
    fn join(self, other: Self) -> Self {
        Self(self.0.join(other.0))
    }
}

impl Meet for ExecRules {
    fn meet(self, other: Self) -> Self {
        let (ours, theirs) = (self.searched_as(&other), other.searched_as(&self));
        Self(ours.0.meet(theirs.0))
    }
}

/// Exec authority as the kernel holds it ([`ExecRules::for_kernel`]): the
/// kernel sees no tools and no argv, so this is its poorer view of the same
/// evidence.
pub(crate) type KernelRules = Table<KernelAllow, ExecDeny>;

/// A rule of either half.
#[derive(Clone, Debug)]
pub(crate) enum Rule {
    Allow(ExecAllow),
    Deny(Box<ExecDeny>),
}

impl FromIterator<Rule> for ExecRules {
    fn from_iter<I: IntoIterator<Item = Rule>>(rules: I) -> Self {
        let (mut allows, mut denies) = (Vec::new(), Vec::new());
        for rule in rules {
            match rule {
                Rule::Allow(allow) => allows.push(allow),
                Rule::Deny(deny) => denies.push(*deny),
            }
        }
        Self::new(allows, denies)
    }
}

impl ExecRules {
    /// This table, a library that `other` holds by a [`Dir`](ExecAllow::Dir) being one here.
    fn searched_as(&self, other: &Self) -> Self {
        let held = |at: &GrantPath<Extent>| {
            (other.0.allows()).any(|allow| {
                matches!(allow, ExecAllow::Dir(_)) && allow.contains(Subject::Dir(at.real.own()))
            })
        };
        let allows = self.0.allows().cloned().map(|allow| match allow {
            ExecAllow::Library(at) if held(&at) => ExecAllow::Dir(at),
            allow => allow,
        });
        Self::new(allows, self.0.denies().cloned())
    }

    pub(crate) fn new(
        allows: impl IntoIterator<Item = ExecAllow>,
        denies: impl IntoIterator<Item = ExecDeny>,
    ) -> Self {
        Self(Table::new(allows, denies))
    }

    /// This table as the kernel holds it: every rule but those of bundled
    /// tools alone.
    pub(crate) fn for_kernel(&self) -> KernelRules {
        KernelRules::new(
            self.0.allows().filter_map(ExecAllow::kernel),
            (self.0.denies())
                .filter(|deny| !matches!(deny, ExecDeny::Bundled))
                .cloned(),
        )
    }

    /// The fs allowances running makes: each allowed file and directory is a
    /// place, and a directory that holds everywhere reads everywhere, as an
    /// authored `dir /` does.
    pub(crate) fn places(&self) -> impl Iterator<Item = FsAllow> + '_ {
        self.0.allows().filter_map(|scope| match scope {
            ExecAllow::Dir(at) | ExecAllow::Library(at) | ExecAllow::File { file: at, .. } => {
                Some(at.real.real().map_or_else(
                    || FsAllow::Prefix(at.clone()),
                    |place| FsAllow::RunPlace(place.clone()),
                ))
            }
            _ => None,
        })
    }

    /// Take hold again of every exclusion's objects.
    pub(super) fn rehold(&mut self) {
        self.0.rehold_with(ExecDeny::rehold);
    }

    /// What each side of a grant lists, resolved.
    pub(super) fn written(&self) -> [Option<Vec<Item<Target>>>; 2] {
        let allow = items(self.0.allows().map(ExecAllow::key));
        let deny = items(self.0.denies().map(|deny| Some(deny.key())));
        [said(allow, &[Item::Any]), said(deny, &[])]
    }

    /// Whether no veto holds the last name of `called`, which a link may bear.
    fn admits_name(&self, called: &Path) -> Result<(), Withheld<ExecDeny>> {
        let name = path::file_name(called).and_then(|name| path::utf8(name.as_ref()).ok());
        let vetoed = |deny: &&ExecDeny| matches!(deny, ExecDeny::Name(veto) if name.is_some_and(|name| veto.refuses(name)));
        self.0.denies().find(vetoed).map_or(Ok(()), |veto| {
            Err(Withheld::Excluded {
                scope: Box::new(veto.clone()),
                matched_by: MatchedBy::Name,
            })
        })
    }

    /// Every program, by `any`: the unit of the meet.
    pub(super) fn any() -> Self {
        Self::new([ExecAllow::Any], [])
    }

    /// Denotes `t`.
    pub(crate) fn is_top(&self) -> bool {
        self.0.allows().any(|a| *a == ExecAllow::Any) && self.0.denies().next().is_none()
    }
}

impl KernelRules {
    /// This table beside `support`, the files a launch needs beyond the
    /// policy (carriers, the linker), joined as allows.  Support yields to
    /// every exclusion, which the caller has already applied to it.
    pub(crate) fn with_support(self, support: &BTreeSet<RealPath>) -> Self {
        self.join(Self::new(
            support.iter().cloned().map(KernelAllow::File),
            [],
        ))
    }

    /// The files a rule admits.
    #[cfg(unix)]
    pub(crate) fn allowed_files(&self) -> impl Iterator<Item = &RealPath> {
        self.live().filter_map(|scope| match scope {
            KernelAllow::File(real) => Some(real),
            _ => None,
        })
    }

    /// The directories a rule admits.
    #[cfg(target_os = "linux")]
    pub(crate) fn allowed_dirs(&self) -> impl Iterator<Item = RealPath> {
        self.live().filter_map(|scope| match scope {
            KernelAllow::Dir(dir) => Some(dir.position().into_owned()),
            _ => None,
        })
    }
}

/// The exec authority of `stack`.
pub(crate) fn rules(stack: &GrantStack) -> ExecRules {
    (stack.layers()).fold(ExecRules::any(), |met, layer| met.meet(layer.run.clone()))
}

/// The libraries of `stack` that none of its layers holds by a [`Dir`](ExecAllow::Dir).
#[cfg(target_os = "linux")]
pub(crate) fn unsearched(stack: &GrantStack) -> Vec<RealPath> {
    let (mut libraries, mut searched) = (Vec::new(), Vec::new());
    for allow in stack.layers().flat_map(|layer| layer.run.0.allows()) {
        match allow {
            ExecAllow::Library(dir) => libraries.extend(dir.real.real().cloned()),
            ExecAllow::Dir(dir) => searched.push(&dir.real),
            _ => {}
        }
    }
    libraries.retain(|at| !(searched.iter()).any(|dir| dir.contains(path::Subject::Position(at))));
    libraries
}

/// Each of `peers` over each exec meet in `beneath`, with the meet it makes there.
pub(super) fn nest<'a>(beneath: &[ExecRules], peers: &'a [Layer]) -> Vec<(&'a Layer, ExecRules)> {
    (beneath.iter())
        .flat_map(|held| {
            let meet = |layer: &'a Layer| (layer, held.clone().meet(layer.run.clone()));
            peers.iter().map(meet)
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(super) mod tests {
    use super::*;
    use crate::authority::grant::name_rules;
    use crate::authority::grant::value::{Grant, Side, listed};
    use crate::authority::policy::{Evidence, Rewritable};
    use crate::path::utf8;
    use crate::test_helper::{Tree, absolute, decoded, real as walked, trace};
    use std::sync::LazyLock;

    const ALLOW: Evidence = Evidence::ALLOW;
    const DENY: Evidence = Evidence::DENY;
    const BOTH: Evidence = Evidence::BOTH;
    const NEITHER: Evidence = Evidence::NEITHER;

    /// The access to `p`, a `/`-rooted fixture name, walked as it is: an
    /// absent path is its own lexical position.
    fn access(p: &str) -> Trace {
        trace(Tree::nowhere().path(p))
    }

    fn written(p: &str) -> GrantSpelling {
        match p {
            "/" => GrantSpelling::root(),
            _ => GrantSpelling::new(&Tree::nowhere().at(p)),
        }
    }

    fn excluded(p: &str) -> GrantPath<Excluded> {
        GrantPath::<Excluded>::walk(written(p)).unwrap()
    }

    fn file_allowance(p: &str) -> ExecAllow {
        ExecAllow::File {
            file: GrantPath::<Trace>::walk(written(p)).unwrap(),
            found_as: None,
        }
    }

    fn dir_allowance(p: &str) -> ExecAllow {
        ExecAllow::Dir(GrantPath::<Trace>::walk(written(p)).unwrap())
    }

    fn deny(scope: ExecDeny) -> Rule {
        Rule::Deny(Box::new(scope))
    }

    fn allow_file(p: &str) -> Rule {
        Rule::Allow(file_allowance(p))
    }

    fn deny_file(p: &str) -> Rule {
        deny(ExecDeny::File(excluded(p)))
    }

    fn allow_dir(p: &str) -> Rule {
        Rule::Allow(dir_allowance(p))
    }

    fn deny_dir(p: &str) -> Rule {
        deny(ExecDeny::Dir(excluded(p)))
    }

    fn allow_tool(name: &str) -> Rule {
        Rule::Allow(ExecAllow::Tool(name.into()))
    }

    fn veto(name: &str) -> Rule {
        deny(ExecDeny::Name(Veto::of(name)))
    }

    fn any() -> Rule {
        Rule::Allow(ExecAllow::Any)
    }

    fn program(at: &RealPath) -> Subject<'_> {
        Subject::Program(path::Subject::Position(at))
    }

    fn of_file(rules: &ExecRules, p: &str) -> Evidence {
        rules.0.evidence(program(access(p).real()))
    }

    /// The evidence of `layers` met, at each subject: a tool by its name, a
    /// file by its `/`-rooted one.
    fn assert_evidence<const N: usize>(layers: [Vec<Rule>; N], want: &[(&str, Evidence)]) {
        let rules = (layers.into_iter().map(ExecRules::from_iter))
            .reduce(Meet::meet)
            .unwrap();
        for &(subject, want) in want {
            let evidence = if subject.starts_with('/') {
                of_file(&rules, subject)
            } else {
                rules.0.evidence(Subject::Tool(subject))
            };
            assert_eq!(evidence, want, "{subject} under {rules:?}");
        }
    }

    /// Neither an exact file, a deeper directory, every program, nor another
    /// layer reopens an exclusion, whichever spelling it holds by.
    #[test]
    fn an_exclusion_beats_every_allowance() {
        assert_evidence([vec![allow_file("/x/sh"), veto("sh")]], &[("/x/sh", BOTH)]);
        assert_evidence(
            [vec![
                allow_file("/x/tool"),
                deny_dir("/x"),
                allow_dir("/x/sub"),
            ]],
            &[("/x/tool", BOTH), ("/x/sub/tool", BOTH), ("/x/other", DENY)],
        );
        assert_evidence(
            [vec![any(), deny_dir("/x"), veto("rm")]],
            &[("ls", ALLOW), ("/y/t", ALLOW), ("/x/t", BOTH), ("rm", BOTH)],
        );
        assert_evidence(
            [
                vec![allow_dir("/a"), deny_dir("/a/B")],
                vec![allow_dir("/a/b/c"), allow_dir("/a/d")],
            ],
            &[("/a/b/c/x", BOTH), ("/a/d/x", ALLOW)],
        );
        assert_evidence(
            [vec![allow_dir("/x/Tools"), deny_dir("/x/tools/evil")]],
            &[("/x/Tools/evil/t", BOTH), ("/x/Tools/good/t", ALLOW)],
        );
        assert_evidence(
            [vec![allow_file("/x/t"), deny_file("/x/T")]],
            &[("/x/t", BOTH)],
        );
        // A veto holds every spelling of its name, and that name alone.
        assert_evidence(
            [vec![allow_dir("/x"), veto("sh")]],
            &[("/x/SH", BOTH), ("/x/\u{17f}h", BOTH), ("/x/shx", ALLOW)],
        );
    }

    /// A tool has no place on disk, so no directory allows it, and the meet
    /// writes down no key a layer never mentioned as an exclusion.
    #[test]
    fn a_missing_allowance_is_neither() {
        assert_evidence([vec![]], &[("/x/tool", NEITHER), ("ls", NEITHER)]);
        assert_eq!(
            ExecRules::default().0.withheld(Subject::Tool("ls")),
            Some(Withheld::MissingAllowance)
        );
        assert_evidence(
            [vec![allow_tool("ls")]],
            &[("ls", ALLOW), ("/x/ls", NEITHER)],
        );
        assert_evidence(
            [vec![allow_dir("/"), allow_file("/x/ls")]],
            &[("ls", NEITHER)],
        );
        assert_evidence(
            [
                vec![allow_dir("/a/B")],
                vec![allow_dir("/a/B"), allow_dir("/a/b")],
            ],
            &[("/a/B/x", ALLOW), ("/a/b/x", NEITHER)],
        );
        assert_evidence(
            [
                vec![allow_file("/x/T")],
                vec![allow_file("/x/T"), allow_file("/x/t")],
            ],
            &[("/x/T", ALLOW), ("/x/t", NEITHER)],
        );
    }

    /// `` `bundled `` is the set of ral's own tools in either list: a file of a
    /// tool's name, ral's binary among them, is neither allowed nor refused.
    #[test]
    fn bundled_holds_every_tool_and_no_file() {
        let bundled = || Rule::Allow(ExecAllow::Bundled);
        let no_bundled = || deny(ExecDeny::Bundled);
        assert_evidence(
            [vec![bundled()]],
            &[("ls", ALLOW), ("/x/ls", NEITHER), ("/x/ral", NEITHER)],
        );
        assert_evidence(
            [vec![any(), no_bundled()]],
            &[("ls", BOTH), ("/x/ls", ALLOW), ("/x/ral", ALLOW)],
        );
        assert_evidence(
            [vec![bundled(), veto("rm")]],
            &[("ls", ALLOW), ("rm", BOTH), ("/x/rm", DENY)],
        );
        for layers in [
            [vec![no_bundled()], vec![allow_tool("ls")]],
            [vec![allow_tool("ls")], vec![no_bundled()]],
        ] {
            assert_evidence(layers, &[("ls", DENY)]);
        }
        assert_evidence(
            [vec![allow_tool("ls"), no_bundled()], vec![bundled()]],
            &[("ls", BOTH), ("rm", DENY)],
        );
        for layers in [
            [vec![bundled()], vec![allow_tool("ls")]],
            [vec![allow_tool("ls")], vec![bundled()]],
        ] {
            assert_evidence(layers, &[("ls", ALLOW), ("rm", NEITHER)]);
        }
        assert_evidence(
            [vec![bundled()], vec![allow_dir("/")]],
            &[("ls", NEITHER), ("/x/ls", NEITHER)],
        );
    }

    #[test]
    fn an_exclusion_holds_every_spelling_and_an_allow_its_own() {
        let (nfc, nfd) = ("/x/caf\u{e9}", "/x/cafe\u{301}");
        let (exact, folded) = (Some(MatchedBy::Name), Some(MatchedBy::FoldedName));
        for (key, stored, matched) in [
            ("/x/Evil", "/x/Evil", exact),
            ("/x/Evil", "/x/evil", folded),
            ("/x/Evil", "/x/evilx", None),
            (nfc, nfd, folded),
        ] {
            let (file, beneath) = (access(stored), access(&format!("{stored}/t")));
            let (file, beneath) = (program(file.real()), program(beneath.real()));
            assert_eq!(ExecDeny::File(excluded(key)).matches(file), matched);
            assert_eq!(ExecDeny::Dir(excluded(key)).matches(beneath), matched);
            assert_eq!(ExecDeny::File(excluded(key)).matches(beneath), None);
            let own = matched == exact;
            assert_eq!(file_allowance(key).contains(file), own, "{key} {stored}");
            assert_eq!(dir_allowance(key).contains(beneath), own, "{key} {stored}");
        }
    }

    /// A folded name is cited only when no exclusion holds the program as
    /// stored.
    #[test]
    fn a_folded_name_is_cited_only_when_no_exclusion_holds_the_stored_name() {
        let at = access("/x/evil/t");
        for (denies, cited, matched_by) in [
            (&["/x/Evil"][..], "/x/Evil", MatchedBy::FoldedName),
            (&["/x/Evil", "/x", "/y"], "/x", MatchedBy::Name),
            (&["/X", "/x"], "/x", MatchedBy::Name),
        ] {
            let denies = denies.iter().map(|p| deny_dir(p));
            let rules: ExecRules = denies.chain([allow_dir("/")]).collect();
            assert_eq!(
                rules.0.withheld(program(at.real())),
                Some(Withheld::Excluded {
                    scope: Box::new(ExecDeny::Dir(excluded(cited))),
                    matched_by
                })
            );
        }
    }

    /// The rules allowing `name` and those excluding it, searched for in `path`.
    fn named(name: &str, path: &str) -> [ExecRules; 2] {
        let path = &crate::path::SearchPath::of(path, None);
        let allows = name_rules::<Trace>(name, path, cfg!(unix), &Rewritable::default());
        let denies = name_rules::<Excluded>(name, path, cfg!(unix), &Rewritable::default());
        [allows, denies].map(|rules| rules.unwrap().into_iter().collect())
    }

    /// A file found under a bare name keeps the name it was found as, and the
    /// denial of a bare name holds the file found beside the veto on the name.
    #[test]
    fn a_file_found_by_name_is_cited_by_its_path_and_vetoed_by_name() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = format!("/bin/zz-found{}", std::env::consts::EXE_SUFFIX);
        let tree = Tree::lay(tmp.path(), [&exe]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(tree.path(&exe), mode).unwrap();
        }
        let [allows, denies] = named("zz-found", &tree.at("/bin"));
        let [ExecAllow::File { file, found_as }] = allows.0.allows().collect::<Vec<_>>()[..] else {
            panic!("the name finds one file: {allows:?}");
        };
        assert_eq!(file.real.real(), Some(&walked(tree.path(&exe))));
        assert_eq!(found_as.as_deref(), Some("zz-found"));
        let cited: Vec<_> = denies.0.denies().map(ToString::to_string).collect();
        assert_eq!(
            cited,
            [
                "`name 'zz-found'".to_owned(),
                format!("`absolute '{}'", file.written.shown())
            ]
        );
    }

    /// The walk that finds a name is the one kept: a walk of its whole spelling
    /// would run out of links.
    #[cfg(unix)]
    #[test]
    fn a_name_found_past_the_links_of_one_walk_is_held() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().canonicalize().unwrap();
        std::fs::create_dir(real.join("0")).unwrap();
        std::fs::write(real.join("0/real"), "").unwrap();
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(real.join("0/real"), mode).unwrap();
        symlink("real", real.join("0/tool")).unwrap();
        for hop in 1..=40 {
            symlink((hop - 1).to_string(), real.join(hop.to_string())).unwrap();
        }
        let [allows, denies] = named("tool", utf8(&real.join("40")).unwrap());
        assert_eq!(allows.0.allows().count(), 1, "{allows:?}");
        let target = walked(real.join("0/real"));
        assert_eq!(denies.0.evidence(program(&target)), DENY);
    }

    /// A grant has no "here": a name found only on a relative `PATH` entry
    /// makes no file rule and keeps its veto.
    #[test]
    fn a_name_on_a_relative_path_entry_makes_no_file_rule() {
        let veto = ExecRules::new([], [ExecDeny::Name(Veto::of("tool"))]);
        assert_eq!(named("tool", "bin"), [ExecRules::default(), veto]);
    }

    /// A tiny xorshift: deterministic and dependency-free.
    pub(crate) struct Rng(pub(crate) usize);

    impl Rng {
        pub(crate) fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }
    }

    /// Case pairs and an NFC/NFD pair, so the universe holds names one
    /// filesystem keeps apart and another merges.
    const DIRS: [&str; 7] = ["/a", "/a/b", "/a/b/c", "/z", "/A", "/a/B", "/a/b/C"];
    const FILES: [&str; 12] = [
        "/a/x",
        "/a/b/x",
        "/a/b/c/x",
        "/a/b/c/d/x",
        "/z/x",
        "/q/x",
        "/a/b/sh",
        "/a/X",
        "/a/B/x",
        "/a/b/c/X",
        "/a/caf\u{e9}",
        "/a/cafe\u{301}",
    ];
    const PROBES: [&str; 2] = ["/a/b/X", "/A/B/C/x"];
    const TOOLS: [&str; 2] = ["ls", "rm"];
    const NAMES: [&str; 4] = ["x", "sh", "rm", "X"];

    /// The access to every path the universe names.
    pub(crate) fn paths() -> Vec<Trace> {
        (FILES.iter().chain(&DIRS).chain(&PROBES))
            .map(|p| access(p))
            .collect()
    }

    /// What a kernel table judges: each path as a program, by its access and
    /// by its position, and as a directory; everywhere, and every program.
    fn kernel_subjects(paths: &[Trace]) -> impl Iterator<Item = Subject<'_>> {
        (paths.iter())
            .flat_map(|t| {
                let at = path::Subject::Position(t.real());
                [
                    Subject::Program(path::Subject::Access(t)),
                    Subject::Program(at),
                    Subject::Dir(at),
                ]
            })
            .chain([Subject::Dir(path::Subject::Everywhere), Subject::Any])
    }

    pub(crate) fn subjects(paths: &[Trace]) -> impl Iterator<Item = Subject<'_>> {
        (kernel_subjects(paths).chain(TOOLS.map(Subject::Tool))).chain([Subject::Bundled])
    }

    /// The universe's rules, each place's allowance beside its exclusion,
    /// walked once.
    static PLACES: LazyLock<Vec<(ExecAllow, ExecDeny)>> = LazyLock::new(|| {
        let files = FILES.map(|f| (file_allowance(f), ExecDeny::File(excluded(f))));
        let dirs = DIRS.map(|d| (dir_allowance(d), ExecDeny::Dir(excluded(d))));
        files.into_iter().chain(dirs).collect()
    });

    /// A table over the universe, each place present one time in three, as an
    /// allowance, an exclusion or both.
    pub(crate) fn random(rng: &mut Rng) -> ExecRules {
        let mut rules = Vec::new();
        for (allowance, exclusion) in &*PLACES {
            let said = rng.below(9);
            if matches!(said, 0 | 1) {
                rules.push(Rule::Allow(allowance.clone()));
            }
            if matches!(said, 1 | 2) {
                rules.push(deny(exclusion.clone()));
            }
        }
        let tools = TOOLS.map(|t| (3, allow_tool(t)));
        let bundled = [Rule::Allow(ExecAllow::Bundled), deny(ExecDeny::Bundled)];
        let bundled = bundled.map(|rule| (6, rule));
        let vetoes = NAMES.map(|n| (6, veto(n)));
        let everywhere = Rule::Allow(ExecAllow::Dir(GrantPath::everywhere()));
        let wide = [(6, any()), (6, everywhere)];
        for (rarity, rule) in (tools.into_iter()).chain(bundled).chain(vetoes).chain(wide) {
            if rng.below(rarity) == 0 {
                rules.push(rule);
            }
        }
        rules.into_iter().collect()
    }

    /// The kernel's table is the policy joined with its support, as evidence
    /// at every subject, bundled tools aside; what it admits by name is live.
    #[test]
    fn the_kernel_rules_are_the_table_joined_with_its_support() {
        let mut rng = Rng(0x2545_f491_4f6c_dd1d);
        let paths = paths();
        for _ in 0..100 {
            let rules = random(&mut rng);
            let support: BTreeSet<RealPath> = (paths.iter())
                .filter(|_| rng.below(4) == 0)
                .map(|t| t.real().clone())
                .collect();
            let kernel = rules.for_kernel().with_support(&support);
            let supported = support.iter().map(|real| ExecAllow::File {
                file: GrantPath {
                    written: GrantSpelling::new(utf8(real.as_path()).unwrap()),
                    real: Extent {
                        position: Some(real.clone()),
                        passed: vec![],
                    },
                },
                found_as: None,
            });
            let with = rules.clone().join(ExecRules::new(supported, []));
            for s in kernel_subjects(&paths) {
                assert_eq!(
                    kernel.evidence(s),
                    with.0.evidence(s),
                    "rules = {rules:?}\nsupport = {support:?}\nkernel = {kernel:?}"
                );
            }
            #[cfg(unix)]
            for file in kernel.allowed_files() {
                assert!(
                    kernel.evidence(program(file)).permits(),
                    "{file}: {kernel:?}"
                );
            }
        }
    }

    fn exec(allow: Vec<Target>, deny: Vec<Target>) -> Grant {
        Grant {
            allow: Side {
                run: listed(allow),
                ..Side::default()
            },
            deny: Side {
                run: listed(deny),
                ..Side::default()
            },
        }
    }

    /// The rules a grant makes of its keys, each walked.
    fn granting(allow: Vec<Target>, deny: Vec<Target>) -> ExecRules {
        crate::test_helper::layer(exec(allow, deny)).run
    }

    /// An exclusion is frozen where its name was walked, and holds what it
    /// held: a name that was a link holds the link's position and its target; a
    /// name that was a plain directory keeps that position when it later
    /// becomes a link, and the new target is judged on its own.  An allowance
    /// keeps its position as it was walked.
    #[cfg(unix)]
    #[test]
    fn an_exclusion_holds_what_it_was_walked_to_and_an_allowance_its_position() {
        use crate::path::{LeafMode, LexicalPath, walk_lenient};
        let tmp = tempfile::tempdir().unwrap();
        let tree = Tree::lay(tmp.path(), ["/blocked/", "/tools/prog"]);
        let (blocked, tools) = (tree.path("/blocked"), tree.path("/tools"));
        let prog = walked(tools.join("prog"));
        let key = || vec![Target::Dir(absolute(&blocked))];

        let (denied, granted) = (granting(vec![], key()), granting(key(), vec![]));
        std::fs::remove_dir(&blocked).unwrap();
        std::os::unix::fs::symlink(&tools, &blocked).unwrap();
        let name = LexicalPath::absolute(&blocked).unwrap();
        let name = walk_lenient(&name, LeafMode::NoFollow).unwrap();
        let name = Subject::Program(path::Subject::Access(&name));
        assert!(denied.0.evidence(name).negative);
        assert_eq!(denied.0.evidence(program(&prog)), NEITHER);
        assert_eq!(granted.0.evidence(program(&prog)), NEITHER);

        let (denied, granted) = (granting(vec![], key()), granting(key(), vec![]));
        let Some(ExecDeny::Dir(held)) = denied.0.denies().next() else {
            panic!("a directory exclusion: {denied:?}");
        };
        let holds: Vec<_> = (held.real.evidence())
            .map(|hold| hold.trace().real().as_path())
            .collect();
        assert_eq!(holds, [&blocked, &tools]);
        assert_eq!(denied.0.evidence(program(&prog)), DENY);
        assert_eq!(granted.0.evidence(program(&prog)), ALLOW);
    }

    /// `live` reads positions: an allowance stays where its spelling walked
    /// when its object is renamed beneath a later exclusion, which refuses the
    /// object at its new place.
    #[test]
    fn an_allowance_stays_live_where_its_object_was_renamed_under_a_deny() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = Tree::lay(tmp.path(), ["/dir/", "/tool", "/denied/"]);
        let denied = tree.path("/denied");
        for (name, key) in [("dir", Target::Dir as fn(_) -> _), ("tool", Target::File)] {
            let at = tree.path(name);
            let allowed = granting(vec![key(absolute(&at))], vec![]);
            std::fs::rename(&at, denied.join(name)).unwrap();
            let table = allowed.join(granting(vec![], vec![Target::Dir(absolute(&denied))]));
            assert_eq!(table.0.live().count(), 1, "{table:?}");
            let moved = trace(denied.join(name));
            assert_eq!(table.0.evidence(program(moved.real())), DENY, "{name}");
        }
    }

    /// `/tmp/bin` and `/private/tmp/bin` are one directory to the guard but
    /// distinct bytes: the exclusion holds the alias.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_firmlink_alias_is_excluded_with_its_directory() {
        let rules: ExecRules = [allow_dir("/private/tmp/bin"), deny_dir("/tmp/bin")]
            .into_iter()
            .collect();
        assert!(!of_file(&rules, "/tmp/bin/evil").permits());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_alias_directory_does_not_reopen_what_a_deeper_exclusion_holds() {
        let rules: ExecRules = [allow_dir("/private/tmp"), deny_dir("/tmp/a/b")]
            .into_iter()
            .collect();
        assert!(!of_file(&rules, "/tmp/a/b/x").permits());
    }

    /// A file key names a program, never the root or a directory; a name key
    /// a command, never a path.
    #[test]
    fn a_key_naming_no_program_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let root = || vec![Target::File(absolute("/"))];
        let folder = || vec![Target::File(absolute(tmp.path()))];
        for (grant, needles) in [
            (exec(root(), vec![]), ["filesystem root", ""]),
            (exec(vec![], root()), ["excluding the root", ""]),
            (exec(folder(), vec![]), ["is a directory", "`dir `absolute"]),
            (exec(vec![], folder()), ["is a directory", "`dir `absolute"]),
            (
                exec(vec![Target::Name("bin/tool".into())], vec![]),
                ["bare command name", ""],
            ),
        ] {
            let report = decoded(grant).unwrap_err().plain();
            for needle in needles {
                assert!(report.contains(needle), "{needle}: {report}");
            }
        }
    }
}
