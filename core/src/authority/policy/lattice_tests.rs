//! Capability lattice tests: decoding, activation, the laws, and encoding.

use super::exec::tests::Rng;
use super::exec::{ExecRules, Subject};
#[cfg(unix)]
use super::fs::FsAllow;
use super::fs::region;
use super::*;
use crate::authority::grant::freeze::{GrantResolver, WrittenPath};
use crate::authority::grant::value::{AnyWord, Grant, Item, Server, Side, Target, listed};
use crate::environ::EnvVars;
use crate::error::Error;
use crate::path::{self, Excluded, GrantSpelling, Trace};
use crate::shell::grant::decode_capability_map;
use crate::shell::runtime::Value;
use crate::test_helper::{self, Tree, absolute, layer, trace};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use strum::VariantArray;

fn map(entries: Vec<(&str, Value)>) -> Value {
    Value::map(entries.into_iter().map(|(k, v)| (k.to_string(), v)))
}

fn tagged(label: &str, payload: &str) -> Value {
    Value::variant(label, Some(Value::string(payload)))
}

/// `p`, `/`-rooted, as an absolute path on this host that nothing occupies.
fn at(p: &str) -> PathBuf {
    Tree::nowhere().path(p)
}

fn name(s: &str) -> Target {
    Target::Name(s.into())
}

fn exec_of(allow: Vec<Target>, deny: Vec<Target>) -> Grant {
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

/// A grant of files: `read` and `write` allowed, `deny` excluded from both.
fn files(read: Vec<WrittenPath>, write: Vec<WrittenPath>, deny: Vec<WrittenPath>) -> Grant {
    Grant {
        allow: Side {
            read: listed(read),
            write: listed(write),
            ..Side::default()
        },
        deny: Side {
            read: listed(deny),
            ..Side::default()
        },
    }
}

/// `grant`, its programs `any` beside what it lists.
fn with_every(mut grant: Grant) -> Grant {
    grant.allow.run.get_or_insert_default().push(Item::Any);
    grant
}

fn shell_of(verbs: &[ShellVerb]) -> Grant {
    Grant {
        allow: Side {
            shell: listed(verbs.iter().copied()),
            ..Side::default()
        },
        ..Grant::default()
    }
}

/// The host file at `real`, which exists and is also its launch path.
fn file(real: impl AsRef<Path>) -> Program {
    let path = real.as_ref().to_path_buf();
    Program::File {
        located: Box::new(test_helper::located(&path)),
        arg0: path,
    }
}

fn every_flag() -> Vec<Flag> {
    (EditorVerb::VARIANTS.iter().copied().map(Flag::Editor))
        .chain(ShellVerb::VARIANTS.iter().copied().map(Flag::Shell))
        .collect()
}

fn test_ctx(home: &str) -> GrantResolver {
    let cwd = crate::path::CwdPath::new(Tree::nowhere().root().to_path_buf());
    GrantResolver::at(EnvVars::from_pairs([("HOME", home)]).unwrap(), cwd.unwrap())
}

fn decode(entries: Vec<(&str, Value)>) -> Result<Layer, Error> {
    decode_capability_map(&map(entries), "test", &test_ctx("/h"))
}

// ── Decoding ──────────────────────────────────────────────────────────────

#[test]
fn a_grant_value_refuses_what_a_grant_cannot_say() {
    let fs_read = |tag, payload| {
        let read = Value::list(vec![tagged(tag, payload)]);
        ("allow", map(vec![("read", read)]))
    };
    let number = || Value::list(vec![Value::int(5)]);
    for (entry, needles) in [
        (("detach", Value::bool(false)), &["detach"][..]),
        (
            ("allow", map(vec![("every", Value::bool(true))])),
            &["every"],
        ),
        (
            fs_read("xdg-cofnig", "."),
            &["xdg-cofnig", "did you mean \"xdg-config\"?"],
        ),
        (fs_read("absolute", "proj"), &["proj", "`` `cwd proj ``"]),
        (fs_read("absolute", "./a"), &["./a"]),
        (fs_read("absolute", "../b"), &["../b"]),
        (
            ("allow", map(vec![("editor", number())])),
            &["expected one of the tags"],
        ),
        (
            ("allow", map(vec![("shell", number())])),
            &["expected one of the tags"],
        ),
    ] {
        let report = decode(vec![entry]).unwrap_err().plain();
        for needle in needles {
            assert!(report.contains(needle), "{needle}: {report}");
        }
    }
}

// Unix-only: the synthetic home `/h` is absolute only there.
#[cfg(unix)]
#[test]
fn decode_rewrites_places_to_concrete_paths() {
    let overrides = [
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
        "XDG_BIN_HOME",
    ];
    let bin = Value::variant("dir", Some(tagged("xdg-bin", ".")));
    let reads = [
        ("absolute", "/etc"),
        ("xdg-cache", "."),
        ("xdg-config", "."),
        ("xdg-data", "agda"),
        ("xdg-state", "."),
        ("home", "notes"),
    ]
    .map(|(tag, payload)| tagged(tag, payload));
    let layer = crate::host::test_support::with_vars_cleared(&overrides, || {
        let allow = map(vec![
            ("run", Value::list(vec![bin])),
            ("read", Value::list(reads.into())),
        ]);
        decode(vec![("allow", allow)])
    })
    .unwrap();
    let bin_dir = Target::Dir(absolute("/h/.local/bin"));
    assert_eq!(layer.written().allow.run, listed([bin_dir]));
    let reads: Vec<_> = (layer.files.allows(FsOp::Read))
        .filter_map(FsAllow::stated)
        .map(|prefix| prefix.written.as_str())
        .collect();
    assert_eq!(
        reads,
        [
            "/etc",
            "/h/.cache",
            "/h/.config",
            "/h/.local/share/agda",
            "/h/.local/state",
            "/h/notes"
        ]
    );
}

/// A `cwd` place and its absolute spelling are one exec key.
#[test]
fn two_spellings_of_one_place_are_one_exec_key() {
    let absolute = Tree::nowhere().at("/tools/x");
    let keys = [tagged("cwd", "tools/x"), tagged("absolute", &absolute)];
    let run = map(vec![("run", Value::list(keys.into()))]);
    let layer = decode(vec![("allow", run)]).unwrap();
    assert_eq!(layer.run.0.allows().count(), 1, "{layer:?}");
}

// ── Activation ────────────────────────────────────────────────────────────

/// Activation reads denotations: a layer whose every subject denotes `t`
/// restricts nothing.
#[test]
fn a_layer_restricts_unless_every_axis_denotes_top() {
    let root = || Layer::root();
    let extending = |grant: Grant| {
        let extension = grant.resolve_extension("test", &test_ctx("/h"));
        root().extend(extension.unwrap())
    };
    let writes_root = |deny| files(vec![], vec![absolute("/")], deny);
    let bad = || Target::Dir(absolute(at("/bad")));
    let mut verbs = shell_of(ShellVerb::VARIANTS);
    verbs.allow.editor = listed(EditorVerb::VARIANTS.iter().copied());
    for neutral in [
        root(),
        layer(verbs),
        layer(writes_root(vec![])),
        layer(with_every(exec_of(vec![name("git")], vec![]))),
        extending(exec_of(vec![name("git")], vec![])),
        extending(files(vec![absolute(at("/work"))], vec![], vec![])),
    ] {
        assert!(!neutral.is_restrictive(), "{neutral:?}");
        let stack = test_helper::stack([neutral]);
        assert!(!stack.is_restrictive());
        assert!(every_flag().into_iter().all(|flag| stack.permits(flag)));
    }
    for restrictive in [
        layer(shell_of(&[ShellVerb::Chdir])),
        layer(writes_root(vec![absolute(at("/bad"))])),
        layer(exec_of(vec![], vec![])),
        layer(with_every(exec_of(vec![], vec![bad()]))),
        extending(exec_of(vec![], vec![bad()])),
        layer(Grant {
            deny: Side {
                net: Some(vec![Item::Any]),
                ..Side::default()
            },
            ..Grant::default()
        }),
        layer(Grant {
            deny: Side {
                gpu: Some(vec![AnyWord::Any]),
                ..Side::default()
            },
            ..Grant::default()
        }),
    ] {
        assert!(restrictive.is_restrictive(), "{restrictive:?}");
        assert!(test_helper::stack([restrictive]).is_restrictive());
    }
}

#[test]
fn the_default_layer_withholds_every_verb() {
    let nothing = Layer::default();
    assert_eq!(nothing.run, ExecRules::default());
    assert_eq!(nothing.files, FsLayer::default());
    let stack = test_helper::stack([nothing]);
    for flag in every_flag() {
        let key = flag.key();
        assert!(!stack.permits(flag), "{key}");
    }
    assert!(stack.offline());
    assert!(stack.gpu_withheld());
}

/// Absence is not denial: only a verb set that omits `detach` withholds it,
/// and no inner frame gives it back.
#[test]
fn detach_is_permitted_until_some_layer_withholds_it() {
    let mut stack = GrantStack::root();
    for (grant, permitted) in [
        (files(vec![], vec![], vec![]), true),
        (shell_of(&[ShellVerb::Chdir]), false),
        (shell_of(ShellVerb::VARIANTS), false),
    ] {
        stack.push(layer(grant));
        assert_eq!(stack.permits(Flag::Shell(ShellVerb::Detach)), permitted);
    }
}

/// A write allowance through a symlink to `/` is universal: top is decided by
/// where the spelling walks to.
#[cfg(unix)]
#[test]
fn a_root_reached_through_a_symlink_denotes_top() {
    let tmp = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink("/", tmp.path().join("root-alias")).unwrap();
    std::fs::create_dir(tmp.path().join("work")).unwrap();
    for (dir, top) in [("root-alias", true), ("work", false)] {
        let written = vec![absolute(tmp.path().join(dir))];
        let writing = layer(files(vec![], written, vec![]));
        assert_eq!(test_helper::stack([writing]).fs_is_top(), top, "{dir}");
    }
}

// ── Laws ──────────────────────────────────────────────────────────────────

const FOUR: [Evidence; 4] = [
    Evidence::NEITHER,
    Evidence::ALLOW,
    Evidence::DENY,
    Evidence::BOTH,
];

/// The scalar laws, exhaustively: identities, associativity, commutativity,
/// idempotence, the persistence of the negative bit, and `↓` preserving `∧`.
#[test]
fn evidence_is_a_bilattice_in_the_fragment_ral_uses() {
    assert_eq!(FOUR.map(Evidence::permits), [false, true, false, false]);
    for a in FOUR {
        assert_eq!(a.join(Evidence::NEITHER), a);
        assert_eq!(a.meet(Evidence::ALLOW), a);
        for op in [Evidence::join, Evidence::meet] {
            assert_eq!(op(a, a), a);
            for b in FOUR {
                assert_eq!(op(a, b), op(b, a));
                assert_eq!(op(a, b).negative, a.negative || b.negative);
                for c in FOUR {
                    assert_eq!(op(op(a, b), c), op(a, op(b, c)));
                }
            }
        }
        for b in FOUR {
            assert_eq!(a.meet(b).permits(), a.permits() && b.permits());
        }
    }
}

/// How many random policies each law is tried on.
const ROUNDS: usize = 100;

/// The random policies' universe, laid on disk: the directories they name and
/// the files they judge, one of each object the volume holds.  A volume that
/// folds case holds `z` and `Z` as one, and the laws run over that one.
struct Universe {
    _tmp: tempfile::TempDir,
    dirs: Vec<String>,
    files: Vec<(String, Trace)>,
    /// Finds `ls` and `cat` in a folder of its own: the host's `PATH` takes milliseconds to list.
    resolver: GrantResolver,
}

impl Universe {
    fn lay() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = ["/a/", "/a/b/", "/z/", "/Z/"];
        let files = ["/a/x", "/a/b/x", "/a/b/c/x", "/z/x", "/q/x", "/Z/x"];
        let programs = ["ls", "cat"].map(|n| format!("/bin/{n}{}", std::env::consts::EXE_SUFFIX));
        let laid = dirs.into_iter().chain(files);
        let tree = Tree::lay(tmp.path(), laid.chain(programs.iter().map(String::as_str)));
        #[cfg(unix)]
        for program in &programs {
            let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
            std::fs::set_permissions(tree.path(program), mode).unwrap();
        }
        let env = EnvVars::from_pairs([("PATH", &*tree.at("/bin"))]).unwrap();
        let objects = |spelled: &[&str]| {
            let mut seen = BTreeSet::new();
            (spelled.iter())
                .map(|name| (tree.at(name), trace(tree.path(name))))
                .filter(|(_, access)| seen.insert(access.leaf_id()))
                .collect::<Vec<_>>()
        };
        Self {
            dirs: objects(&dirs).into_iter().map(|(dir, _)| dir).collect(),
            files: objects(&files),
            resolver: GrantResolver::at(env, test_helper::process_cwd()),
            _tmp: tmp,
        }
    }

    /// Keys drawn as allowed, excluded, or both; allowed twice as often.
    fn programs(&self, rng: &mut Rng) -> Option<[Vec<Target>; 2]> {
        let dirs = self.dirs.iter().map(|d| (3, Target::Dir(absolute(d))));
        let files = (self.files.iter()).map(|(f, _)| (4, Target::File(absolute(f))));
        let names = ["x", "ls", "cat"].map(|n| (3, name(n)));
        let [mut allow, mut deny] = [Vec::new(), Vec::new()];
        for (rarity, key) in dirs.chain(files).chain(names) {
            if one_in(rng, rarity) {
                let said = rng.below(4);
                if said != 0 {
                    allow.push(key.clone());
                }
                if said < 2 {
                    deny.push(key);
                }
            }
        }
        (!one_in(rng, 3)).then_some([allow, deny])
    }

    fn places(&self, rng: &mut Rng) -> Option<Grant> {
        let mut pick = |rarity| {
            let dirs = self.dirs.iter().filter(|_| one_in(rng, rarity));
            dirs.map(absolute).collect::<Vec<_>>()
        };
        let grant = files(pick(3), pick(3), pick(5));
        (!one_in(rng, 3)).then_some(grant)
    }

    fn written(&self, rng: &mut Rng) -> Grant {
        let programs = self.programs(rng);
        let mut grant = self.places(rng).map_or_else(Grant::default, |mut grant| {
            let names = self.dirs.iter().chain(self.files.iter().map(|(f, _)| f));
            grant.deny.write = listed(names.filter(|_| one_in(rng, 6)).map(absolute));
            grant
        });
        if let Some([allow, deny]) = programs {
            grant.allow.run = listed(allow);
            grant.deny.run = listed(deny);
        }
        grant
    }

    /// Some directories and files denied for writing alone.
    fn writes_denied(&self, rng: &mut Rng) -> Extension {
        let names = self.dirs.iter().chain(self.files.iter().map(|(f, _)| f));
        let picked: Vec<_> = names
            .filter(|_| one_in(rng, 6))
            .map(PathBuf::from)
            .collect();
        test_helper::writes_denied(&picked.iter().map(PathBuf::as_path).collect::<Vec<_>>())
    }

    /// A layer, one time in four beside every program.
    fn layer(&self, rng: &mut Rng) -> Layer {
        let grant = self.written(rng);
        if grant.allow.run.is_some() && one_in(rng, 4) {
            self.resolved(&with_every(grant))
        } else {
            self.resolved(&grant)
        }
    }

    fn resolved(&self, grant: &Grant) -> Layer {
        grant.resolve("test", &self.resolver).unwrap()
    }

    fn stack(&self, rng: &mut Rng) -> GrantStack {
        test_helper::stack((0..=rng.below(3)).map(|_| self.layer(rng)))
    }

    /// Whether `stack` admits `op` on each file, by the region that it folds for one, folded once
    /// for all.
    fn admitted(&self, stack: &GrantStack, op: FsOp) -> Vec<bool> {
        let region = region(stack, op, &Baseline::default());
        let admits = |(_, access): &(String, Trace)| region.admits(path::Subject::Access(access));
        (self.files.iter())
            .map(|file| admits(file).is_ok())
            .collect()
    }

    /// Which files `stack` lets run, be read and be written.
    fn verdicts(&self, stack: &GrantStack) -> [Vec<bool>; 3] {
        let runs = |(f, _): &(String, Trace)| stack.admit(&Baseline::default(), file(f)).is_ok();
        [
            self.files.iter().map(runs).collect(),
            self.admitted(stack, FsOp::Read),
            self.admitted(stack, FsOp::Write),
        ]
    }
}

fn one_in(rng: &mut Rng, n: usize) -> bool {
    rng.below(n) == 0
}

fn runs(stack: &GrantStack, subject: Subject<'_>) -> Evidence {
    rules(stack).0.evidence(subject)
}

/// The evidence `layer` gives of running, reading and writing `access`; an
/// omitted axis is `t`.
fn judged(layer: &Layer, access: &Trace) -> [Evidence; 3] {
    let stack = test_helper::stack([layer.clone()]);
    let subject = path::Subject::Access(access);
    let fs = |op| region(&stack, op, &Baseline::default()).evidence(subject);
    [
        runs(&stack, Subject::Program(subject)),
        fs(FsOp::Read),
        fs(FsOp::Write),
    ]
}

/// Extension is `⊕` pointwise, for running, reading and writing alike: so an
/// allowance never removes authority, an exclusion always wins, what the
/// extension runs it reads, and nothing is permitted that neither side
/// supports.
#[test]
fn an_extension_joins_the_evidence_of_every_judgment() {
    let (u, mut rng) = (Universe::lay(), Rng(0x1357_9bdf_2468_ace0));
    for _ in 0..ROUNDS {
        let (base, extension) = (u.layer(&mut rng), u.written(&mut rng));
        let resolved = extension
            .resolve_extension("test", &test_ctx("/h"))
            .unwrap();
        // A subject an extension omits states nothing.
        let stated = Layer::default().extend(resolved.clone());
        let extended = base.clone().extend(resolved);
        for (f, access) in &u.files {
            let [b, s] = [&base, &stated].map(|layer| judged(layer, access));
            let joined = [0, 1, 2].map(|judgment| b[judgment].join(s[judgment]));
            assert_eq!(
                judged(&extended, access),
                joined,
                "{f}\nbase = {base:?}\nextension = {extension:?}"
            );
        }
    }
}

#[test]
fn an_extension_unions_verbs_and_keeps_either_veto() {
    fn verbs<V: VariantArray + Copy>(rng: &mut Rng) -> Option<Vec<Item<V>>> {
        let some: Vec<V> = (V::VARIANTS.iter().copied())
            .filter(|_| one_in(rng, 2))
            .collect();
        (!one_in(rng, 3)).then(|| some.into_iter().map(Item::One).collect())
    }
    fn names<V: Copy + PartialEq>(list: Option<&[Item<V>]>, v: V) -> bool {
        (list.unwrap_or_default().iter()).any(|item| matches!(item, Item::One(w) if *w == v))
    }
    let mut rng = Rng(0x2468_ace0_1357_9bdf);
    for _ in 0..ROUNDS {
        let [base, extension] = [(); 2].map(|()| Grant {
            allow: Side {
                shell: verbs(&mut rng),
                editor: verbs(&mut rng),
                ..Side::default()
            },
            deny: Side {
                net: one_in(&mut rng, 2).then(|| vec![Item::Any]),
                gpu: one_in(&mut rng, 2).then(|| vec![AnyWord::Any]),
                ..Side::default()
            },
        });
        let resolved = extension
            .resolve_extension("test", &test_ctx("/h"))
            .unwrap();
        let extended = layer(base.clone()).extend(resolved);
        let [b, e] = [layer(base.clone()), extended].map(|l| test_helper::stack([l]));
        for flag in every_flag() {
            let listed = match flag {
                Flag::Editor(v) => names(extension.allow.editor.as_deref(), v),
                Flag::Shell(v) => names(extension.allow.shell.as_deref(), v),
                Flag::Server(_) => unreachable!("not one of them"),
            };
            let [b, e] = [&b, &e].map(|stack| stack.permits(flag.clone()));
            assert_eq!(e, b || listed, "{flag:?}");
        }
        let net = base.deny.net.or(extension.deny.net).is_some();
        let gpu = base.deny.gpu.or(extension.deny.gpu).is_some();
        assert_eq!(e.offline(), net);
        assert_eq!(e.gpu_withheld(), gpu);
    }
}

/// A denial of writing alone takes writing where it matches, and nothing else:
/// reading and running are judged as before.
#[test]
fn a_write_denial_takes_writing_alone() {
    let (u, mut rng) = (Universe::lay(), Rng(0x0f1e_2d3c_4b5a_6978));
    let mut taken = 0;
    for _ in 0..ROUNDS {
        let base = u.layer(&mut rng);
        if base.files.is_any() {
            continue;
        }
        let denied = u.writes_denied(&mut rng);
        let denying = base.clone().extend(denied.clone());
        let alone = Layer::root().extend(denied);
        for (f, access) in &u.files {
            let [before, after] = [&base, &denying].map(|layer| judged(layer, access));
            assert_eq!(after[..2], before[..2], "{f}\n{denying:?}");
            let write_kept = judged(&alone, access)[2].permits();
            assert_eq!(
                after[2].permits(),
                before[2].permits() && write_kept,
                "{f}\n{denying:?}"
            );
            taken += usize::from(before[2].permits() && !after[2].permits());
        }
    }
    assert!(taken > 0, "no round took a write away");
}

/// A read is judged as its region says and cites an exclusion that applies; a
/// file runs where exec and the read region both permit it (law 7), a tool
/// where exec does; and what may be written may be read (law 8).
#[test]
fn a_stack_reads_what_it_runs_and_what_it_writes() {
    use super::table::Denies;
    let (u, mut rng) = (Universe::lay(), Rng(0x9876_5432_10fe_dcba));
    let baseline = Baseline::default();
    for _ in 0..ROUNDS {
        let stack = u.stack(&mut rng);
        let reads = region(&stack, FsOp::Read, &baseline);
        for (f, access) in &u.files {
            let subject = path::Subject::Access(access);
            let readable = reads.evidence(subject).permits();
            let read = stack.read(&baseline, access);
            assert_eq!(read.is_ok(), readable, "{f}\nstack = {stack:?}");
            if let Err(Withheld::Excluded { scope, matched_by }) = read {
                assert_eq!(scope.matches(subject), Some(matched_by), "{scope:?}: {f}");
            }
            assert_eq!(
                stack.admit(&baseline, file(f)).is_ok(),
                readable && runs(&stack, Subject::Program(subject)).permits(),
                "{f}\nstack = {stack:?}"
            );
            assert!(
                readable || stack.write(&baseline, access).is_err(),
                "{f}\nstack = {stack:?}"
            );
        }
        assert_eq!(
            stack.admit(&baseline, Program::Tool("ls")).is_ok(),
            runs(&stack, Subject::Tool("ls")).permits(),
            "stack = {stack:?}"
        );
    }
}

/// Law 10: pushing a layer permits nothing the stack did not.
#[test]
fn law_10_restriction_attenuates() {
    let (u, mut rng) = (Universe::lay(), Rng(0x5555_aaaa_3333_cccc));
    let baseline = Baseline::default();
    for _ in 0..ROUNDS {
        let stack = u.stack(&mut rng);
        let mut pushed = stack.clone();
        pushed.push(u.layer(&mut rng));
        for (f, access) in &u.files {
            let permits = |stack: &GrantStack| {
                [
                    stack.admit(&baseline, file(f)).is_ok(),
                    stack.read(&baseline, access).is_ok(),
                    stack.write(&baseline, access).is_ok(),
                ]
            };
            let (before, after) = (permits(&stack), permits(&pushed));
            assert!(
                before
                    .iter()
                    .zip(after)
                    .all(|(&before, after)| before || !after),
                "{f}: {before:?} to {after:?}\nstack = {stack:?}\npushed = {pushed:?}"
            );
        }
    }
}

/// A layer nested, a chain set beside, or a denial added to a layer that stands
/// opens no socket; peers open what each opens alone, whatever follows; and a
/// narrowing laid again on its own ceiling opens what it did.
#[test]
fn a_nested_layer_or_an_added_denial_opens_no_socket() {
    let (u, mut rng) = (Universe::lay(), Rng(0x0f1e_2d3c_4b5a_6978));
    let opened = |stack: &GrantStack| -> Vec<bool> {
        if stack.shuts_sockets() {
            vec![false; u.files.len()]
        } else {
            u.admitted(stack, FsOp::Write)
        }
    };
    let within = |inner: &GrantStack, outer: &GrantStack| {
        let (few, many) = (opened(inner), opened(outer));
        let held = few.iter().zip(&many).all(|(&few, &many)| many || !few);
        assert!(held, "{inner:?}\nopens more than\n{outer:?}");
        few != many
    };
    let layer = |rng: &mut Rng| {
        let whole = |rng: &mut Rng| one_in(rng, 4).then(|| vec![AnyWord::Any]);
        let mut grant = u.written(rng);
        if one_in(rng, 4) {
            grant.allow.write = Some(vec![Item::Any]);
        }
        grant.deny.net = one_in(rng, 4).then(|| vec![Item::Any]);
        grant.deny.gpu = whole(rng);
        u.resolved(&grant)
    };
    let mut fewer = 0;
    for _ in 0..10 * ROUNDS {
        let layers: Vec<_> = (0..=rng.below(3)).map(|_| layer(&mut rng)).collect();
        let stack = test_helper::stack(layers.clone());
        let ([a, b], later) = ([(); 2].map(|()| layer(&mut rng)), layer(&mut rng));
        let over = |peers: &[&Layer]| {
            let mut over = stack.clone();
            over.push_peers(peers.iter().copied().cloned().collect());
            over.push(later.clone());
            over
        };
        let [one, other, peers] = [&[&a][..], &[&b], &[&a, &b]].map(over);
        let both: Vec<_> = (opened(&one).into_iter().zip(opened(&other)))
            .map(|(one, other)| one && other)
            .collect();
        assert_eq!(opened(&peers), both, "{peers:?}");
        let mut replayed = stack.clone();
        replayed.push_stack(peers.above(stack.len()));
        assert_eq!(opened(&replayed), opened(&peers), "{peers:?}");
        let mut denied = layers;
        let more = Grant {
            deny: layer(&mut rng).written().deny,
            ..Grant::default()
        };
        let more = more.resolve_extension("test", &test_ctx("/h")).unwrap();
        let at = rng.below(denied.len());
        denied[at] = denied[at].clone().extend(more);
        for narrowed in [one, stack.clone().meet(other), test_helper::stack(denied)] {
            fewer += usize::from(within(&narrowed, &stack));
        }
    }
    assert!(fewer > 0, "no round closed a socket");
}

/// Peers mean the meet of what each means alone, beneath a later layer too: so
/// their order and a repeated one say nothing, and a further one only narrows.
/// A later layer laid again on its own ceiling means what it did.
#[test]
fn peers_mean_the_meet_of_each_alone() {
    let (u, mut rng) = (Universe::lay(), Rng(0x1234_8765_0fed_cba9));
    let verdicts = |stack: &GrantStack| u.verdicts(stack);
    for _ in 0..ROUNDS {
        let beneath = u.stack(&mut rng);
        let [a, b, c] = [(); 3].map(|()| u.layer(&mut rng));
        let later = one_in(&mut rng, 2).then(|| u.layer(&mut rng));
        let under = |peers: &[&Layer]| {
            let mut stack = beneath.clone();
            stack.push_peers(peers.iter().copied().cloned().collect());
            let ceiling = stack.clone();
            stack.push_peers(later.iter().cloned().collect());
            let mut replayed = ceiling.clone();
            replayed.push_stack(stack.above(ceiling.len()));
            assert_eq!(verdicts(&replayed), verdicts(&stack), "{stack:?}");
            stack
        };
        let shown = || format!("{:?}\n{later:?}", under(&[&a, &b, &c]));
        let all = verdicts(&under(&[&a, &b, &c]));
        for permuted in [
            [&a, &c, &b],
            [&b, &a, &c],
            [&b, &c, &a],
            [&c, &a, &b],
            [&c, &b, &a],
        ] {
            assert_eq!(verdicts(&under(&permuted)), all, "{}", shown());
        }
        assert_eq!(verdicts(&under(&[&a, &b, &a, &c])), all, "{}", shown());
        let each = [&a, &b, &c].map(|peer| under(&[peer]));
        let met = each.into_iter().reduce(Meet::meet).unwrap();
        assert_eq!(verdicts(&met), all, "{}", shown());
        for fewer in [&[&a, &b][..], &[&a], &[]] {
            let fewer = verdicts(&under(fewer));
            let mut both = (fewer.iter().flatten()).zip(all.iter().flatten());
            assert!(both.all(|(&fewer, &all)| fewer || !all), "{}", shown());
        }
    }
}

#[test]
fn a_narrowing_laid_on_another_ceiling_is_as_one_born_there() {
    let (u, mut rng) = (Universe::lay(), Rng(0x6c8e_9cf5_70a1_b3d2));
    let chain = |rng: &mut Rng| -> Vec<Vec<Layer>> {
        let peers = |rng: &mut Rng| (0..=rng.below(2)).map(|_| u.layer(rng)).collect();
        (0..=rng.below(3)).map(|_| peers(rng)).collect()
    };
    let on = |ceiling: &GrantStack, narrowing: GrantStack| {
        let mut stack = ceiling.clone();
        stack.push_stack(narrowing);
        stack
    };
    for _ in 0..ROUNDS {
        let [old, new, narrowing] = [(); 3].map(|()| GrantStack::of_chain(chain(&mut rng)));
        let recorded = on(&old, narrowing.clone()).above(old.len());
        let (laid, born) = (on(&new, recorded), on(&new, narrowing));
        assert_eq!(u.verdicts(&laid), u.verdicts(&born), "{laid:?}\n{born:?}");
        assert_eq!(laid.shuts_sockets(), born.shuts_sockets(), "{laid:?}");
        let (ceiling, laid) = (u.verdicts(&new), u.verdicts(&laid));
        let mut both = (laid.iter().flatten()).zip(ceiling.iter().flatten());
        assert!(both.all(|(&laid, &ceiling)| ceiling || !laid), "{new:?}");
    }
}

/// A bundled tool runs ral's image: only an fs exclusion of it, under any
/// name, refuses the tool.
#[test]
fn a_bundled_tool_reads_ral_s_binary() {
    crate::authority::sandbox::pin();
    let Some(own) = crate::authority::sandbox::reexec::own_binary() else {
        return;
    };
    let own_path = own.real().as_path();
    let folder = own_path.parent().unwrap();
    let baseline = Baseline::default().with_images(Some(own), vec![]);
    let admits = |grant| {
        let stack = test_helper::stack([layer(grant)]);
        stack.admit(&baseline, Program::Tool("ls")).is_ok()
    };
    let excluding = |deny: &[&Path]| {
        let denied = deny.iter().map(absolute).collect();
        files(vec![absolute("/")], vec![], denied)
    };
    let no_files = files(vec![], vec![], vec![]);
    assert!(admits(no_files), "ral is merely not read");
    assert!(!admits(excluding(&[folder])));
    let beside = tempfile::tempdir_in(folder).unwrap();
    let link = beside.path().join("ral-linked");
    if std::fs::hard_link(own_path, &link).is_ok() {
        assert!(admits(excluding(&[])), "control: the link alone");
        assert!(!admits(excluding(&[&link])), "the link names ral's object");
    }
    if crate::uutils::bundled_name("ls".as_ref()).is_some() {
        let keys = vec![
            Target::File(absolute(own_path)),
            Target::Dir(absolute(folder)),
        ];
        assert!(admits(exec_of(vec![name("ls")], keys)));
    }
}

/// `dir /` runs every file and no bundled tool, and reads what it runs.
#[test]
fn a_root_directory_runs_files_not_tools_and_reads_what_it_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let prog = Tree::lay(tmp.path(), ["/opt/t"]).path("/opt/t");
    let everywhere = exec_of(vec![Target::Dir(absolute("/"))], vec![]);
    let baseline = Baseline::default();
    let mut reads_nothing = everywhere.clone();
    reads_nothing.allow.read = listed([]);
    for grant in [everywhere, reads_nothing] {
        let stack = test_helper::stack([layer(grant)]);
        assert!(stack.admit(&baseline, file(&prog)).is_ok());
        assert!(stack.admit(&baseline, Program::Tool("ls")).is_err());
    }
}

// ── One server of the network ─────────────────────────────────────────────

/// Servers meet by name, `any` holds each, and one alone leaves programs offline.
#[test]
fn a_server_is_a_part_of_the_network() {
    let server = |address: &str| Item::One(Server::Mcp(address.into()));
    let net = |allow: Vec<Item<Server>>, deny: Option<Vec<Item<Server>>>| {
        let [allow, deny] = [Some(allow), deny].map(|net| Side {
            net,
            ..Side::default()
        });
        layer(Grant { allow, deny })
    };
    let (a, ab) = (
        net(vec![server("a")], None),
        net(vec![server("a"), server("b")], None),
    );
    let both = net(vec![Item::Any, server("a")], None);
    let denied = net(vec![Item::Any, server("a")], Some(vec![Item::Any]));
    let none = net(vec![], None);
    for (layers, held) in [
        ([&a, &ab], [true, false, false]),
        ([&ab, &both], [true, true, false]),
        ([&both, &both], [true, true, true]),
        ([&a, &none], [false; 3]),
        ([&a, &denied], [false; 3]),
    ] {
        let stack = test_helper::stack(layers.map(Clone::clone));
        let holds =
            ["a", "b", "c"].map(|address| stack.permits(Flag::Server(Server::Mcp(address.into()))));
        assert_eq!(holds, held, "{layers:?}");
        assert_eq!(stack.offline(), !held[2], "{layers:?}");
    }
    assert!(a.is_restrictive() && !both.is_restrictive());
}

// ── The grant stack as data ───────────────────────────────────────────────

mod datum {
    use super::super::exec::{ExecAllow, ExecDeny, Veto};
    use super::super::fs::FsAllow;
    use super::super::lattice::Privileges;
    use super::*;
    use crate::data::FOValue;
    use crate::data::datum::{Datum, record_map, tag};
    use crate::fact::{DecodeCause, Projection};
    use crate::test_helper::round_trip;
    use std::ffi::OsString;

    fn allowing(p: &Path) -> GrantPath<Extent> {
        GrantPath::<Trace>::walk(GrantSpelling::from_path(p).unwrap()).unwrap()
    }

    fn excluding(p: &Path) -> GrantPath<Excluded> {
        GrantPath::<Excluded>::walk(GrantSpelling::from_path(p).unwrap()).unwrap()
    }

    fn with_fs(fs: FsLayer) -> Layer {
        Layer {
            files: fs,
            ..Layer::root()
        }
    }

    /// No layers pushed at once are nothing pushed: what stands above them
    /// still narrows.
    #[test]
    fn a_stack_received_with_no_peers_at_a_depth_keeps_the_layers_above() {
        let nothing = with_fs(FsLayer::new([], [], [], []));
        let encoded = vec![vec![vec![], vec![nothing.clone()]], vec![vec![]]].encode();
        let received = GrantStack::decode(&encoded).unwrap();
        assert_eq!(received, GrantStack::of_chain(vec![vec![nothing]]));
        let access = trace(at("/secret"));
        assert!(received.read(&Baseline::default(), &access).is_err());
    }

    /// Every axis of a chain, two peers above it, a second chain, and the grant's own words.
    #[test]
    fn a_fresh_sessions_ceiling_round_trips() {
        let (read, both) = (allowing(&at("/read-only")), allowing(&at("/both")));
        let secret = excluding(&at("/both/secret"));
        let programs = ExecRules::new(
            [
                ExecAllow::Any,
                ExecAllow::Tool("cat".into()),
                ExecAllow::Dir(both.clone()),
            ],
            [
                ExecDeny::Name(Veto::of("Git")),
                ExecDeny::File(secret.clone()),
            ],
        );
        let held = [
            Privilege::Net,
            Privilege::Gpu,
            Privilege::Verb(Flag::Editor(EditorVerb::Read)),
            Privilege::Verb(Flag::Shell(ShellVerb::Chdir)),
        ];
        let places = FsLayer::new(
            [read, both.clone()].map(FsAllow::Prefix),
            [FsAllow::Prefix(both)],
            [secret],
            [excluding(&at("/both/kept"))],
        );
        let mut populated = GrantStack::of_chain(vec![vec![Layer {
            run: programs,
            powers: Privileges::new(held, []),
            ..with_fs(places)
        }]]);
        let peers = ["/a", "/b"].map(|p| {
            with_fs(FsLayer::new(
                [FsAllow::Prefix(allowing(&at(p)))],
                [],
                [],
                [],
            ))
        });
        populated.push_peers(peers.into());
        let withheld = Grant {
            deny: Side {
                net: Some(vec![Item::Any]),
                gpu: Some(vec![AnyWord::Any]),
                ..Side::default()
            },
            ..Grant::default()
        };
        let offline = GrantStack::of_chain(vec![vec![layer(withheld)]]);
        let cwd = crate::path::EnginePath::Host(std::env::temp_dir());
        let session = crate::protocol::FreshSession {
            ceiling: populated.meet(offline),
            ..crate::protocol::FreshSession::new(cwd)
        };
        round_trip(&session);
        let json = String::from_utf8(crate::data::json::to_datum_vec(session)).unwrap();
        for word in [r#""net""#, r#""gpu""#, r#""chdir""#] {
            assert!(json.contains(word), "{word}: {json}");
        }
    }

    /// An allowance keeps what its walk passed, even as sent: a chain's
    /// middle link lies on neither the spelling nor the position.
    #[cfg(unix)]
    #[test]
    fn an_allowance_keeps_each_link_its_spelling_passed() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let tree = Tree::lay(tmp.path(), ["/target/"]);
        let [target, l1, l2] = ["/target", "/l1", "/l2"].map(|p| tree.path(p));
        symlink(&target, &l2).unwrap();
        symlink(&l2, &l1).unwrap();
        let Extent {
            position: Some(position),
            passed,
        } = round_trip(&allowing(&l1)).real
        else {
            panic!("a link to a directory is not the root");
        };
        assert_eq!(position.as_path(), target);
        let passed: Vec<_> = passed.iter().map(path::RealPath::as_path).collect();
        assert_eq!(passed, [l1, l2]);
    }

    /// The fs axis's own codec, `allows` and `denies` given as its lists.
    fn fs_record(read: FOValue, write: FOValue, denies: FOValue) -> FOValue {
        record_map(vec![
            ("read".into(), read),
            ("write".into(), write),
            ("denies".into(), denies),
            ("write-denies".into(), none()),
        ])
    }

    fn none() -> FOValue {
        Vec::<FOValue>::new().encode()
    }

    #[test]
    fn a_prefix_both_read_and_written_is_written() {
        let prefix = allowing(&at("/work"));
        let listed = || vec![FsAllow::Prefix(prefix.clone())].encode();
        let both = FsLayer::decode(&fs_record(listed(), listed(), none())).unwrap();
        let written = FsLayer::new([], [FsAllow::Prefix(prefix.clone())], [], []);
        assert_eq!(both.written(), written.written());
        let allowed = both.allows(FsOp::Write).collect::<Vec<_>>();
        assert_eq!(allowed, [&FsAllow::Prefix(prefix)]);
    }

    /// A malformed fs axis is refused where it is malformed.
    #[test]
    fn a_malformed_fs_axis_is_refused_where_it_sits() {
        let relative = GrantPath {
            written: GrantSpelling::new("relative"),
            real: record_map(vec![
                (
                    "position".into(),
                    tag("some", Some(OsString::from("relative").encode())),
                ),
                ("passed".into(), none()),
            ]),
        };
        let with = |field: &str| {
            let FOValue::Map { entries } = fs_record(none(), none(), none()) else {
                unreachable!("a record")
            };
            let entries = entries.into_iter().chain([(field.into(), none())]);
            FOValue::Map {
                entries: entries.collect(),
            }
        };
        let field = |name: &str| Projection::Field(name.into());
        let index = |at: usize| Projection::Index(at.into());
        type Case = (FOValue, Vec<Projection>, fn(&DecodeCause) -> bool);
        let cases: [Case; 3] = [
            (
                fs_record(
                    none(),
                    vec![tag("prefix", Some(relative.encode()))].encode(),
                    none(),
                ),
                vec![
                    field("write"),
                    index(0),
                    Projection::Payload("prefix".into()),
                    field("real"),
                    field("position"),
                    Projection::Payload("some".into()),
                ],
                |cause| matches!(cause, DecodeCause::Path { .. }),
            ),
            (
                with("unknown"),
                vec![],
                |cause| matches!(cause, DecodeCause::UnknownField { field, .. } if field == "unknown"),
            ),
            (
                with("read"),
                vec![],
                |cause| matches!(cause, DecodeCause::DuplicateField(field) if field == "read"),
            ),
        ];
        for (files, within, cause) in cases {
            let encoded = vec![vec![vec![record_map(vec![("files".into(), files)])]]].encode();
            let failure = GrantStack::decode(&encoded).unwrap_err();
            let path = [index(0), index(0), index(0), field("files")]
                .into_iter()
                .chain(within);
            assert_eq!(failure.path, path.collect::<Vec<_>>());
            assert!(cause(&failure.cause), "{failure:?}");
        }
    }

    /// The key is the name's fold, derived where the veto lands.
    #[test]
    fn a_veto_crosses_as_its_name_and_derives_its_key_again() {
        let veto = Veto::of("Git");
        assert_eq!(veto.clone().encode(), "Git".to_owned().encode());
        assert_eq!(round_trip(&veto).key(), path::command_name_key("Git"));
    }
}
