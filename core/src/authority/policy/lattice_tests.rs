//! Capability lattice tests.

use super::exec::{ExecRules, Subject};
use super::*;
use crate::authority::grant::freeze::{GrantResolver, WrittenPath};
use crate::authority::grant::value::{ExecTable, FsTable, Grant, Target};
use crate::path::{self, Excluded, GrantSpelling, Trace};
use crate::shell::grant::decode_capability_map;
use crate::shell::runtime::Value;
use crate::test_helper::{self, Tree, absolute, layer, trace};
use std::collections::BTreeSet;
use std::fmt::Debug;
use std::path::{Path, PathBuf};
use strum::VariantArray;

/// The map shape `decode_capability_map` receives in production.
fn map(entries: Vec<(&str, Value)>) -> Value {
    Value::map(entries.into_iter().map(|(k, v)| (k.to_string(), v)))
}

fn tagged(label: &str, payload: &str) -> Value {
    Value::variant(label, Some(Value::string(payload)))
}

/// `xdg-KIND` place with a subpath.
#[cfg(unix)]
fn xdg(kind: &str, sub: &str) -> Value {
    tagged(&format!("xdg-{kind}"), sub)
}

/// A list of `(tag, payload)` targets, the payload itself a tagged value.
#[cfg(unix)]
fn places(entries: &[(&str, Value)]) -> Value {
    Value::list(
        entries
            .iter()
            .map(|(tag, inner)| Value::variant(*tag, Some(inner.clone())))
            .collect(),
    )
}

/// `p`, `/`-rooted, as an absolute path on this host that nothing occupies.
fn at(p: &str) -> PathBuf {
    Tree::nowhere().path(p)
}

fn name(s: &str) -> Target {
    Target::Name(s.into())
}

fn path_key(s: &str) -> Target {
    Target::File(absolute(at(s)))
}

fn dir_key(s: &str) -> Target {
    Target::Dir(absolute(at(s)))
}

/// An authored layer of exec alone, resolved.
fn with_exec(exec: ExecTable) -> Grant<Resolved> {
    layer(Grant {
        exec: Some(exec),
        ..Grant::default()
    })
}

/// An authored layer of fs alone, resolved.
fn with_fs(fs: FsTable) -> Grant<Resolved> {
    layer(Grant {
        fs: Some(fs),
        ..Grant::default()
    })
}

/// A layer of exec rules already resolved.
fn exec_layer(rules: ExecRules) -> Grant<Resolved> {
    Grant::<Resolved> {
        exec: Some(rules),
        ..Grant::<Resolved>::root()
    }
}

/// A host file at `real`, which exists and is also its launch path.
fn file(real: impl AsRef<Path>) -> Program {
    let path = real.as_ref().to_path_buf();
    Program::File {
        located: Box::new(test_helper::located(&path)),
        arg0: path,
    }
}

/// Whether `grants` admits running the file at `real`.
fn admits(grants: &GrantStack, real: impl AsRef<Path>) -> bool {
    grants.admit(&Baseline::default(), file(real)).is_ok()
}

/// What the exec `rules` hold of running `access`.
fn runs(rules: &ExecRules, access: &Trace) -> Evidence {
    rules
        .0
        .evidence(Subject::Program(path::Subject::Access(access)))
}

#[cfg(unix)]
use crate::host::test_support::with_var;
use crate::host::test_support::with_vars_cleared;

/// Clears the `XDG_*_HOME` overrides so `xdg-*` places resolve to the
/// home-joined defaults, under the synthetic home the escape guard admits.
#[cfg(unix)]
fn with_xdg_defaults<R>(f: impl FnOnce() -> R) -> R {
    with_vars_cleared(
        &[
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "XDG_STATE_HOME",
            "XDG_BIN_HOME",
        ],
        f,
    )
}

fn witness_a() -> Grant {
    Grant {
        exec: Some(ExecTable {
            allow: vec![
                name("cargo"),
                name("git"),
                path_key("/ral-lattice/opt/tool"),
                dir_key("/ral-lattice/usr/bin"),
            ],
            ..ExecTable::default()
        }),
        fs: Some(FsTable {
            read: vec![absolute(at("/ral-lattice/tmp"))],
            write: vec![absolute(at("/ral-lattice/tmp"))],
            deny: vec![absolute(at("/ral-lattice/tmp/secret"))],
        }),
        net: None,
        gpu: None,
        editor: Some([EditorVerb::Read, EditorVerb::Write].into()),
        shell: Some([ShellVerb::Chdir, ShellVerb::Detach].into()),
    }
}

fn witness_b() -> Grant {
    Grant {
        exec: Some(ExecTable {
            allow: vec![
                name("cargo"),
                name("ls"),
                dir_key("/ral-lattice/usr/bin"),
                dir_key("/ral-lattice/usr/local/bin"),
            ],
            deny: vec![path_key("/ral-lattice/opt/tool")],
        }),
        fs: Some(FsTable {
            read: vec![absolute(at("/ral-lattice/tmp/work"))],
            write: vec![absolute(at("/ral-lattice/tmp/work"))],
            deny: vec![absolute(at("/ral-lattice/tmp/work/.exarch.toml"))],
        }),
        net: Some(Net::Offline),
        gpu: Some(Gpu::Withheld),
        editor: Some([EditorVerb::Read, EditorVerb::Tui].into()),
        shell: Some(std::collections::BTreeSet::new()),
    }
}

/// Absence is not denial: the axis composes by meet like every other, so only
/// a verb set that omits `detach` withholds, and no inner frame gives it back.
#[test]
fn detach_is_permitted_until_some_layer_withholds_it() {
    let detach = Flag::Shell(ShellVerb::Detach);
    let verbs = |v: &[ShellVerb]| layer(shell_of(v));
    let mut stack = GrantStack::root();
    assert!(stack.permits(detach), "ambient authority permits");
    stack.push(with_fs(FsTable::default()));
    assert!(
        stack.permits(detach),
        "a frame that attenuates only fs leaves the verb alone"
    );
    stack.push(verbs(&[ShellVerb::Chdir]));
    assert!(!stack.permits(detach), "an omitted verb is withheld");
    stack.push(verbs(&[ShellVerb::Chdir, ShellVerb::Detach]));
    assert!(
        !stack.permits(detach),
        "and no inner frame can grant back what an outer one withheld"
    );
}

/// A stack crosses the wire as its layers' traces, which the peer takes hold
/// of again: the rules, the exec keys and the exclusions' holds survive it.
#[test]
fn ipc_roundtrip_preserves_a_frozen_grant_stack() {
    let stack = test_helper::stack([layer(witness_a()), layer(witness_b())]);
    let json = crate::data::json::to_datum_vec(stack.clone());
    let back: GrantStack = crate::data::json::from_datum_slice(&json).unwrap();
    assert_eq!(stack, back);
}

/// `p` as an allowance in force.
fn allowing(p: &GrantSpelling) -> GrantPath<Extent> {
    GrantPath::<Trace>::walk(p.clone()).expect("a test spelling walks")
}

/// `p` as an exclusion in force.
fn excluding(p: &GrantSpelling) -> GrantPath<Excluded> {
    GrantPath::<Excluded>::walk(p.clone()).expect("a test spelling walks")
}

fn fs_table(p: &WrittenPath) -> FsTable {
    FsTable {
        read: vec![p.clone()],
        write: vec![p.clone()],
        deny: Vec::new(),
    }
}

fn fs_of(p: &GrantSpelling) -> FsLayer {
    FsLayer::new([allowing(p)], [allowing(p)], [])
}

fn fs_deny_of(p: &GrantSpelling) -> FsLayer {
    FsLayer::new([], [], [excluding(p)])
}

fn exec_of(p: &GrantSpelling) -> ExecRules {
    std::iter::once(Rule::Allow(ExecAllow::Dir(allowing(p)))).collect()
}

fn exec_deny_of(p: &GrantSpelling) -> ExecRules {
    std::iter::once(Rule::Deny(Box::new(ExecDeny::Dir(excluding(p))))).collect()
}

/// A link to `target` at `to`.
fn link(target: &Path, to: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, to).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(target, to).unwrap();
}

/// A tempdir and the real path of its root.
fn scratch() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = test_helper::real(tmp.path()).as_path().to_path_buf();
    (tmp, root)
}

/// Covers nesting, aliasing (`a/alias` resolves to `a`) and symlink
/// divergence (`a/link` resolves to `elsewhere`), over a tempdir tree.
fn prefix_universe(root: &Path) -> Vec<GrantSpelling> {
    for dir in ["a/sub", "elsewhere"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    link(&root.join("a"), &root.join("a/alias"));
    link(&root.join("elsewhere"), &root.join("a/link"));
    ["a", "a/sub", "a/alias", "a/link"]
        .map(|dir| GrantSpelling::from_path(&root.join(dir)).unwrap())
        .into()
}

/// The prefix universe folded through an allow-only and a deny-only table
/// alike, so the laws below reach exclusions, which `fs_of` on its own never
/// enters.
fn fs_universe(prefixes: &[GrantSpelling]) -> Vec<FsLayer> {
    prefixes
        .iter()
        .flat_map(|p| [fs_of(p), fs_deny_of(p)])
        .collect()
}

/// As [`fs_universe`], for exec.
fn exec_universe(prefixes: &[GrantSpelling]) -> Vec<ExecRules> {
    prefixes
        .iter()
        .flat_map(|p| [exec_of(p), exec_deny_of(p)])
        .collect()
}

fn shell_of(verbs: &[ShellVerb]) -> Grant {
    Grant {
        shell: Some(verbs.iter().copied().collect()),
        ..Default::default()
    }
}

fn every_flag() -> Vec<Flag> {
    (EditorVerb::VARIANTS.iter().copied().map(Flag::Editor))
        .chain(ShellVerb::VARIANTS.iter().copied().map(Flag::Shell))
        .collect()
}

/// `deny_all`, resolved as any grant is, withholds every axis.
#[test]
fn deny_all_withholds_every_verb() {
    let nothing = crate::authority::grant::value::Grant::deny_all()
        .resolve("test", &test_ctx("/h"))
        .unwrap();
    assert!(
        nothing
            .exec()
            .is_some_and(|e| e.0.allows().next().is_none())
    );
    assert!(nothing.fs().is_some_and(|f| !f.is_top()));
    let stack = test_helper::stack([nothing]);
    for flag in every_flag() {
        assert!(!stack.permits(flag), "{} must be withheld", flag.key());
    }
    assert_eq!(stack.net(), Some(Net::Offline));
    assert_eq!(stack.gpu(), Some(Gpu::Withheld));
}

/// What a stack decides: each verb, an exec admission, and the net veto.
fn judgments(stack: &GrantStack, ls: &str) -> (Vec<bool>, bool, Option<Net>) {
    (
        every_flag().into_iter().map(|f| stack.permits(f)).collect(),
        admits(stack, ls),
        stack.net(),
    )
}

/// Layers that supply an axis only to list every verb, or none at all.
fn neutral_layers() -> [Grant<Resolved>; 4] {
    let editor: BTreeSet<_> = EditorVerb::VARIANTS.iter().copied().collect();
    let shell: BTreeSet<_> = ShellVerb::VARIANTS.iter().copied().collect();
    [
        Grant::<Resolved>::root(),
        layer(Grant {
            editor: Some(editor.clone()),
            ..Default::default()
        }),
        layer(Grant {
            shell: Some(shell.clone()),
            ..Default::default()
        }),
        layer(Grant {
            editor: Some(editor),
            shell: Some(shell),
            ..Default::default()
        }),
    ]
}

/// `()`, a full editor list, a full shell list and both judge as ambient
/// authority does, and leave a stack inactive.
#[test]
fn neutral_layers_judge_as_ambient_and_leave_it_inactive() {
    let tmp = tempfile::tempdir().unwrap();
    let ls = Tree::lay(tmp.path(), ["/bin/ls"]).at("/bin/ls");
    let ambient = GrantStack::root();
    assert_eq!(ambient.net(), None);
    for layer in neutral_layers() {
        assert!(!layer.is_restrictive(), "{layer:?} must be neutral");
        let mut stack = GrantStack::root();
        stack.push(layer);
        assert!(!stack.is_restrictive());
        assert_eq!(stack.net(), None);
        assert_eq!(judgments(&stack, &ls), judgments(&ambient, &ls));
    }
}

/// A neutral layer, or all of them nested, changes neither the judgments nor
/// the activation of a stack withholding a shell verb and the net.
#[test]
fn neutral_layers_leave_a_restrictive_stack_as_it_was() {
    let tmp = tempfile::tempdir().unwrap();
    let ls = Tree::lay(tmp.path(), ["/bin/ls"]).at("/bin/ls");
    let mut base = GrantStack::root();
    base.push(layer(Grant {
        net: Some(Net::Offline),
        ..shell_of(&[ShellVerb::Chdir])
    }));
    let judged = judgments(&base, &ls);
    assert!(base.is_restrictive() && !base.permits(Flag::Shell(ShellVerb::Detach)));

    let mut nested = base.clone();
    for layer in neutral_layers() {
        let mut stack = base.clone();
        stack.push(layer.clone());
        nested.push(layer);
        for stack in [&stack, &nested] {
            assert!(stack.is_restrictive());
            assert_eq!(stack.net(), Some(Net::Offline));
            assert_eq!(judgments(stack, &ls), judged);
        }
    }
}

/// Exec keys compare folded spellings, not symlink targets.
#[cfg(unix)]
#[test]
fn exec_keys_follow_the_frozen_surface() {
    let decode = |targets: Vec<Value>| {
        let exec = map(vec![("allow", Value::list(targets))]);
        decode_capability_map(&map(vec![("exec", exec)]), "test", &test_ctx("/h"))
            .expect("places decode")
            .exec()
            .cloned()
            .expect("exec supplied")
    };
    let (rel, abs) = (
        tagged("cwd", "ral-lattice/tools/x"),
        tagged("absolute", &Tree::nowhere().at("/ral-lattice/tools/x")),
    );
    let forward = decode(vec![rel.clone(), abs.clone()]);
    assert_eq!(forward.0.allows().count(), 1);
    assert_eq!(forward, decode(vec![abs, rel]));

    let (_tmp, root) = scratch();
    std::fs::create_dir(root.join("real")).unwrap();
    std::fs::write(root.join("real/x"), "").unwrap();
    for alias in ["a", "b"] {
        link(&root.join("real"), &root.join(alias));
    }
    let key = |alias: &str| Target::File(absolute(root.join(alias).join("x")));
    let linked = with_exec(ExecTable {
        allow: vec![key("a"), key("b")],
        ..ExecTable::default()
    });
    assert_eq!(linked.exec().expect("exec supplied").0.allows().count(), 2);
}

/// A layer writes each key as its grant does, resolved: a directory keeps its
/// `dir` constructor, distinct from a file at the same path.
#[cfg(unix)]
#[test]
fn a_layer_writes_each_key_as_its_grant_does() {
    let tools = WrittenPath::from(&GrantSpelling::from_path(&at("/tools")).unwrap());
    let exec = with_exec(ExecTable {
        allow: vec![path_key("/tools"), dir_key("/tools")],
        deny: vec![name("git")],
    })
    .written()
    .grant
    .exec
    .expect("an exec grant writes itself");
    assert_eq!(
        exec.allow,
        [Target::File(tools.clone()), Target::Dir(tools)]
    );
    assert!(exec.deny.contains(&Target::Name("git".into())), "{exec:?}");
}

/// A grant value crossing the wire is read by the grant's own words: a
/// peer's stale `detach` must not vanish into a wider grant.
#[test]
fn a_grant_value_refuses_an_unknown_key() {
    let stale = crate::data::FOValue::Map {
        entries: vec![("detach".into(), crate::data::FOValue::Bool { value: false })].into(),
    };
    let err = decode_capability_map(&Value::from(stale), "test", &test_ctx("/h"))
        .expect_err("`detach` is no key of a grant");
    assert!(err.to_string().contains("detach"), "{err}");
}

/// A foreign absolute spelling contributes no permission on this host.
#[cfg(unix)]
#[test]
fn a_foreign_spelling_is_a_dead_grant_on_every_route() {
    let foreign = with_fs(FsTable {
        read: vec![absolute(r"C:\x"), absolute("//?/C:/..")],
        ..FsTable::default()
    });
    let fs = foreign.fs().expect("an fs grant");
    assert_eq!(fs.allows(FsOp::Read).count(), 0, "{foreign:?}");
}

#[test]
fn a_fresh_sessions_ceiling_round_trips() {
    let ceiling = test_helper::stack([layer(witness_a()), layer(witness_b())]);
    let session = crate::protocol::FreshSession {
        ceiling,
        ..crate::protocol::FreshSession::new(crate::path::EnginePath::Host(std::env::temp_dir()))
    };
    let json = String::from_utf8(crate::data::json::to_datum_vec(session.clone())).unwrap();
    assert!(
        json.contains(r#""offline""#)
            && json.contains(r#""withheld""#)
            && json.contains(r#""chdir""#),
        "{json}"
    );
    assert_eq!(
        crate::data::json::from_datum_slice::<crate::protocol::FreshSession>(json.as_bytes())
            .unwrap(),
        session
    );
}

/// Clearing the XDG overrides makes the paths resolve under the fixture home.
// Unix-only: a driveless `/usr/bin` is dead on Windows.
#[cfg(unix)]
#[test]
fn decode_accepts_known_places() {
    let v = map(vec![
        (
            "exec",
            map(vec![(
                "allow",
                places(&[
                    ("dir", xdg("bin", ".")),
                    ("dir", tagged("absolute", "/usr/bin")),
                ]),
            )]),
        ),
        (
            "fs",
            map(vec![
                (
                    "read",
                    Value::list(vec![
                        tagged("xdg-config", "."),
                        tagged("xdg-data", "agda"),
                        tagged("home", ".cache"),
                        tagged("absolute", "/etc"),
                    ]),
                ),
                ("write", Value::list(vec![tagged("xdg-cache", ".")])),
                ("deny", Value::list(vec![tagged("xdg-config", "secret")])),
            ]),
        ),
    ]);
    with_xdg_defaults(|| decode_capability_map(&v, "test", &test_ctx("/h")))
        .expect("known grant paths should resolve");
}

#[test]
fn decode_rejects_xdg_typo() {
    let v = map(vec![(
        "fs",
        map(vec![("read", Value::list(vec![tagged("xdg-cofnig", ".")]))]),
    )]);
    let err = decode_capability_map(&v, "test", &test_ctx("/h"))
        .unwrap_err()
        .to_string();
    assert!(err.contains("xdg-cofnig"), "got {err}");
    assert!(
        err.contains("`` `xdg-config ``,"),
        "should list known kinds: {err}"
    );
}

// The synthetic home `/h` is absolute only on Unix.
#[cfg(unix)]
#[test]
fn decode_rewrites_places_to_concrete_paths() {
    let v = map(vec![
        (
            "exec",
            map(vec![(
                "allow",
                places(&[
                    ("dir", xdg("bin", ".")),
                    ("dir", tagged("absolute", "/usr/bin")),
                ]),
            )]),
        ),
        (
            "fs",
            map(vec![(
                "read",
                Value::list(vec![tagged("home", "notes"), tagged("absolute", "/etc")]),
            )]),
        ),
    ]);
    let layer = with_xdg_defaults(|| decode_capability_map(&v, "test", &test_ctx("/h")))
        .expect("known grant paths resolve");
    let allowed: Vec<&str> = (layer.exec().unwrap().0.allows())
        .filter_map(|a| match a {
            ExecAllow::Dir(dir) => Some(dir.written.as_str()),
            _ => None,
        })
        .collect();
    assert!(allowed.contains(&"/h/.local/bin"));
    assert!(allowed.contains(&"/usr/bin"));
    // The resolved set is ordered by spelling.
    let reads: Vec<&str> = layer
        .fs()
        .unwrap()
        .allows(FsOp::Read)
        .map(|prefix| prefix.written.as_str())
        .collect();
    assert_eq!(reads, ["/etc", "/h/notes"]);
}

/// An unwrapped place names one executable, so a directory there would
/// fail closed at use time as a bare "denied by active grant"; decode says
/// `dir` instead.
#[cfg(unix)]
#[test]
fn decode_rejects_directory_as_exec_file() {
    let v = map(vec![(
        "exec",
        map(vec![(
            "allow",
            Value::list(vec![tagged("absolute", "/etc")]),
        )]),
    )]);
    let err = decode_capability_map(&v, "test", &test_ctx("/h")).unwrap_err();
    assert!(err.reason.advice()[0].contains("`` `dir `absolute '/etc' ``"));
}

/// Defence in depth: `XDG_DATA_HOME=/etc` must not widen a policy naming
/// `xdg-data`; decode rejects it and names the offending env var.
// Unix-only: the boundary check compares Unix path prefixes.
#[cfg(unix)]
#[test]
fn decode_rejects_xdg_var_outside_home() {
    let v = map(vec![(
        "fs",
        map(vec![("read", Value::list(vec![tagged("xdg-data", ".")]))]),
    )]);
    let err = with_var("XDG_DATA_HOME", Some("/etc"), || {
        decode_capability_map(&v, "test", &test_ctx("/h")).unwrap_err()
    });
    let err = err.to_string();
    assert!(
        err.contains("XDG_DATA_HOME"),
        "should name the env var: {err}"
    );
    assert!(err.contains("/etc"), "should show the bad value: {err}");
    assert!(err.contains("HOME"), "should mention HOME: {err}");
}

/// No home is a configuration error, not a silent allow, whether it arrives
/// as the absence the readers report or as the empty binding `HOME=` gives.
#[test]
fn decode_errors_when_there_is_no_home() {
    let v = map(vec![(
        "fs",
        map(vec![("read", Value::list(vec![tagged("home", "x")]))]),
    )]);
    with_vars_cleared(&crate::host::HOME_VARS, || {
        for ctx in [test_ctx(""), no_home_ctx()] {
            let err = decode_capability_map(&v, "test", &ctx)
                .unwrap_err()
                .to_string();
            assert!(err.contains("HOME"), "got {err}");
        }
    });
}

/// A bare relative path would anchor to the live cwd at check time, so the
/// same grant would shift meaning after a `cd`.
#[test]
fn decode_rejects_relative_absolute_place() {
    let v = map(vec![(
        "fs",
        map(vec![(
            "read",
            Value::list(vec![tagged("absolute", "proj")]),
        )]),
    )]);
    let err = decode_capability_map(&v, "test", &test_ctx("/h")).unwrap_err();
    assert!(
        err.describe().contains("proj"),
        "should name the entry: {err}"
    );
    assert!(
        err.reason
            .advice()
            .iter()
            .any(|h| h.contains("`` `cwd proj ``")),
        "should hint the cwd place: {:?}",
        err.reason.advice()
    );
}

#[test]
fn decode_rejects_dot_relative_absolute_places() {
    for p in ["./a", "../b"] {
        let v = map(vec![(
            "fs",
            map(vec![("read", Value::list(vec![tagged("absolute", p)]))]),
        )]);
        let err = decode_capability_map(&v, "test", &test_ctx("/h"))
            .unwrap_err()
            .to_string();
        assert!(err.contains(p), "should name the entry: {err}");
    }
}

/// A bare name is a name, not a path, so no place rule applies to it; it
/// resolves at decode to what this host finds under it.
// Unix-only: `sh` is on the `PATH` of every Unix host.
#[cfg(unix)]
#[test]
fn decode_accepts_bare_exec_name() {
    let v = map(vec![(
        "exec",
        map(vec![("allow", Value::list(vec![tagged("name", "sh")]))]),
    )]);
    let layer = decode_capability_map(&v, "test", &test_ctx("/h")).expect("a bare command name");
    let exec = layer.written().grant.exec.expect("exec supplied");
    assert_eq!(
        exec.allow,
        [crate::authority::grant::value::Target::Name("sh".into())]
    );
}

/// `cwd proj` resolves to an absolute path.
// Unix-only: the joined `/h` cwd is driveless, so Windows calls it relative.
#[cfg(unix)]
#[test]
fn decode_accepts_cwd_relative_fs_place() {
    let v = map(vec![(
        "fs",
        map(vec![("read", Value::list(vec![tagged("cwd", "proj")]))]),
    )]);
    decode_capability_map(&v, "test", &test_ctx("/h"))
        .expect("a cwd path resolves to an absolute path");
}

/// A verb that is no tag is a hard decode error, not a silent fold that would
/// quietly deny the capability.
#[test]
fn decode_rejects_non_tag_verb() {
    for key in ["editor", "shell"] {
        let v = map(vec![(key, Value::list(vec![Value::int(5)]))]);
        let err = decode_capability_map(&v, "test", &test_ctx("/h"))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("expected one of the tags"),
            "should say what a verb is: {err}"
        );
    }
}

#[test]
fn decode_accepts_verb_lists_offline_and_withheld() {
    let v = map(vec![
        (
            "editor",
            Value::list(vec![
                Value::variant("read", None),
                Value::variant("tui", None),
            ]),
        ),
        ("shell", Value::list(vec![Value::variant("chdir", None)])),
        ("net", Value::variant("offline", None)),
        ("gpu", Value::variant("withheld", None)),
    ]);
    let layer = decode_capability_map(&v, "test", &test_ctx("/h"))
        .expect("verbs, `offline` and `withheld`");
    let shown = layer.written().grant;
    assert_eq!(
        shown.editor,
        Some([EditorVerb::Read, EditorVerb::Tui].into())
    );
    assert_eq!(shown.shell, Some([ShellVerb::Chdir].into()));
    assert_eq!(shown.net, Some(Net::Offline));
    assert_eq!(shown.gpu, Some(Gpu::Withheld));
}

fn test_ctx(home: &str) -> GrantResolver {
    GrantResolver::at(
        EnvVars::from_pairs([("HOME", home)]).unwrap(),
        test_cwd_path(),
    )
}

/// No `HOME` in the overlay; tests using it clear the host's.
fn no_home_ctx() -> GrantResolver {
    GrantResolver::at(EnvVars::new(), test_cwd_path())
}

/// The root of the tree [`at`] names places in.
fn test_cwd_path() -> crate::path::CwdPath {
    crate::path::CwdPath::new(Tree::nowhere().root().to_path_buf())
        .expect("a fixture cwd is absolute")
}

// ── Evidence ──────────────────────────────────────────────────────────────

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
    for a in FOUR {
        assert_eq!(a.join(Evidence::NEITHER), a);
        assert_eq!(a.meet(Evidence::ALLOW), a);
        assert_eq!(a.join(a), a);
        assert_eq!(a.meet(a), a);
        for b in FOUR {
            assert_eq!(a.join(b), b.join(a));
            assert_eq!(a.meet(b), b.meet(a));
            assert_eq!(
                a.meet(b).permits(),
                a.permits() && b.permits(),
                "↓ preserves ∧: {a:?} {b:?}"
            );
            for op in [Evidence::join, Evidence::meet] {
                assert_eq!(op(a, b).negative, a.negative || b.negative);
            }
            for c in FOUR {
                assert_eq!(a.join(b).join(c), a.join(b.join(c)));
                assert_eq!(a.meet(b).meet(c), a.meet(b.meet(c)));
            }
        }
    }
    assert!(Evidence::ALLOW.permits());
    assert!(
        ![Evidence::NEITHER, Evidence::DENY, Evidence::BOTH]
            .iter()
            .any(|e| e.permits())
    );
}

/// The exec table knows only `allow` and `deny`: `every` is no key, so a
/// grant cannot spell every program.  A repeated key adds nothing.
#[test]
fn a_grant_value_spells_no_every_and_a_repeat_adds_nothing() {
    let every = map(vec![(
        "exec",
        map(vec![
            ("every", Value::bool(true)),
            ("allow", Value::list(vec![])),
        ]),
    )]);
    let err = decode_capability_map(&every, "test", &test_ctx("/h")).unwrap_err();
    assert!(err.to_string().contains("every"), "{err}");
    let git = || tagged("name", "git");
    let decode = |allow: Vec<Value>| {
        let exec = map(vec![("exec", map(vec![("allow", Value::list(allow))]))]);
        decode_capability_map(&exec, "test", &test_ctx("/h")).unwrap()
    };
    assert_eq!(decode(vec![git(), git()]), decode(vec![git()]));
}

// ── Joining and extension ─────────────────────────────────────────────────

/// `⊕` is commutative, associative and idempotent on `universe`.
fn semilattice<T: Join + Clone + PartialEq + Debug>(universe: &[T]) {
    for a in universe {
        for b in universe {
            assert_eq!(a.clone().join(b.clone()), b.clone().join(a.clone()));
            for c in universe {
                assert_eq!(
                    a.clone().join(b.clone().join(c.clone())),
                    a.clone().join(b.clone()).join(c.clone())
                );
            }
        }
        assert_eq!(a.clone().join(a.clone()), *a);
    }
}

/// `⊕` is a semilattice on the fs layers and the exec tables, exclusions
/// included.
#[test]
fn join_is_a_semilattice_over_the_prefix_universe() {
    let (_tmp, root) = scratch();
    let prefixes = prefix_universe(&root);
    semilattice(&fs_universe(&prefixes));
    semilattice(&exec_universe(&prefixes));
}

/// An allowance and an exclusion of one key are Both, which `↓` refuses,
/// whichever is joined first.
#[test]
fn joining_an_allowance_and_an_exclusion_is_both() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = Tree::lay(tmp.path(), ["/x/bin"]);
    let x = GrantSpelling::from_path(&tree.path("/x")).unwrap();
    let (allow, deny) = (exec_of(&x), exec_deny_of(&x));
    let inside = trace(tree.path("/x/bin"));
    for joined in [allow.clone().join(deny.clone()), deny.join(allow)] {
        assert_eq!(runs(&joined, &inside), Evidence::BOTH);
        let stack = test_helper::stack([exec_layer(joined)]);
        assert!(!admits(&stack, tree.path("/x/bin")));
    }
}

fn extension(caps: Grant) -> Extension {
    Extension::of(layer(caps))
}

/// An omitted extension axis is the identity; an allowance cannot narrow the base.
#[test]
fn extension_reads_omission_by_role() {
    let a = layer(witness_a());
    assert_eq!(a.clone().extend(extension(Grant::default())), a);
    let positive = extension(Grant {
        exec: Some(ExecTable {
            allow: vec![name("git")],
            ..ExecTable::default()
        }),
        fs: Some(fs_table(&absolute(at("/ral-lattice/tmp")))),
        ..Grant::default()
    });
    let extended = Grant::<Resolved>::root().extend(positive);
    assert!(!extended.is_restrictive(), "{extended:?}");
    let stack = test_helper::stack([extended]);
    assert!(stack.admits_fs(&Baseline::default(), FsOp::Read, &trace(at("/anywhere"))));
}

/// An extension's exclusion still applies when the base omits the axis.
#[test]
fn extension_with_an_exclusion_over_an_omitted_axis_is_every_less_it() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = Tree::lay(tmp.path(), ["/anywhere/else", "/bad/prog", "/secret/f"]);
    let excluding = extension(Grant {
        exec: Some(ExecTable {
            deny: vec![Target::Dir(absolute(tree.path("/bad")))],
            ..ExecTable::default()
        }),
        fs: Some(FsTable {
            deny: vec![absolute(tree.path("/secret"))],
            ..FsTable::default()
        }),
        ..Grant::default()
    });
    let extended = Grant::<Resolved>::root().extend(excluding);
    assert!(extended.is_restrictive());
    assert!((extended.exec()).is_some_and(|r| r.0.allows().any(|a| matches!(a, ExecAllow::Any))));
    let stack = test_helper::stack([extended]);
    assert!(admits(&stack, tree.path("/anywhere/else")));
    assert!(!admits(&stack, tree.path("/bad/prog")));
    for op in [FsOp::Read, FsOp::Write] {
        let baseline = Baseline::default();
        assert!(stack.admits_fs(&baseline, op, &trace(tree.path("/anywhere"))));
        assert!(!stack.admits_fs(&baseline, op, &trace(tree.path("/secret/f"))));
    }
}

/// Extension joins verb sets by union, and the net and gpu vetoes are a baseline.
#[test]
fn extension_unions_verbs_and_keeps_the_net_and_gpu_vetoes() {
    let permits_all = |layer: Grant<Resolved>| {
        let stack = test_helper::stack([layer]);
        every_flag().into_iter().all(|f| stack.permits(f))
    };
    let extended =
        layer(shell_of(&[ShellVerb::Chdir])).extend(extension(shell_of(&[ShellVerb::Detach])));
    assert!(permits_all(extended));
    for verbs in [&[][..], &[ShellVerb::Detach], ShellVerb::VARIANTS] {
        let extended = Grant::<Resolved>::root().extend(extension(shell_of(verbs)));
        assert_eq!(extended, Grant::<Resolved>::root());
        assert!(permits_all(extended));
    }
    let offline = Grant {
        net: Some(Net::Offline),
        ..Grant::default()
    };
    let net = |layer: Grant<Resolved>| test_helper::stack([layer]).net();
    assert_eq!(
        net(Grant::<Resolved>::root().extend(extension(offline.clone()))),
        Some(Net::Offline)
    );
    assert_eq!(
        net(layer(offline).extend(extension(Grant::default()))),
        Some(Net::Offline)
    );
    let withheld = Grant {
        gpu: Some(Gpu::Withheld),
        ..Grant::default()
    };
    let gpu = |layer: Grant<Resolved>| test_helper::stack([layer]).gpu();
    assert_eq!(
        gpu(Grant::<Resolved>::root().extend(extension(withheld.clone()))),
        Some(Gpu::Withheld)
    );
    assert_eq!(
        gpu(layer(withheld).extend(extension(Grant::default()))),
        Some(Gpu::Withheld)
    );
}

/// A base that omits exec but restricts fs, extended with a run allowance by
/// name: the allowance stays beside `every`, so what it names is read, and a
/// file at another real path under the same name still runs.
#[cfg(unix)]
#[test]
fn an_extension_run_allowance_over_an_omitted_exec_reads_what_it_names() {
    let base = with_fs(FsTable {
        read: vec![absolute(at("/work"))],
        ..FsTable::default()
    });
    let extended = base.extend(extension(Grant {
        exec: Some(ExecTable {
            allow: vec![path_key("/ral-lattice/opt/prog")],
            ..ExecTable::default()
        }),
        ..Grant::default()
    }));
    let stack = test_helper::stack([extended]);
    let baseline = Baseline::default();
    assert!(
        stack
            .read(&baseline, &trace(at("/ral-lattice/opt/prog")))
            .is_ok()
    );
    assert!(
        stack
            .read(&baseline, &trace(at("/ral-lattice/opt/other")))
            .is_err()
    );
}

// ── Random policies ───────────────────────────────────────────────────────

use super::exec::tests::Rng;
use crate::environ::EnvVars;

const LAW_DIRS: [&str; 4] = ["/a", "/a/b", "/z", "/Z"];
const LAW_NAMES: [&str; 3] = ["x", "ls", "cat"];
const LAW_FILES: [&str; 6] = ["/a/x", "/a/b/x", "/a/b/c/x", "/z/x", "/q/x", "/Z/x"];

/// The random policies' universe, laid on disk: the directories they name and
/// the files they judge, one of each object the volume holds.  A volume that
/// folds case holds `z` and `Z` as one, and the laws run over that one.
struct Universe {
    _tmp: tempfile::TempDir,
    dirs: Vec<String>,
    files: Vec<String>,
}

impl Universe {
    fn lay() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = LAW_DIRS.map(|dir| format!("{dir}/"));
        let tree = Tree::lay(tmp.path(), dirs.iter().map(String::as_str).chain(LAW_FILES));
        let objects = |spelled: &[&str]| {
            let mut seen = BTreeSet::new();
            let held = spelled.iter().map(|name| tree.at(name));
            held.filter(|path| seen.insert(trace(path).leaf_id()))
                .collect()
        };
        Self {
            dirs: objects(&LAW_DIRS),
            files: objects(&LAW_FILES),
            _tmp: tmp,
        }
    }
}

fn some(rng: &mut Rng, n: usize) -> bool {
    rng.below(n) == 0
}

/// A random exec grant over the universe, and whether its table also holds
/// every program: one time in four where the grant is a policy and not an
/// written extension.
fn rand_exec(u: &Universe, rng: &mut Rng, every_ok: bool) -> Option<(ExecTable, bool)> {
    if some(rng, 3) {
        return None;
    }
    let (mut allow, mut deny) = (Vec::new(), Vec::new());
    // Drawn as allowed, excluded, or both; allowed twice as often.
    let mut add = |rng: &mut Rng, key: Target| {
        let (allowed, excluded) =
            rng.pick(&[(true, false), (true, false), (false, true), (true, true)]);
        if allowed {
            allow.push(key.clone());
        }
        if excluded {
            deny.push(key);
        }
    };
    for d in &u.dirs {
        if some(rng, 3) {
            add(rng, Target::Dir(absolute(d)));
        }
    }
    for f in &u.files {
        if some(rng, 4) {
            add(rng, Target::File(absolute(f)));
        }
    }
    for n in LAW_NAMES {
        if some(rng, 3) {
            add(rng, Target::Name(n.into()));
        }
    }
    Some((ExecTable { allow, deny }, every_ok && some(rng, 4)))
}

fn rand_fs(u: &Universe, rng: &mut Rng) -> Option<FsTable> {
    if some(rng, 3) {
        return None;
    }
    let pick = |rng: &mut Rng, n| {
        (u.dirs.iter())
            .filter(|_| some(rng, n))
            .map(absolute)
            .collect::<Vec<_>>()
    };
    Some(FsTable {
        read: pick(rng, 3),
        write: pick(rng, 3),
        deny: pick(rng, 5),
    })
}

/// The layer of an authored `exec` and `fs`, its exec beside every program
/// where `every`.
fn rand_layer_of(exec: Option<(ExecTable, bool)>, fs: Option<FsTable>) -> Grant<Resolved> {
    let (exec, every) = exec.map_or((None, false), |(grant, every)| (Some(grant), every));
    let layer = layer(Grant {
        exec,
        fs,
        ..Grant::default()
    });
    if every { layer.with_every() } else { layer }
}

fn rand_layer(u: &Universe, rng: &mut Rng) -> Grant<Resolved> {
    rand_layer_of(rand_exec(u, rng, true), rand_fs(u, rng))
}

fn rand_stack(u: &Universe, rng: &mut Rng) -> GrantStack {
    let mut stack = GrantStack::default();
    (0..=rng.below(3)).for_each(|_| stack.push(rand_layer(u, rng)));
    stack
}

fn rand_verbs<V: VariantArray + Ord + Copy>(rng: &mut Rng) -> Option<BTreeSet<V>> {
    (!some(rng, 3)).then(|| {
        V::VARIANTS
            .iter()
            .copied()
            .filter(|_| some(rng, 2))
            .collect()
    })
}

fn exec_permits(stack: &GrantStack, real: &str) -> bool {
    rules(stack.layers()).is_none_or(|r| runs(&r, &trace(real)).permits())
}

/// Law 4 on exec: an allowance never removes authority, an exclusion always
/// wins, and nothing is permitted that neither side supports.
#[test]
fn law_4_extension_invariant_on_exec() {
    let (u, mut rng) = (Universe::lay(), Rng(0x1357_9bdf_2468_ace0));
    for _ in 0..1500 {
        let (base, fragment_exec) = (
            rand_exec(&u, &mut rng, true),
            rand_exec(&u, &mut rng, false),
        );
        let base_layer = rand_layer_of(base.clone(), None);
        let frag = rand_layer_of(fragment_exec.clone(), None);
        let extended = base_layer.clone().extend(Extension::of(frag.clone()));
        for f in &u.files {
            let fe = (frag.exec()).map_or(Evidence::NEITHER, |t| runs(t, &trace(f)));
            let (b, e) = (
                exec_permits(&test_helper::stack([base_layer.clone()]), f),
                exec_permits(&test_helper::stack([extended.clone()]), f),
            );
            let msg = format!("{f}\nbase = {base:?}\nfragment = {fragment_exec:?}");
            if fe.negative {
                assert!(!e, "an exclusion lost: {msg}");
            } else {
                assert!(!b || e, "an allowance removed authority: {msg}");
            }
            assert!(!e || b || fe.positive, "authority from nowhere: {msg}");
        }
    }
}

/// Law 4 on fs, for each op, with no exec in play.
#[test]
fn law_4_extension_invariant_on_fs() {
    let (u, mut rng) = (Universe::lay(), Rng(0x0fed_cba9_8765_4321));
    let baseline = Baseline::default();
    for _ in 0..1500 {
        let (base, frag) = (rand_fs(&u, &mut rng), rand_fs(&u, &mut rng));
        let (base_layer, frag_layer) = (
            rand_layer_of(None, base.clone()),
            rand_layer_of(None, frag.clone()),
        );
        let extended = base_layer.clone().extend(Extension::of(frag_layer.clone()));
        let evidence = |layer: &Grant<Resolved>, op: FsOp, f: &str| {
            let stack = test_helper::stack([layer.clone()]);
            region(&stack, op, &baseline).map(|r| r.evidence(path::Subject::Access(&trace(f))))
        };
        for op in [FsOp::Read, FsOp::Write] {
            for f in &u.files {
                let fe = evidence(&frag_layer, op, f).unwrap_or(Evidence::NEITHER);
                let permits =
                    |layer: &Grant<Resolved>| evidence(layer, op, f).is_none_or(Evidence::permits);
                let (b, e) = (permits(&base_layer), permits(&extended));
                let msg = format!("{f}\nbase = {base:?}\nfragment = {frag:?}");
                if fe.negative {
                    assert!(!e, "an exclusion lost: {msg}");
                } else {
                    assert!(!b || e, "an allowance removed authority: {msg}");
                }
                assert!(!e || b || fe.positive, "authority from nowhere: {msg}");
            }
        }
    }
}

/// Law 4 on the read region with exec present: the run places an extension's
/// exec supplies are reads, and its fs exclusions still win.
#[test]
fn law_4_extension_invariant_on_reads_with_run_places() {
    let (u, mut rng) = (Universe::lay(), Rng(0x0bad_cafe_f00d_5eed));
    let baseline = Baseline::default();
    for _ in 0..1500 {
        let base = rand_layer_of(rand_exec(&u, &mut rng, true), rand_fs(&u, &mut rng));
        let (frag_exec, frag_fs) = (rand_exec(&u, &mut rng, false), rand_fs(&u, &mut rng));
        let frag = rand_layer_of(frag_exec.clone(), frag_fs.clone());
        let extended = base.clone().extend(Extension::of(frag));
        let own = rand_layer_of(frag_exec.clone(), Some(frag_fs.clone().unwrap_or_default()));
        let read = |layer: &Grant<Resolved>, f: &str| {
            region(&test_helper::stack([layer.clone()]), FsOp::Read, &baseline)
                .map_or(Evidence::ALLOW, |r| {
                    r.evidence(path::Subject::Access(&trace(f)))
                })
        };
        for f in &u.files {
            let (fe, b, e) = (
                read(&own, f),
                read(&base, f).permits(),
                read(&extended, f).permits(),
            );
            let msg = format!("{f}\nbase = {base:?}\nfragment = {frag_exec:?} {frag_fs:?}");
            if fe.negative {
                assert!(!e, "an exclusion lost: {msg}");
            } else {
                assert!(!b || e, "an allowance removed authority: {msg}");
            }
            assert!(!e || b || fe.positive, "authority from nowhere: {msg}");
        }
    }
}

/// Law 4 on verbs, net and gpu.
#[test]
fn law_4_extension_invariant_on_verbs_net_and_gpu() {
    let mut rng = Rng(0x2468_ace0_1357_9bdf);
    for _ in 0..500 {
        let caps = |rng: &mut Rng| Grant {
            shell: rand_verbs(rng),
            editor: rand_verbs(rng),
            net: some(rng, 2).then_some(Net::Offline),
            gpu: some(rng, 2).then_some(Gpu::Withheld),
            ..Grant::default()
        };
        let (base, frag) = (caps(&mut rng), caps(&mut rng));
        let extended = layer(base.clone()).extend(Extension::of(layer(frag.clone())));
        let (b, f, e) = (
            test_helper::stack([layer(base)]),
            test_helper::stack([layer(frag.clone())]),
            test_helper::stack([extended]),
        );
        for flag in every_flag() {
            assert!(!b.permits(flag) || e.permits(flag), "{flag:?}");
            let listed = match flag {
                Flag::Editor(v) => frag.editor.as_ref().is_some_and(|s| s.contains(&v)),
                Flag::Shell(v) => frag.shell.as_ref().is_some_and(|s| s.contains(&v)),
            };
            assert!(!e.permits(flag) || b.permits(flag) || listed, "{flag:?}");
        }
        assert!(f.net().is_none() || e.net().is_some());
        assert!(e.net().is_none() || b.net().is_some() || f.net().is_some());
        assert!(f.gpu().is_none() || e.gpu().is_some());
        assert!(e.gpu().is_none() || b.gpu().is_some() || f.gpu().is_some());
    }
}

/// A write allowance through a symlink to `/` is universal: top is decided by
/// where the spelling walks to, as the projection decides it.
// Unix-only: Windows has no `/` to link to.
#[cfg(unix)]
#[test]
fn a_root_reached_through_a_symlink_denotes_top() {
    let (_tmp, root) = scratch();
    std::os::unix::fs::symlink("/", root.join("root-alias")).unwrap();
    std::fs::create_dir(root.join("work")).unwrap();
    let writes_top = |dir: &str| {
        let spelling = GrantSpelling::from_path(&root.join(dir)).unwrap();
        let writing = FsLayer::new([], [allowing(&spelling)], []);
        test_helper::stack([Grant::<Resolved> {
            fs: Some(writing),
            ..Grant::<Resolved>::root()
        }])
        .fs_is_top()
    };
    assert!(writes_top("root-alias"));
    assert!(!writes_top("work"));
}

/// An allowance keeps what its walk passed: a chain's middle link lies on
/// neither the spelling nor the position.
#[cfg(unix)]
#[test]
fn an_allowance_keeps_each_link_its_spelling_passed() {
    let (_tmp, root) = scratch();
    std::fs::create_dir(root.join("target")).unwrap();
    link(&root.join("target"), &root.join("l2"));
    link(&root.join("l2"), &root.join("l1"));
    let allowed = allowing(&GrantSpelling::from_path(&root.join("l1")).unwrap());
    let stack = GrantStack::of_chain(vec![Grant::<Resolved> {
        fs: Some(super::fs::FsLayer::new([allowed.clone()], [], [])),
        ..Grant::<Resolved>::root()
    }]);
    let wire = crate::data::json::to_datum_vec(stack.clone());
    assert_eq!(
        crate::data::json::from_datum_slice::<GrantStack>(&wire).unwrap(),
        stack
    );
    let GrantPath {
        real: Extent::Under { position, passed },
        ..
    } = allowed
    else {
        panic!("a link to a directory is not the root");
    };
    assert_eq!(position.as_path(), root.join("target"));
    let passed: Vec<PathBuf> = passed.iter().map(|p| p.as_path().to_path_buf()).collect();
    assert_eq!(passed, [root.join("l1"), root.join("l2")]);
}

/// Activation reads denotations: an axis that denotes `t` activates nothing.
#[test]
fn activation_is_denotational() {
    let writes_root = FsTable {
        write: vec![absolute("/")],
        ..FsTable::default()
    };
    let top = layer(Grant {
        exec: Some(ExecTable {
            allow: vec![name("git")],
            ..ExecTable::default()
        }),
        fs: Some(writes_root.clone()),
        ..Grant::default()
    })
    .with_every();
    assert!(top.exec().is_some_and(Axis::is_top));
    assert!(top.fs().is_some_and(Axis::is_top));
    assert!(!top.is_restrictive());
    assert!(!test_helper::stack([top]).is_restrictive());
    let excluding = with_exec(ExecTable {
        deny: vec![dir_key("/bad")],
        ..ExecTable::default()
    })
    .with_every();
    assert!(
        excluding.is_restrictive(),
        "an `every` table with exclusions restricts"
    );
    let denying = with_fs(FsTable {
        deny: vec![absolute(at("/bad"))],
        ..writes_root
    });
    assert!(!denying.fs().is_some_and(Axis::is_top));
    assert!(with_exec(ExecTable::default()).is_restrictive());
    assert!(
        layer(Grant {
            net: Some(Net::Offline),
            ..Grant::default()
        })
        .is_restrictive()
    );
    assert!(
        layer(Grant {
            gpu: Some(Gpu::Withheld),
            ..Grant::default()
        })
        .is_restrictive()
    );
}

/// The read judgment agrees with the region of run places after `↓`, and cites
/// an exclusion that applies; law 7 for a host file and for a bundled tool.
#[test]
fn the_read_and_run_judgments_agree_with_their_regions() {
    let (u, mut rng) = (Universe::lay(), Rng(0x9876_5432_10fe_dcba));
    let baseline = Baseline::default();
    for _ in 0..800 {
        let stack = rand_stack(&u, &mut rng);
        let full = region(&stack, FsOp::Read, &baseline);
        for f in &u.files {
            let access = trace(f);
            let subject = path::Subject::Access(&access);
            let read = stack.read(&baseline, &access);
            let want = full.as_ref().is_none_or(|r| r.evidence(subject).permits());
            assert_eq!(read.is_ok(), want, "{f}\nstack = {stack:?}");
            if let Err(Withheld::Excluded { scope, matched_by }) = &read {
                use super::table::Denies;
                assert_eq!(
                    scope.matches(subject),
                    Some(*matched_by),
                    "{scope:?} does not hold {f} as cited"
                );
            }
            let runs = stack.admit(&baseline, file(f)).is_ok();
            assert_eq!(
                runs,
                exec_permits(&stack, f) && want,
                "{f}\nstack = {stack:?}"
            );
        }
        let ls = || Program::Tool("ls");
        let tool = stack.admit(&baseline, ls()).is_ok();
        let tool_exec =
            rules(stack.layers()).is_none_or(|r| r.0.evidence(Subject::Tool("ls")).permits());
        assert_eq!(tool, tool_exec, "stack = {stack:?}");
    }
}

/// Law 8: whatever the stack lets be written, it lets be read.
#[test]
fn law_8_writing_reads() {
    let (u, mut rng) = (Universe::lay(), Rng(0x0bad_cafe_f00d_1234));
    let baseline = Baseline::default();
    for _ in 0..1000 {
        let stack = rand_stack(&u, &mut rng);
        for f in &u.files {
            let access = trace(f);
            assert!(
                stack.write(&baseline, &access).is_err() || stack.read(&baseline, &access).is_ok(),
                "{f}\nstack = {stack:?}"
            );
        }
    }
}

/// Law 10: pushing a layer permits nothing the stack did not, for running,
/// reading and writing alike.
#[test]
fn law_10_restriction_attenuates() {
    let (u, mut rng) = (Universe::lay(), Rng(0x5555_aaaa_3333_cccc));
    let baseline = Baseline::default();
    for _ in 0..1000 {
        let stack = rand_stack(&u, &mut rng);
        let mut pushed = stack.clone();
        pushed.push(rand_layer(&u, &mut rng));
        for f in &u.files {
            let access = trace(f);
            let msg = format!("{f}\nstack = {stack:?}\npushed = {pushed:?}");
            assert!(
                pushed.admit(&baseline, file(f)).is_err()
                    || stack.admit(&baseline, file(f)).is_ok(),
                "run {msg}"
            );
            assert!(
                pushed.read(&baseline, &access).is_err() || stack.read(&baseline, &access).is_ok(),
                "read {msg}"
            );
            assert!(
                pushed.write(&baseline, &access).is_err()
                    || stack.write(&baseline, &access).is_ok(),
                "write {msg}"
            );
        }
    }
}

/// Under a ceiling that reads nothing and omits exec, a nested layer allowing
/// `File(s)` makes `s` neither readable nor runnable.
#[test]
fn a_nested_run_allowance_cannot_make_what_the_ceiling_withholds_readable() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = Tree::lay(tmp.path(), ["/opt/prog"]);
    let prog = tree.path("/opt/prog");
    let mut stack = test_helper::stack([with_fs(FsTable::default())]);
    stack.push(with_exec(ExecTable {
        allow: vec![Target::File(absolute(&prog))],
        ..ExecTable::default()
    }));
    let baseline = Baseline::default();
    assert!(stack.read(&baseline, &trace(&prog)).is_err());
    assert!(stack.admit(&baseline, file(&prog)).is_err());
}

/// A bundled tool runs wherever exec permits it and no fs exclusion covers
/// ral's binary; an exec exclusion of ral leaves it alone.
#[test]
fn a_bundled_tool_reads_ral_s_binary() {
    crate::authority::sandbox::pin();
    let Some(own) = crate::authority::sandbox::reexec::own_binary() else {
        return;
    };
    let baseline = Baseline::default().with_images(Some(own), vec![]);
    let stack = |fs: FsTable| test_helper::stack([with_fs(fs)]);
    let tool = |s: &GrantStack| s.admit(&baseline, Program::Tool("ls")).is_ok();
    let own_file = absolute(own.real().as_path());
    let own_dir = absolute(own.real().as_path().parent().unwrap());
    let excluding = stack(FsTable {
        read: vec![absolute("/")],
        deny: vec![own_dir.clone()],
        ..FsTable::default()
    });
    assert!(!tool(&excluding));
    assert!(
        tool(&stack(FsTable::default())),
        "an fs that merely does not read ral's binary refuses nothing"
    );
    if crate::uutils::bundled_name("ls".as_ref()).is_none() {
        return;
    }
    let exec = ExecTable {
        allow: vec![name("ls")],
        deny: vec![Target::File(own_file), Target::Dir(own_dir)],
    };
    assert!(
        tool(&test_helper::stack([with_exec(exec)])),
        "an exec exclusion of ral's binary leaves a bundled tool alone"
    );
}

/// A bundled tool reads ral's binary, so an fs deny of that file under another
/// name — a hard link beside it — refuses the tool: the exclusion holds the
/// object, not the spelling.
#[cfg(unix)]
#[test]
fn a_bundled_tool_is_refused_when_ral_s_binary_is_denied_through_a_hard_link() {
    crate::authority::sandbox::pin();
    let Some(own) = crate::authority::sandbox::reexec::own_binary() else {
        return;
    };
    let beside = tempfile::tempdir_in(own.real().as_path().parent().unwrap()).unwrap();
    let link = beside.path().join("ral-linked");
    if std::fs::hard_link(own.real().as_path(), &link).is_err() {
        eprintln!("skip: ral's binary cannot be hard-linked beside itself here");
        return;
    }
    let baseline = Baseline::default().with_images(Some(own), vec![]);
    let tool = |fs: FsTable| {
        let stack = test_helper::stack([with_fs(fs)]);
        stack.admit(&baseline, Program::Tool("ls")).is_ok()
    };
    assert!(
        !tool(FsTable {
            read: vec![absolute("/")],
            deny: vec![absolute(&link)],
            ..FsTable::default()
        }),
        "the binary is denied under the link's name"
    );
    assert!(
        tool(FsTable {
            read: vec![absolute("/")],
            ..FsTable::default()
        }),
        "and the link alone, undenied, refuses nothing"
    );
}

/// `dir /` runs every program beneath it, narrowed by what it meets, and runs
/// no bundled tool; alone it reads what it runs (law 7) with no fs grant.
#[test]
fn a_root_directory_runs_files_not_tools_and_reads_what_it_runs() {
    let (_tmp, root) = scratch();
    for dir in ["opt", "usr/bin"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
        std::fs::write(root.join(dir).join("t"), "").unwrap();
    }
    let (opt_t, bin_t) = (root.join("opt/t"), root.join("usr/bin/t"));
    let baseline = Baseline::default();
    let program = |p: &Path| Program::File {
        located: Box::new(test_helper::located(p)),
        arg0: p.to_path_buf(),
    };
    let under_root = Target::Dir(absolute("/"));
    let runs_anywhere = with_exec(ExecTable {
        allow: vec![under_root.clone()],
        ..ExecTable::default()
    });
    let runs_in_opt = with_exec(ExecTable {
        allow: vec![Target::Dir(absolute(root.join("opt")))],
        ..ExecTable::default()
    });

    let met = test_helper::stack([runs_anywhere.clone(), runs_in_opt]);
    assert!(met.admit(&baseline, program(&opt_t)).is_ok());
    assert!(met.admit(&baseline, program(&bin_t)).is_err());

    let alone = test_helper::stack([runs_anywhere]);
    assert!(alone.admit(&baseline, program(&bin_t)).is_ok());
    assert!(alone.admit(&baseline, Program::Tool("ls")).is_err());

    let reads_only_what_it_runs = test_helper::stack([layer(Grant {
        exec: Some(ExecTable {
            allow: vec![under_root],
            ..ExecTable::default()
        }),
        fs: Some(FsTable::default()),
        ..Grant::default()
    })]);
    assert!(
        reads_only_what_it_runs
            .read(&baseline, &trace(&bin_t))
            .is_ok()
    );
}

/// The root spelling is the allowance everywhere on every host, made with no
/// walk; as an exclusion it is refused.
#[test]
fn the_root_key_resolves_with_no_walk() {
    let fs = |list: &str| {
        let root = Value::list(vec![tagged("absolute", "/")]);
        map(vec![("fs", map(vec![(list, root)]))])
    };
    let ctx = test_ctx("/h");
    let before = crate::test_access::walk_steps();
    let read = decode_capability_map(&fs("read"), "test", &ctx).unwrap();
    assert_eq!(crate::test_access::walk_steps(), before);
    let reads: Vec<_> = read
        .fs()
        .unwrap()
        .allows(FsOp::Read)
        .map(|prefix| &prefix.real)
        .collect();
    assert_eq!(reads, [&Extent::Everywhere]);
    assert!(decode_capability_map(&fs("deny"), "test", &ctx).is_err());
}

/// Opening the root counts as a walk even without component steps.
#[cfg(unix)]
#[test]
fn a_walk_of_the_root_is_counted() {
    let root = crate::path::LexicalPath::absolute(std::path::Path::new("/")).unwrap();
    let before = crate::test_access::walk_steps();
    drop(crate::path::walk(&root, crate::path::LeafMode::Follow).unwrap());
    assert!(crate::test_access::walk_steps() > before);
}

// ── The grant stack as data ─────────────────────────────────────────────────

mod datum {
    use super::super::exec::{ExecAllow, Veto};
    use super::super::fs::FsLayer;
    use super::*;
    use crate::data::FOValue;
    use crate::data::datum::{Datum, record_map, tag};
    use crate::fact::{DecodeCause, DecodeFailure, Projection};
    use crate::test_helper::{decode_error, round_trip};
    use std::ffi::OsString;

    /// A layer wire form, every axis absent but `axis`, which holds `value`.
    fn layer_wire(axis: &str, value: FOValue) -> FOValue {
        record_map(vec![(axis.into(), value)])
    }

    #[test]
    fn a_grant_stack_of_chains_round_trips() {
        let secret = GrantSpelling::from_path(&at("/both/secret")).unwrap();
        let read = allowing(&GrantSpelling::from_path(&at("/read-only")).unwrap());
        let both = allowing(&GrantSpelling::from_path(&at("/both")).unwrap());
        let populated = GrantStack::of_chain(vec![Grant::<Resolved> {
            fs: Some(FsLayer::new(
                [read, both.clone()],
                [both],
                [excluding(&secret)],
            )),
            exec: Some(ExecRules::new(
                [ExecAllow::Tool("cat".into())],
                [super::super::exec::ExecDeny::Name(Veto::of("Git"))],
            )),
            editor: Some([EditorVerb::Read].into()),
            shell: Some([ShellVerb::Chdir].into()),
            ..Grant::<Resolved>::root()
        }]);
        let offline = Grant::<Resolved> {
            net: Some(Net::Offline),
            gpu: Some(Gpu::Withheld),
            ..Grant::<Resolved>::root()
        };
        let chains = populated.clone().meet(GrantStack::of_chain(vec![offline]));
        for stack in [GrantStack::root(), populated, chains] {
            round_trip(&stack);
        }
    }

    #[test]
    fn a_prefix_both_read_and_written_decodes_as_written() {
        let prefix = allowing(&GrantSpelling::from_path(&at("/work")).unwrap());
        let fs = record_map(vec![
            ("read".into(), vec![prefix.clone()].encode()),
            ("write".into(), vec![prefix.clone()].encode()),
            ("denies".into(), Vec::<GrantPath<Excluded>>::new().encode()),
        ]);
        let written = GrantStack::of_chain(vec![Grant::<Resolved> {
            fs: Some(FsLayer::new([], [prefix], [])),
            ..Grant::<Resolved>::root()
        }]);
        let wire = vec![vec![layer_wire("fs", fs)]].encode();
        assert_eq!(GrantStack::decode(&wire), Ok(written));
    }

    #[test]
    fn duplicate_fs_denies_are_refused_at_the_repeated_index() {
        let deny = excluding(&GrantSpelling::from_path(&at("/secret")).unwrap());
        let fs = record_map(vec![
            ("read".into(), Vec::<FOValue>::new().encode()),
            ("write".into(), Vec::<FOValue>::new().encode()),
            ("denies".into(), vec![deny.clone(), deny].encode()),
        ]);
        assert_eq!(
            decode_error::<Grant<Resolved>>(&layer_wire("fs", fs)),
            DecodeFailure::new(DecodeCause::DuplicateElement)
                .index(1usize.into())
                .field("denies")
                .field("fs")
        );
    }

    #[test]
    fn an_fs_position_that_is_not_one_is_refused_where_it_sits() {
        let under = tag(
            "under",
            Some(record_map(vec![
                ("position".into(), OsString::from("relative").encode()),
                (
                    "passed".into(),
                    Vec::<crate::path::RealPath>::new().encode(),
                ),
            ])),
        );
        let prefix = GrantPath {
            written: GrantSpelling::from_surface("relative"),
            real: under,
        };
        let fs = record_map(vec![
            ("read".into(), Vec::<FOValue>::new().encode()),
            ("write".into(), vec![prefix].encode()),
            ("denies".into(), Vec::<FOValue>::new().encode()),
        ]);
        let failure = GrantStack::decode(&vec![vec![layer_wire("fs", fs)]].encode()).unwrap_err();
        assert_eq!(
            failure.path,
            [
                Projection::Index(0usize.into()),
                Projection::Index(0usize.into()),
                Projection::Field("fs".into()),
                Projection::Field("write".into()),
                Projection::Index(0usize.into()),
                Projection::Field("real".into()),
                Projection::Payload("under".into()),
                Projection::Field("position".into()),
            ]
        );
        assert!(matches!(*failure.cause, DecodeCause::Path { .. }));
    }

    #[test]
    fn an_exec_file_position_that_is_not_one_is_refused_where_it_sits() {
        let file = tag(
            "file",
            Some(record_map(vec![
                (
                    "written".into(),
                    GrantSpelling::from_surface("relative").encode(),
                ),
                ("real".into(), OsString::from("relative").encode()),
                ("found-as".into(), Option::<String>::None.encode()),
            ])),
        );
        let exec = record_map(vec![
            ("allows".into(), vec![file].encode()),
            ("denies".into(), Vec::<FOValue>::new().encode()),
        ]);
        let failure =
            GrantStack::decode(&vec![vec![layer_wire("exec", exec)]].encode()).unwrap_err();
        assert_eq!(
            failure.path,
            [
                Projection::Index(0usize.into()),
                Projection::Index(0usize.into()),
                Projection::Field("exec".into()),
                Projection::Field("allows".into()),
                Projection::Index(0usize.into()),
                Projection::Payload("file".into()),
                Projection::Field("real".into()),
            ]
        );
        assert!(matches!(*failure.cause, DecodeCause::Path { .. }));
    }

    #[test]
    fn an_unknown_field_is_refused_on_a_layer_and_on_each_axis() {
        let extra = |mut value: FOValue| {
            let FOValue::Map { entries } = &mut value else {
                unreachable!("a record")
            };
            entries.push(("unknown".into(), FOValue::Unit));
            value
        };
        let none = || Vec::<FOValue>::new().encode();
        let layers = [
            layer_wire(
                "exec",
                extra(record_map(vec![
                    ("allows".into(), none()),
                    ("denies".into(), none()),
                ])),
            ),
            layer_wire(
                "fs",
                extra(record_map(vec![
                    ("read".into(), none()),
                    ("write".into(), none()),
                    ("denies".into(), none()),
                ])),
            ),
            extra(Grant::<Resolved>::root().encode()),
        ];
        for layer in layers {
            let failure = GrantStack::decode(&vec![vec![layer]].encode()).unwrap_err();
            assert!(
                matches!(
                    failure.cause.as_ref(),
                    DecodeCause::UnknownField { field, .. } if field == "unknown"
                ),
                "{failure:?}"
            );
        }
    }

    #[test]
    fn duplicate_fields_are_refused_at_the_layer_and_axis_paths() {
        let list = Vec::<FOValue>::new().encode();
        let exec = layer_wire(
            "exec",
            record_map(vec![
                ("allows".into(), list.clone()),
                ("denies".into(), list.clone()),
                ("allows".into(), list.clone()),
            ]),
        );
        let fs = layer_wire(
            "fs",
            record_map(vec![
                ("read".into(), list.clone()),
                ("write".into(), list.clone()),
                ("denies".into(), list.clone()),
                ("read".into(), list),
            ]),
        );
        let net = record_map(vec![("net".into(), Net::Offline.encode()); 2]);
        for (layer, field, axis) in [
            (net, "net", None),
            (exec, "allows", Some("exec")),
            (fs, "read", Some("fs")),
        ] {
            let error = DecodeFailure::new(DecodeCause::DuplicateField(field.into()));
            let error = match axis {
                Some(axis) => error.field(axis),
                None => error,
            };
            let wire = vec![vec![layer]].encode();
            assert_eq!(
                decode_error::<GrantStack>(&wire),
                error.index(0usize.into()).index(0usize.into())
            );
        }
    }

    /// The key is the name's fold, derived where the veto lands.
    #[test]
    fn a_veto_crosses_as_its_name_and_derives_its_key_again() {
        let veto = Veto::of("Git");
        let wire = veto.clone().encode();
        assert_eq!(wire, "Git".to_owned().encode());
        let back = round_trip(&veto);
        assert_eq!(back.key(), crate::path::command_name_key("Git"));
    }
}
