//! The written shape of a grant: the same subjects under `allow` and `deny`.

use super::freeze::{PathBase, Selector, WrittenPath};
use crate::authority::policy::{EditorVerb, ShellVerb};
use crate::data::FOValue;
use crate::data::datum::{
    Datum, bare, carried, exact_keys, optional_field, payload, record_map, tag, tagged,
    unknown_tag, untag,
};
use crate::data::print::{PrintParams, pretty_print};
use crate::environ::VarName;
use crate::fact::DecodeFailure;
use std::collections::BTreeSet;

/// A `run` target as a grant writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A bare command name: `` `name git ``.
    Name(String),
    /// Every tool ral bundles, and no host file: `` `bundled ``.
    Bundled,
    /// One program.
    File(WrittenPath),
    /// Every program beneath a directory: `` `dir `absolute /opt/bin ``.
    Dir(WrittenPath),
    /// Every program beneath the directories a selector names: `` `dir `path ``.
    Select(Selector),
}

/// An entry of a grant's list: `` `any ``, which holds the whole subject and
/// names no place, or one `T`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item<T> {
    Any,
    One(T),
}

/// `items` as a grant lists them.
pub fn listed<T>(items: impl IntoIterator<Item = T>) -> Option<Vec<Item<T>>> {
    Some(items.into_iter().map(Item::One).collect())
}

/// `keys` as a grant lists them, each once and in order, `None` as `any`.
pub(crate) fn items<K: Ord, T: From<K>>(keys: impl Iterator<Item = Option<K>>) -> Vec<Item<T>> {
    let keys: BTreeSet<_> = keys.collect();
    let item = |key: Option<K>| key.map_or(Item::Any, |key| Item::One(key.into()));
    keys.into_iter().map(item).collect()
}

/// `list` as a side of a grant says it: left out where it is `silence`.
pub(crate) fn said<T: PartialEq>(list: Vec<T>, silence: &[T]) -> Option<Vec<T>> {
    (list != silence).then_some(list)
}

/// One server of the network, which `allow` alone lists.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Datum)]
pub enum Server {
    /// An MCP server's address, compared as text: `` `mcp 'https://…' ``.
    Mcp(String),
}

/// The one word of a subject that has no parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Datum)]
pub enum AnyWord {
    Any,
}

/// One side of a grant.  A key left out says nothing of its subject; `read` and
/// `write` are one subject, the files.
#[derive(Debug, Clone, Default, PartialEq, Eq, Datum)]
pub struct Side {
    #[datum(optional)]
    pub read: Option<Vec<Item<WrittenPath>>>,
    #[datum(optional)]
    pub write: Option<Vec<Item<WrittenPath>>>,
    #[datum(optional)]
    pub run: Option<Vec<Item<Target>>>,
    #[datum(optional)]
    pub net: Option<Vec<Item<Server>>>,
    /// Variables of the host; `any` is what silence means, and [`Grant::decode`] refuses it.
    #[datum(optional)]
    pub env: Option<Vec<Item<VarName>>>,
    #[datum(optional)]
    pub gpu: Option<Vec<AnyWord>>,
    #[datum(optional)]
    pub editor: Option<Vec<Item<EditorVerb>>>,
    #[datum(optional)]
    pub shell: Option<Vec<Item<ShellVerb>>>,
}

/// A grant as written, with unresolved paths and selectors: `allow` is
/// complete about each subject that it names, `deny` only takes away.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grant {
    pub allow: Side,
    pub deny: Side,
}

impl Grant {
    /// This grant with `any` for each subject that `allow` does not name: all
    /// that tells a grant from an extension.
    pub(crate) fn filled(&self) -> Self {
        fn any<T>() -> Vec<Item<T>> {
            vec![Item::Any]
        }
        let mut grant = self.clone();
        let allow = &mut grant.allow;
        if allow.read.is_none() {
            allow.write.get_or_insert_with(any);
        }
        allow.run.get_or_insert_with(any);
        allow.net.get_or_insert_with(any);
        allow.env.get_or_insert_with(any);
        allow.gpu.get_or_insert_with(|| vec![AnyWord::Any]);
        allow.editor.get_or_insert_with(any);
        allow.shell.get_or_insert_with(any);
        grant
    }

    /// The subjects that [`Self::filled`] fills in, `allow` being silent about them.
    pub fn unsaid(&self) -> Vec<String> {
        let said = self.allow.clone().encode();
        let FOValue::Map { entries } = self.filled().allow.encode() else {
            unreachable!("a side encodes to a record")
        };
        let subjects = entries.into_iter().map(|(subject, _)| subject);
        (subjects.filter(|subject| said.field(subject).is_none())).collect()
    }
}

/// A side that says nothing is left out.
impl Datum for Grant {
    fn encode(self) -> FOValue {
        let said = [("allow", self.allow), ("deny", self.deny)].into_iter();
        let said = said.filter(|(_, side)| *side != Side::default());
        record_map(
            said.map(|(key, side)| (key.into(), side.encode()))
                .collect(),
        )
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        exact_keys(v, &["allow", "deny"])?;
        let side = |key| optional_field(v, key).map(Option::unwrap_or_default);
        let (allow, deny): (Side, Side) = (side("allow")?, side("deny")?);
        // A program would reach a denied server all the same.
        let mut net = deny.net.iter().flatten();
        if let Some(at) = net.position(|item| matches!(item, Item::One(_))) {
            let refused = unknown_tag("mcp", &["any"]).index(at.into());
            return Err(refused.field("net").field("deny"));
        }
        // A variable may be a secret, so each is named.
        for (key, side) in [("allow", &allow), ("deny", &deny)] {
            let mut env = side.env.iter().flatten();
            if let Some(at) = env.position(|item| matches!(item, Item::Any)) {
                VarName::<String>::decode(&AnyWord::Any.encode())
                    .map_err(|why| why.index(at.into()).field("env").field(key))?;
            }
        }
        Ok(Self { allow, deny })
    }
}

impl std::fmt::Display for Grant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `grant`'s bracket is the form's: the empty grant is `[]`.
        let grant = match self.clone().encode() {
            FOValue::Map { entries } if entries.is_empty() => "[]".into(),
            grant => printed(&grant),
        };
        write!(f, "grant {grant}")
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
    pretty_print(value, &PRINT)
}

/// As [`printed`]: `` `mcp 'https://…' ``.
impl std::fmt::Display for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&printed(&self.clone().encode()))
    }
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
        ["name".to_owned(), "bundled".to_owned()]
            .into_iter()
            .chain(PathBase::tags())
            .chain(["dir".to_owned()])
            .collect()
    }
}

impl Datum for Target {
    fn encode(self) -> FOValue {
        match self {
            Self::Name(name) => tag("name", Some(name.encode())),
            Self::Bundled => tag("bundled", None),
            Self::File(path) => path.encode(),
            Self::Dir(path) => tag("dir", Some(path.encode())),
            Self::Select(selector) => tag("dir", Some(selector.encode())),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        let tags = Self::tags();
        let (label, rest) = tagged(v, &tags)?;
        match label {
            "name" => payload(label, rest).map(Self::Name),
            "bundled" => bare(label, rest).map(|()| Self::Bundled),
            "dir" => decode_dir(carried(label, rest)?).map_err(|why| why.payload(label)),
            _ if PathBase::of_tag(label).is_some() => WrittenPath::decode(v).map(Self::File),
            _ => Err(unknown_tag(label, &tags)),
        }
    }
}

fn decode_dir(v: &FOValue) -> Result<Target, DecodeFailure> {
    let selectors = Selector::names().map(str::to_owned);
    let tags: Vec<_> = PathBase::tags().into_iter().chain(selectors).collect();
    let (label, _) = tagged(v, &tags)?;
    match (PathBase::of_tag(label), label.parse::<Selector>()) {
        (Some(_), _) => WrittenPath::decode(v).map(Target::Dir),
        (None, Ok(_)) => Selector::decode(v).map(Target::Select),
        (None, Err(_)) => Err(unknown_tag(label, &tags)),
    }
}

impl<T: Datum> Datum for Item<T> {
    fn encode(self) -> FOValue {
        match self {
            Self::Any => AnyWord::Any.encode(),
            Self::One(one) => one.encode(),
        }
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        match untag(v) {
            Some(("any", _)) => AnyWord::decode(v).map(|AnyWord::Any| Self::Any),
            _ => T::decode(v).map(Self::One).map_err(|why| why.or_tag("any")),
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::grant::freeze::GrantResolver;
    use crate::authority::grant::toolchains::Toolchain;
    use crate::authority::policy::{EditorVerb, Layer, ShellVerb};
    use crate::environ::EnvVars;
    use crate::fact::{DecodeCause, GrantFailure, InvalidCause, Reason};
    use crate::test_helper::{Tree, absolute};
    use strum::VariantArray;

    struct Host {
        _tmp: tempfile::TempDir,
        tree: Tree,
        resolver: GrantResolver,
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
            let resolver = GrantResolver::at(EnvVars::from_pairs(env).unwrap(), cwd)
                .with_scratch(Some(tree.at("/scratch")));
            Self {
                _tmp: tmp,
                tree,
                resolver,
            }
        }

        /// The root is first so exclusions can skip it.
        fn dirs(&self) -> Vec<WrittenPath> {
            let at = |p: &str| absolute(self.tree.path(p));
            let mut dirs = vec![
                absolute("/"),
                at("/opt"),
                at("/opt/sub"),
                at("/WORK"),
                at("/absent/dir"),
                PathBase::Cwd.path("."),
                PathBase::Cwd.path("src"),
                PathBase::Home.path("."),
                PathBase::Scratch.path("."),
            ];
            if cfg!(unix) {
                dirs.push(at("/link"));
            }
            dirs
        }

        fn files(&self) -> Vec<WrittenPath> {
            let tool = format!("/bin/tool{}", std::env::consts::EXE_SUFFIX);
            vec![
                absolute(self.tree.path(&tool)),
                absolute(self.tree.path("/work/absent")),
                PathBase::Cwd.path("notes"),
            ]
        }

        fn resolve(&self, grant: &Grant) -> Layer {
            grant
                .resolve("property", &self.resolver)
                .unwrap_or_else(|e| panic!("resolving {grant:?}: {e}"))
        }

        #[cfg(windows)]
        fn decode(&self, value: &FOValue) -> Layer {
            let grant = Grant::decode(value).unwrap_or_else(|e| panic!("{value:?} decodes: {e}"));
            self.resolve(&grant)
        }

        /// Every subject of either side absent, empty or drawn.  `any` is
        /// left out of a denial of places or programs, which refuses it.
        fn grant(&self, rng: &mut fastrand::Rng) -> Grant {
            let (dirs, files) = (self.dirs(), self.files());
            let places: Vec<_> = dirs.iter().chain(&files).cloned().collect();
            let targets = |dirs: &[WrittenPath]| {
                let names = ["tool", "Tool", "OTHER", "ls", "ral-no-such-tool"];
                let names = names.into_iter().map(|n| Target::Name(n.into()));
                let selectors = [Selector::Path, Selector::Toolchain(Toolchain::System)];
                (names.chain([Target::Bundled]))
                    .chain(files.iter().cloned().map(Target::File))
                    .chain(dirs.iter().cloned().map(Target::Dir))
                    .chain(selectors.map(Target::Select))
                    .collect::<Vec<_>>()
            };
            let servers = ["https://a", "https://b"].map(|a| Server::Mcp(a.into()));
            let side = |rng: &mut fastrand::Rng, any: bool| {
                // The root is first, so a denial skips it.
                let skip = usize::from(!any);
                Side {
                    read: drawn(rng, &places[skip..], any),
                    write: drawn(rng, &places[skip..], any),
                    run: drawn(rng, &targets(&dirs[skip..]), any),
                    // A denial names no server.
                    net: drawn(rng, if any { &servers } else { &[] }, true),
                    // No common name, which a denial may not hold.
                    env: drawn(rng, &["A".into(), "B".into()], false),
                    gpu: whole(rng),
                    editor: drawn(rng, EditorVerb::VARIANTS, true),
                    shell: drawn(rng, ShellVerb::VARIANTS, true),
                }
            };
            Grant {
                allow: side(rng, true),
                deny: side(rng, false),
            }
        }
    }

    fn drawn<T: Clone>(rng: &mut fastrand::Rng, all: &[T], any: bool) -> Option<Vec<Item<T>>> {
        (rng.usize(..3) != 0).then(|| {
            let some = all.iter().filter(|_| rng.usize(..4) == 0).cloned();
            let mut list: Vec<_> = some.map(Item::One).collect();
            if any && rng.usize(..6) == 0 {
                list.push(Item::Any);
            }
            list
        })
    }

    fn whole(rng: &mut fastrand::Rng) -> Option<Vec<AnyWord>> {
        [None, Some(vec![]), Some(vec![AnyWord::Any])][rng.usize(..3)].clone()
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_and_plain_paths_resolve_back_from_their_written_values() {
        let host = Host::new();
        let path = std::fs::canonicalize(host.tree.path("/work/notes")).unwrap();
        let plain = absolute(dunce::simplified(&path));
        let verbatim = absolute(path);
        assert_ne!(
            plain, verbatim,
            "the fixture needs a droppable verbatim head"
        );
        let slashed = PathBase::Absolute.path(plain.payload.replace('\\', "/"));

        for (path, expected) in [(verbatim.clone(), verbatim), (plain, slashed)] {
            let layer = host.resolve(&Grant {
                deny: Side {
                    read: listed([path]),
                    ..Side::default()
                },
                ..Grant::default()
            });
            let grant = layer.written();
            assert_eq!(grant.deny.read, listed([expected]));
            assert_eq!(host.decode(&grant.encode()), layer);
        }
    }

    /// `decode ∘ encode = id` on grants as written, and a layer, extended or
    /// not, is written as a grant that resolves back to it.
    #[test]
    fn a_layer_resolves_back_from_its_written_form() {
        let host = Host::new();
        let mut rng = fastrand::Rng::with_seed(0x6772_616e);
        for _ in 0..100 {
            let (base, extension) = (host.grant(&mut rng), host.grant(&mut rng));
            assert_eq!(Grant::decode(&base.clone().encode()).as_ref(), Ok(&base));
            let layer = host.resolve(&base);
            assert_eq!(host.resolve(&layer.written()), layer, "{base:?}");

            let extended = base
                .resolve_extended("test", [("test", &extension)], &host.resolver)
                .unwrap_or_else(|e| panic!("{base:?} extended by {extension:?}: {e}"));
            assert_eq!(
                host.resolve(&extended.written()),
                extended,
                "{base:?} extended by {extension:?}"
            );
        }
    }

    #[test]
    fn a_denial_names_no_server() {
        let mut grant = Grant::default();
        grant.deny.net = listed([Server::Mcp("https://a".into())]);
        let why = Grant::decode(&grant.encode()).unwrap_err();
        assert!(
            matches!(*why.cause, DecodeCause::UnknownTag { .. }),
            "{why:?}"
        );
    }

    #[test]
    fn a_variable_is_listed_by_its_name_alone() {
        let any = Side {
            env: Some(vec![Item::Any]),
            ..Side::default()
        };
        for (allow, deny) in [(any.clone(), Side::default()), (Side::default(), any)] {
            let grant = Grant { allow, deny };
            let why = Grant::decode(&grant.encode()).unwrap_err();
            assert!(matches!(*why.cause, DecodeCause::Shape { .. }), "{why:?}");
        }
    }

    #[test]
    fn a_denied_variable_restricts_and_a_common_one_cannot_be_denied() {
        let host = Host::new();
        let deny = |name: &str| Grant {
            deny: Side {
                env: listed([name.into()]),
                ..Side::default()
            },
            ..Grant::default()
        };
        assert!(host.resolve(&deny("X")).is_restrictive());
        let refused = deny("HOME").resolve("test", &host.resolver).unwrap_err();
        let cause = InvalidCause::Grant(GrantFailure::CommonDenied("HOME".into()));
        assert!(
            matches!(&refused.reason, Reason::Invalid(f) if f.detail.cause == cause),
            "{refused}"
        );
    }

    #[test]
    fn read_left_out_beside_write_is_not_any() {
        let host = Host::new();
        assert_eq!(host.resolve(&Grant::default()), Layer::root());
        let writing = Grant {
            allow: Side {
                write: listed([PathBase::Cwd.path("src")]),
                ..Side::default()
            },
            ..Grant::default()
        };
        let mut reading_all = writing.clone();
        reading_all.allow.read = Some(vec![Item::Any]);
        assert_ne!(host.resolve(&writing), host.resolve(&reading_all));
    }

    /// Every program, or every file, less one is a plain grant.
    #[test]
    fn a_denial_alone_is_written_as_a_plain_grant() {
        let host = Host::new();
        let run = Side {
            run: listed([Target::File(host.files()[0].clone())]),
            ..Side::default()
        };
        let read = Side {
            read: listed([PathBase::Cwd.path("notes")]),
            ..Side::default()
        };
        for deny in [run, read] {
            let layer = host.resolve(&Grant {
                deny,
                ..Grant::default()
            });
            let written = layer.written();
            assert_eq!(written.allow, Side::default(), "{written:?}");
            assert_eq!(host.resolve(&written), layer);
        }
    }
}
