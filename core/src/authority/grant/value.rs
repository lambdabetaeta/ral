//! A grant as written: the first-order record a profile states or one host
//! hands another.
//!
//! Where it lands it is frozen ([`Grant::freeze`]); a layer shows itself as
//! one ([`LayerValue`]), which ral's value printer prints.

use super::freeze::{Anchor, Place, Selector};
use crate::authority::policy::{EditorVerb, ExecRules, FsLayer, Gpu, Net, ShellVerb};
use crate::data::FOValue;
use crate::data::datum::{
    Datum, carried, exact_keys, optional_field, payload, record_map, tag, tagged, unknown_tag,
};
use crate::data::print::{PrintParams, pretty_print};
use crate::fact::DecodeFailure;
use crate::record;
use std::collections::BTreeSet;
use std::convert::Infallible;
use std::fmt::Debug;

/// An exec target as a grant writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A bare command name: `` `name git ``.
    Name(String),
    /// One program.
    File(Place),
    /// Every program beneath a directory: `` `dir `absolute /opt/bin ``.
    Dir(Place),
    /// Every program beneath the directories a selector names: `` `dir `path ``.
    Select(Selector),
}

/// `exec: [allow: [...], deny: [...]]`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecTable {
    pub allow: Vec<Target>,
    pub deny: Vec<Target>,
}

/// `fs: [read: [...], write: [...], deny: [...]]`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FsTable {
    pub read: Vec<Place>,
    pub write: Vec<Place>,
    pub deny: Vec<Place>,
}

/// The stage of a grant's two axes that name paths.
pub trait Stage {
    type Exec: Clone + Debug + Eq + Datum;
    type Fs: Clone + Debug + Eq + Datum;
}

/// A grant as written: places and selectors, spellings not yet walked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Written {}

impl Stage for Written {
    type Exec = ExecTable;
    type Fs = FsTable;
}

/// A grant resolved.
///
/// Every spelling was walked where it was frozen, so what it holds are
/// positions and the objects its exclusions name.  Its exec and fs axes
/// ([`ExecRules`], [`FsLayer`]) are built only by resolution or decoding.  It
/// crosses a wire as its traces, unheld, for `rehold` to take hold of again on
/// the receiving host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {}

impl Stage for Resolved {
    type Exec = ExecRules;
    type Fs = FsLayer;
}

/// What a grant says of each axis, `None` where it has no opinion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant<S: Stage = Written> {
    pub exec: Option<S::Exec>,
    pub fs: Option<S::Fs>,
    pub net: Option<Net>,
    pub gpu: Option<Gpu>,
    pub editor: Option<BTreeSet<EditorVerb>>,
    pub shell: Option<BTreeSet<ShellVerb>>,
}
record!(<S: Stage> Grant<S> {
    exec?: "exec",
    fs?: "fs",
    net?: "net",
    gpu?: "gpu",
    editor?: "editor",
    shell?: "shell",
});

impl<S: Stage> Default for Grant<S> {
    fn default() -> Self {
        Self {
            exec: None,
            fs: None,
            net: None,
            gpu: None,
            editor: None,
            shell: None,
        }
    }
}

impl<S: Stage> Grant<S> {
    /// This grant with `exec` and `fs` carried to stage `T`; the other axes
    /// are as they are.
    ///
    /// # Errors
    /// What `exec` or `fs` refuses, `exec` first.
    pub fn try_map<T: Stage, X>(
        &self,
        exec: impl FnOnce(&S::Exec) -> Result<T::Exec, X>,
        fs: impl FnOnce(&S::Fs) -> Result<T::Fs, X>,
    ) -> Result<Grant<T>, X> {
        Ok(Grant {
            exec: self.exec.as_ref().map(exec).transpose()?,
            fs: self.fs.as_ref().map(fs).transpose()?,
            net: self.net,
            gpu: self.gpu,
            editor: self.editor.clone(),
            shell: self.shell.clone(),
        })
    }

    /// [`try_map`](Self::try_map) where neither refuses.
    pub fn map<T: Stage>(
        &self,
        exec: impl FnOnce(&S::Exec) -> T::Exec,
        fs: impl FnOnce(&S::Fs) -> T::Fs,
    ) -> Grant<T> {
        let Ok(grant) = self.try_map(|e| Ok::<_, Infallible>(exec(e)), |f| Ok(fs(f)));
        grant
    }

    /// Every axis pinned to its least: pushed as a layer, it withholds all
    /// positive authority.
    pub fn deny_all() -> Self
    where
        S::Exec: Default,
        S::Fs: Default,
    {
        Self {
            exec: Some(S::Exec::default()),
            fs: Some(S::Fs::default()),
            net: Some(Net::Offline),
            gpu: Some(Gpu::Withheld),
            editor: Some(BTreeSet::new()),
            shell: Some(BTreeSet::new()),
        }
    }
}

/// A layer as data, decode's inverse on the host that decoded it.
///
/// The grant that freezes to it, then, where the layer runs every program,
/// which no grant spells, the fragment that extends that grant to it:
/// `grant.freeze(..) ◁ fragment.fragment(..)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerValue {
    pub grant: Grant,
    pub fragment: Option<Grant>,
}

record!(LayerValue {
    grant: "grant",
    fragment: "fragment",
});

/// As `grant` writes it, or, where no grant spells it, its grant extended by
/// its fragment.
impl std::fmt::Display for LayerValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `grant`'s bracket is the form's: the empty grant is `[]`.
        let grant = match self.grant.clone().encode() {
            FOValue::Map { entries } if entries.is_empty() => "[]".into(),
            grant => printed(&grant),
        };
        write!(f, "grant {grant}")?;
        match &self.fragment {
            None => Ok(()),
            Some(fragment) => write!(f, " extended by {}", printed(&fragment.clone().encode())),
        }
    }
}

/// Whole: a rule elided would predict the wrong denial.
const PRINT: PrintParams = PrintParams {
    max_width: 100,
    max_string: 0,
    max_depth: usize::MAX,
    min_quote_hashes: 0,
    quote_bytes: true,
    max_bytes: usize::MAX,
};

/// A grant value, or a part of one, as ral prints a value.
fn printed(value: &FOValue) -> String {
    pretty_print(value, 0, &PRINT)
}

/// As [`printed`]: `` `dir `absolute '/opt/bin' ``.
impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&printed(&self.clone().encode()))
    }
}

impl Target {
    /// Every tag a target is written with.
    fn tags() -> Vec<String> {
        let places = Anchor::tags();
        std::iter::once("name".to_owned())
            .chain(places)
            .chain(["dir".to_owned()])
            .collect()
    }
}

impl Datum for Target {
    fn encode(self) -> FOValue {
        match self {
            Self::Name(name) => tag("name", Some(name.encode())),
            Self::File(place) => place.encode(),
            Self::Dir(place) => tag("dir", Some(place.encode())),
            Self::Select(selector) => tag("dir", Some(selector.encode())),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let tags = Self::tags();
        let (label, rest) = tagged(v, &tags)?;
        match label {
            "name" => payload(label, rest).map(Self::Name),
            "dir" => decode_dir(carried(label, rest)?).map_err(|why| why.payload(label)),
            _ if Anchor::of_tag(label).is_some() => Place::decode(v).map(Self::File),
            _ => Err(unknown_tag(label, &tags)),
        }
    }
}

/// `dir`'s payload: a place or a selector.
fn decode_dir(v: &FOValue) -> Result<Target, DecodeFailure> {
    let selectors = Selector::names().map(str::to_owned);
    let tags: Vec<_> = Anchor::tags().into_iter().chain(selectors).collect();
    let (label, _) = tagged(v, &tags)?;
    match (Anchor::of_tag(label), label.parse::<Selector>()) {
        (Some(_), _) => Place::decode(v).map(Target::Dir),
        (None, Ok(_)) => Selector::decode(v).map(Target::Select),
        (None, Err(_)) => Err(unknown_tag(label, &tags)),
    }
}

/// A table's lists, an empty one left out, as the decoder reads an omitted
/// list; a table listing nothing is written by its first, `[allow: []]` or
/// `[read: []]`, as `grant` writes the empty table.
fn table<T: Datum, const N: usize>(lists: [(&str, Vec<T>); N]) -> FOValue {
    let first = lists[0].0;
    let mut listed: Vec<_> = (lists.into_iter())
        .filter(|(_, items)| !items.is_empty())
        .map(|(key, items)| (key.to_owned(), items.encode()))
        .collect();
    if listed.is_empty() {
        listed.push((first.to_owned(), Vec::<T>::new().encode()));
    }
    record_map(listed)
}

/// The list at `key`, empty where the table leaves it out.
fn list<T: Datum>(table: &FOValue, key: &str) -> Result<Vec<T>, DecodeFailure> {
    Ok(optional_field(table, key)?.unwrap_or_default())
}

impl Datum for ExecTable {
    fn encode(self) -> FOValue {
        table([("allow", self.allow), ("deny", self.deny)])
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["allow", "deny"])?;
        Ok(Self {
            allow: list(v, "allow")?,
            deny: list(v, "deny")?,
        })
    }
}

impl Datum for FsTable {
    fn encode(self) -> FOValue {
        table([
            ("read", self.read),
            ("write", self.write),
            ("deny", self.deny),
        ])
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["read", "write", "deny"])?;
        Ok(Self {
            read: list(v, "read")?,
            write: list(v, "write")?,
            deny: list(v, "deny")?,
        })
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::grant::freeze::FreezeCtx;
    use crate::authority::grant::toolchains::Toolchain;
    use crate::authority::policy::{EditorVerb, Flag, FsOp, Gpu, Net, ShellVerb};
    use crate::environ::EnvVars;
    use crate::test_helper::Tree;
    use strum::VariantArray;

    /// Every axis a grant writes is read back, and anchored places resolve
    /// against the freezing host's own anchor.
    #[test]
    fn every_axis_written_is_read() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = Tree::lay(tmp.path(), ["/work/", "/bin/tool"]);
        let cwd = crate::path::CwdPath::new(tree.path("/work")).unwrap();
        let ctx = FreezeCtx::at(EnvVars::new(), cwd);
        let tool = Anchor::Absolute.place(tree.at("/bin/tool"));
        let written = Grant {
            exec: Some(ExecTable {
                allow: vec![Target::File(tool), Target::Name("ral-no-such-tool".into())],
                deny: vec![Target::Dir(Anchor::Cwd.place("."))],
            }),
            fs: Some(FsTable {
                read: vec![Anchor::Cwd.place(".")],
                ..FsTable::default()
            }),
            net: Some(Net::Offline),
            gpu: Some(Gpu::Withheld),
            editor: Some([EditorVerb::Read].into()),
            shell: Some(BTreeSet::new()),
        };
        let read = Grant::decode(&written.clone().encode()).unwrap();
        assert_eq!(read, written);
        let layer = read.freeze("test", &ctx).unwrap();
        let exec = layer.exec().expect("an exec axis");
        assert_eq!((exec.0.allows().count(), exec.0.denies().count()), (1, 1));
        let fs = layer.fs().expect("an fs axis");
        assert_eq!(fs.allows(FsOp::Read).count(), 1);
        let stack = crate::test_helper::stack([layer]);
        assert_eq!(stack.net(), Some(Net::Offline));
        assert_eq!(stack.gpu(), Some(Gpu::Withheld));
        assert!(stack.permits(Flag::Editor(EditorVerb::Read)));
        assert!(!stack.permits(Flag::Editor(EditorVerb::Write)));
        assert!(!stack.permits(Flag::Shell(ShellVerb::Chdir)));
    }

    /// Programs, directories and, on Unix, a link, under one root, and an
    /// anchor in it: `cwd`, `home` and `scratch` there, the `PATH` its `bin`.
    struct Host {
        _tmp: tempfile::TempDir,
        tree: Tree,
        ctx: FreezeCtx,
    }

    impl Host {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let exe = std::env::consts::EXE_SUFFIX;
            let programs = ["tool", "other"].map(|name| format!("/bin/{name}{exe}"));
            let dirs = ["/work/src/", "/home/", "/scratch/", "/opt/sub/"];
            let tree = Tree::lay(tmp.path(), programs.iter().map(String::as_str).chain(dirs));
            std::fs::write(tree.path("/work/notes"), "").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                for program in &programs {
                    let mode = std::fs::Permissions::from_mode(0o755);
                    std::fs::set_permissions(tree.path(program), mode).unwrap();
                }
                std::os::unix::fs::symlink(tree.path("/opt"), tree.path("/link")).unwrap();
            }
            let (home, path) = (tree.at("/home"), tree.at("/bin"));
            let env = [("HOME", home.as_str()), ("PATH", path.as_str())];
            let cwd = crate::path::CwdPath::new(tree.path("/work")).unwrap();
            let ctx = FreezeCtx::at(EnvVars::from_pairs(env).unwrap(), cwd)
                .with_scratch(Some(tree.at("/scratch")));
            Self {
                _tmp: tmp,
                tree,
                ctx,
            }
        }

        /// Directories, the root first, which no exclusion names.
        fn dirs(&self) -> Vec<Place> {
            let absolute = |p: &str| Anchor::Absolute.place(self.tree.at(p));
            let mut dirs = vec![
                Anchor::Absolute.place("/"),
                absolute("/opt"),
                absolute("/opt/sub"),
                absolute("/WORK"),
                absolute("/absent/dir"),
                Anchor::Cwd.place("."),
                Anchor::Cwd.place("src"),
                Anchor::Home.place("."),
                Anchor::Scratch.place("."),
            ];
            if cfg!(unix) {
                dirs.push(absolute("/link"));
            }
            dirs
        }

        fn files(&self) -> Vec<Place> {
            let tool = format!("/bin/tool{}", std::env::consts::EXE_SUFFIX);
            vec![
                Anchor::Absolute.place(self.tree.at(&tool)),
                Anchor::Absolute.place(self.tree.at("/work/absent")),
                Anchor::Cwd.place("notes"),
            ]
        }

        fn freeze(&self, grant: &Grant) -> Grant<Resolved> {
            grant
                .freeze("property", &self.ctx)
                .unwrap_or_else(|e| panic!("{grant:?} freezes: {e}"))
        }

        /// `value`, read as a grant and frozen.
        fn decode(&self, value: &FOValue) -> Grant<Resolved> {
            let grant = Grant::decode(value).unwrap_or_else(|e| panic!("{value:?} decodes: {e}"));
            self.freeze(&grant)
        }

        /// What `value` is the value of: its grant, extended by its fragment.
        fn rebuilt(&self, value: &LayerValue) -> Grant<Resolved> {
            let grant = self.freeze(&value.grant);
            match &value.fragment {
                None => grant,
                Some(fragment) => grant.extend(fragment.fragment("property", &self.ctx).unwrap()),
            }
        }

        /// A grant drawn from this host's places, names and selectors, a
        /// name spelled apart from its folded key among them.
        fn grant(&self, rng: &mut fastrand::Rng) -> Grant {
            let some = |rng: &mut fastrand::Rng| rng.usize(..3) != 0;
            let draw = |rng: &mut fastrand::Rng, items: Vec<Place>| -> Vec<Place> {
                items.into_iter().filter(|_| rng.usize(..3) == 0).collect()
            };
            let (dirs, files) = (self.dirs(), self.files());
            let unrooted = || dirs[1..].iter().chain(&files).cloned().collect::<Vec<_>>();
            let targets = |rng: &mut fastrand::Rng, dirs: &[Place]| {
                let names = ["tool", "Tool", "OTHER", "ls", "ral-no-such-tool"];
                let names = names.into_iter().filter(|_| rng.usize(..3) == 0);
                let names: Vec<_> = names.map(|n| Target::Name(n.into())).collect();
                let files = draw(rng, files.clone()).into_iter().map(Target::File);
                let dirs = draw(rng, dirs.to_vec()).into_iter().map(Target::Dir);
                let selectors = [Selector::Path, Selector::Toolchain(Toolchain::System)];
                let selectors = selectors.into_iter().filter(|_| rng.usize(..3) == 0);
                (names.into_iter().chain(files).chain(dirs))
                    .chain(selectors.map(Target::Select))
                    .collect()
            };
            Grant {
                exec: some(rng).then(|| ExecTable {
                    allow: targets(rng, &dirs),
                    deny: targets(rng, &dirs[1..]),
                }),
                fs: some(rng).then(|| FsTable {
                    read: draw(rng, dirs.iter().chain(&files).cloned().collect()),
                    write: draw(rng, dirs.iter().chain(&files).cloned().collect()),
                    deny: draw(rng, unrooted()),
                }),
                net: rng.bool().then_some(Net::Offline),
                gpu: rng.bool().then_some(Gpu::Withheld),
                editor: some(rng).then(|| subset(rng, EditorVerb::VARIANTS)),
                shell: some(rng).then(|| subset(rng, ShellVerb::VARIANTS)),
            }
        }
    }

    fn subset<V: Copy + Ord>(rng: &mut fastrand::Rng, all: &[V]) -> BTreeSet<V> {
        all.iter().copied().filter(|_| rng.bool()).collect()
    }

    /// `grant` with every list its tables leave out written out empty.
    fn explicit(grant: &FOValue) -> FOValue {
        let FOValue::Map { entries } = grant else {
            panic!("a grant is a record: {grant:?}");
        };
        let lists = |axis: &str| match axis {
            "exec" => &["allow", "deny"][..],
            "fs" => &["read", "write", "deny"],
            _ => &[],
        };
        let entries = entries.iter().map(|(axis, value)| match value {
            FOValue::Map { entries: table } => {
                let missing = (lists(axis).iter())
                    .filter(|key| !table.iter().any(|(k, _)| k == *key))
                    .map(|key| {
                        (
                            (*key).to_owned(),
                            FOValue::List {
                                items: Vec::new().into(),
                            },
                        )
                    });
                let table = table.iter().cloned().chain(missing).collect();
                (axis.clone(), FOValue::Map { entries: table })
            }
            value => (axis.clone(), value.clone()),
        });
        FOValue::Map {
            entries: entries.collect(),
        }
    }

    /// `decode(value(l)) == l` for every decoded layer `l`, and for every
    /// extension of one by a decoded fragment: an anchored place is read
    /// back as the absolute spelling it froze to, on the host that froze it.
    /// A list the encoder leaves out decodes as the empty list it stands for.
    #[test]
    fn a_layers_value_decodes_back_to_it() {
        let host = Host::new();
        let mut rng = fastrand::Rng::with_seed(0x6772_616e);
        for _ in 0..200 {
            let (base, extension) = (host.grant(&mut rng), host.grant(&mut rng));
            let layer = host.freeze(&base);
            let omitted = "a list left out is read as an empty one";
            assert_eq!(
                host.decode(&explicit(&base.clone().encode())),
                layer,
                "{omitted}"
            );
            let value = layer.value();
            assert_eq!(value.fragment, None, "a decoded layer is a grant: {base:?}");
            assert_eq!(host.rebuilt(&value), layer, "{base:?}");
            let grant = explicit(&value.grant.encode());
            assert_eq!(host.decode(&grant), layer, "{omitted}");

            let fragment = extension.fragment("property", &host.ctx).unwrap();
            let extended = layer.extend(fragment);
            assert_eq!(
                host.rebuilt(&extended.value()),
                extended,
                "{base:?} extended by {extension:?}"
            );
        }
    }

    /// `decode ∘ encode = id`.
    #[test]
    fn decode_inverts_encode() {
        let host = Host::new();
        let mut rng = fastrand::Rng::with_seed(0x7061_7273);
        for _ in 0..200 {
            let grant = host.grant(&mut rng);
            let decoded = Grant::decode(&grant.clone().encode());
            assert_eq!(decoded.unwrap_or_else(|e| panic!("{grant:?}: {e}")), grant);
        }
    }

    /// Every program has no grant spelling: an extension of an omitted exec
    /// shows as the grant of the rest, extended by the fragment as written.
    #[test]
    fn every_program_shows_as_the_fragment_that_extends_to_it() {
        let host = Host::new();
        let carve = |grant: &Grant| {
            Grant::<Resolved>::root().extend(grant.fragment("carve", &host.ctx).unwrap())
        };
        let tool = format!("/bin/tool{}", std::env::consts::EXE_SUFFIX);
        let tool = Anchor::Absolute.place(crate::path::shown(host.tree.path(&tool)));
        let exec = Grant {
            exec: Some(ExecTable {
                deny: vec![Target::File(tool)],
                ..ExecTable::default()
            }),
            ..Grant::default()
        };
        assert_eq!(
            carve(&exec).value(),
            LayerValue {
                grant: Grant::default(),
                fragment: Some(exec),
            }
        );
        let reads = carve(&Grant {
            fs: Some(FsTable {
                deny: vec![Anchor::Cwd.place("notes")],
                ..FsTable::default()
            }),
            ..Grant::default()
        });
        assert_eq!(
            reads.value().fragment,
            None,
            "everywhere less a path is spelled"
        );
        assert_eq!(host.rebuilt(&reads.value()), reads);
    }
}
