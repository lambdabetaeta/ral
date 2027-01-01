//! Decode written grants. The checker has refused what is no grant by its type.

use crate::authority::grant::freeze::GrantResolver;
use crate::authority::grant::value::Grant;
use crate::authority::policy::Layer;
use crate::data::FOValue;
use crate::data::datum::Datum;
use crate::error::Error;
use crate::fact::{InvalidCause, InvalidFailure};
use crate::shell::runtime::Value;

/// A written grant read from first-order data.
///
/// # Errors
/// An [`Error`] naming where the data is not a grant.
pub fn read_grant(value: &FOValue, err_prefix: &str) -> Result<Grant, Error> {
    Grant::decode(value).map_err(|failure| {
        let invalid = InvalidFailure::decoding(err_prefix.into(), failure);
        Error::new(invalid)
    })
}

/// A capability file's value as the grant it states: `()` states none.
///
/// # Errors
/// As [`read_grant`].
pub fn read_profile(value: &FOValue, err_prefix: &str) -> Result<Grant, Error> {
    match value {
        FOValue::Unit => Ok(Grant::default()),
        value => read_grant(value, err_prefix),
    }
}

/// Read and resolve a grant in the receiving shell's environment.
///
/// # Errors
/// As [`read_grant`] and [`Grant::resolve`]. Blocks and handles are refused.
pub(crate) fn decode_capability_map(
    value: &Value,
    err_prefix: &str,
    resolver: &GrantResolver,
) -> Result<Layer, Error> {
    let data = FOValue::try_from(value)
        .map_err(|opaque| Error::invalid(err_prefix, InvalidCause::NonData(opaque)))?;
    read_grant(&data, err_prefix)?.resolve(err_prefix, resolver)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::grant::freeze::PathBase;
    use crate::authority::grant::name_rules;
    use crate::authority::grant::value::listed;
    use crate::authority::policy::FsAllow;
    #[cfg(unix)]
    use crate::authority::policy::{Baseline, EditorVerb, ExecDenial, Program, Withheld};
    use crate::authority::policy::{
        ExecAllow, ExecDeny, ExecRules, Extent, FsLayer, FsOp, GrantPath, Rewritable, Rule, Veto,
    };
    use crate::environ::EnvVars;
    use crate::fact::Reason;
    use crate::path::{Excluded, SearchPath, Trace, utf8};
    #[cfg(unix)]
    use crate::test_helper::{located, stack, trace};
    use crate::typecheck::table::{GRANT, KeyRule, Table};
    use std::path::Path;
    #[cfg(unix)]
    use std::path::PathBuf;

    #[cfg(unix)]
    fn bare(label: &str) -> Value {
        Value::variant(label, None)
    }

    fn tagged(label: &str, payload: &str) -> Value {
        Value::variant(label, Some(Value::string(payload)))
    }

    fn absolute(path: impl AsRef<Path>) -> Value {
        tagged("absolute", utf8(path.as_ref()).unwrap())
    }

    fn dir(inner: Value) -> Value {
        Value::variant("dir", Some(inner))
    }

    fn rec<const N: usize>(entries: [(&str, Value); N]) -> Value {
        Value::map(entries.map(|(k, v)| (k.to_string(), v)))
    }

    fn list<const N: usize>(items: [Value; N]) -> Value {
        Value::list(items.into())
    }

    /// `[side: [key: [items]]]`
    fn on<const N: usize>(side: &str, key: &str, items: [Value; N]) -> Value {
        rec([(side, rec([(key, list(items))]))])
    }

    fn resolver_at(cwd: &Path, env: &[(&str, &Path)]) -> GrantResolver {
        let env = env.iter().map(|(k, v)| (*k, utf8(v).unwrap()));
        GrantResolver::at(
            EnvVars::from_pairs(env).unwrap(),
            crate::path::CwdPath::new(cwd.to_path_buf()).expect("a fixture cwd is absolute"),
        )
    }

    /// At `/work` with home `/h`, on a drive under Windows.
    fn decode(value: &Value) -> Result<Layer, Error> {
        let (home, cwd) = if cfg!(windows) {
            (r"C:\h", r"C:\work")
        } else {
            ("/h", "/work")
        };
        let resolver = resolver_at(Path::new(cwd), &[("HOME", Path::new(home))]);
        decode_capability_map(value, "test", &resolver)
    }

    /// A tempdir, the real path of its root, and `value` decoded there.
    #[cfg(unix)]
    fn tree() -> (crate::own::TestDir, PathBuf) {
        let tmp = crate::own::OwnDir::for_test("decode").unwrap();
        let root = crate::test_helper::real(tmp.path()).as_path().to_path_buf();
        (tmp, root)
    }

    #[cfg(unix)]
    fn decode_in(root: &Path, value: &Value) -> Result<Layer, Error> {
        decode_capability_map(value, "test", &resolver_at(root, &[("HOME", root)]))
    }

    /// An executable file `name` in the directory `bin`, made if absent.
    fn executable(bin: &Path, name: &str) {
        std::fs::create_dir_all(bin).unwrap();
        let file = bin.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&file, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, PermissionsExt::from_mode(0o755)).unwrap();
        }
    }

    fn vetoes(rules: &ExecRules, name: &str) -> bool {
        let veto = ExecDeny::Name(Veto::of(name));
        rules.0.denies().any(|deny| *deny == veto)
    }

    // ── refusals ──

    /// A host-sent grant is refused at the offending place, both for rules its types
    /// cannot state and for any other misfit.
    #[test]
    fn a_refusal_names_its_place_and_its_cause() {
        for (value, side, says) in [
            (
                on("allow", "run", [dir(tagged("cwd", "/x"))]),
                "allow",
                "field \"run\": element 0: tag \"dir\": tag \"cwd\": `` `cwd `` takes a relative path, not /x; for /x write `` `absolute /x ``",
            ),
            (
                rec([("deny", rec([("net", Value::bool(true))]))]),
                "deny",
                "field \"net\": expected a list, got the boolean true",
            ),
        ] {
            let refused = decode(&value).unwrap_err();
            assert_eq!(refused.describe(), format!("test: field {side:?}: {says}"));
        }
    }

    /// A grant takes a string as it is, so a `~` or `xdg:` head would name a
    /// folder under the cwd and lift a protection: every key refuses it.
    #[test]
    fn a_quoted_abbreviation_is_refused_under_every_key() {
        for (path, place) in [("~/.ssh", "`home .ssh"), ("xdg:config/x", "`xdg-config x")] {
            for tag in ["absolute", "cwd"] {
                for (side, key) in [
                    ("allow", "read"),
                    ("allow", "write"),
                    ("deny", "read"),
                    ("deny", "write"),
                ] {
                    let refused = decode(&on(side, key, [tagged(tag, path)])).unwrap_err();
                    assert!(refused.describe().contains(place), "{key} {tag}: {refused}");
                }
                for key in ["allow", "deny"] {
                    for target in [tagged(tag, path), dir(tagged(tag, path))] {
                        let refused = decode(&on(key, "run", [target])).unwrap_err();
                        assert!(refused.describe().contains(place), "{key} {tag}: {refused}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_name_is_bare() {
        for name in [
            "./tool",
            "/bin/sh",
            "~",
            "xdg:bin",
            r"~\x",
            "..",
            "",
            "C:tool.exe",
            r"a\b",
        ] {
            let refused = decode(&on("allow", "run", [tagged("name", name)])).unwrap_err();
            assert!(
                refused.describe().contains("bare command name"),
                "{name}: {refused}"
            );
        }
    }

    #[test]
    fn a_directory_is_no_exec_file() {
        let tmp = tempfile::tempdir().unwrap();
        for (path, why) in [
            (tmp.path(), "is a directory"),
            (Path::new("/"), "is the filesystem root, a directory"),
        ] {
            let refused = decode(&on("allow", "run", [absolute(path)])).unwrap_err();
            assert!(refused.describe().contains(why), "{refused}");
            let advice = refused.reason.advice().concat();
            assert!(advice.contains("`dir"), "{advice}");
        }
    }

    /// Each key `grant` declares, at each depth, is one that `Grant` writes and
    /// reads back, and a key none declares is refused in its table's words.
    #[test]
    fn decode_knows_the_keys_grant_declares() {
        use crate::authority::grant::value::{AnyWord, Item, Side, Target};
        fn keys(value: &Value) -> Vec<&str> {
            let keys = value.as_map("test").unwrap().keys();
            keys.map(AsRef::as_ref).collect()
        }
        fn offered(table: &Table) -> Vec<&'static str> {
            let mut labels = table.offered();
            labels.sort_unstable();
            labels
        }
        let path = || listed([PathBase::Cwd.path(".")]);
        let side = |program: &str| Side {
            read: path(),
            write: path(),
            run: listed([Target::Name(program.into())]),
            net: Some(vec![Item::Any]),
            env: listed([]),
            gpu: Some(vec![AnyWord::Any]),
            editor: listed([]),
            shell: listed([]),
        };
        let grant = Grant {
            allow: side("git"),
            deny: side("sh"),
        };
        let written = Value::from(grant.encode());
        assert!(decode(&written).is_ok());
        let table = &GRANT;
        assert_eq!(keys(&written), offered(table));
        let unknown = |value: &Value, table: &Table| {
            let refused = decode(value).unwrap_err().reason;
            let why = table.unknown_key("bogus");
            assert!(matches!(refused, Reason::Invalid(f) if f.detail.cause == why.into()));
        };
        unknown(&rec([("bogus", Value::UNIT)]), table);
        for key in table.keys {
            if let KeyRule::Table(inner) = &key.holds {
                let nested = written.as_map("test").unwrap().get(key.label).unwrap();
                assert_eq!(keys(nested), offered(inner), "{}", key.label);
                unknown(&on(key.label, "bogus", []), inner);
            }
        }
    }

    // ── exec ──

    #[test]
    fn a_denial_alone_admits_every_program_less_its_exclusions() {
        let any = |rules: &ExecRules| rules.0.allows().any(|a| *a == ExecAllow::Any);
        let veto = on("deny", "run", [tagged("name", "ral-no-such-tool")]);
        assert!(any(&decode(&veto).unwrap().run));
        let grant = read_grant(&FOValue::try_from(&veto).unwrap(), "test").unwrap();
        let resolver = resolver_at(&std::env::temp_dir(), &[]);
        let extension = grant.resolve_extension("test", &resolver).unwrap();
        let carved = Layer::root().extend(extension);
        let rules = &carved.run;
        assert!(any(rules) && vetoes(rules, "ral-no-such-tool"), "{rules:?}");
        assert!(carved.files.is_any());
    }

    /// A name in both lists is allowed and vetoed, and the veto refuses.
    #[test]
    fn a_target_in_both_lists_is_both() {
        let both = || list([tagged("name", "ls")]);
        let value = rec([
            ("allow", rec([("run", both())])),
            ("deny", rec([("run", both())])),
        ]);
        let layer = decode(&value).unwrap();
        let rules = layer.run;
        assert!(rules.0.allows().next().is_some(), "{rules:?}");
        assert!(vetoes(&rules, "ls"), "{rules:?}");
    }

    /// A bare name is a tool the platform bundles, else the file the `PATH`
    /// finds, else no allowance; whichever, it is a veto.
    #[test]
    fn a_name_is_a_bundled_tool_a_found_file_or_no_allowance() {
        let tmp = tempfile::tempdir().unwrap();
        executable(tmp.path(), "zz-found");
        let path = &SearchPath::of(tmp.path(), None);
        let kind = |name: &str, unix_available| {
            let deny =
                name_rules::<Excluded>(name, path, unix_available, &Rewritable::default()).unwrap();
            let veto = ExecDeny::Name(Veto::of(name));
            let mut denied = deny.iter();
            assert!(
                denied.any(|rule| matches!(rule, Rule::Deny(d) if **d == veto)),
                "{name}: {deny:?}"
            );
            match &name_rules::<Trace>(name, path, unix_available, &Rewritable::default()).unwrap()
                [..]
            {
                [] => "nothing",
                [Rule::Allow(ExecAllow::Tool(tool))] if tool == name => "a tool",
                [
                    Rule::Allow(ExecAllow::File {
                        found_as: Some(found),
                        ..
                    }),
                ] if found == name => "a file",
                other => panic!("{name}: {other:?}"),
            }
        };
        for unix_available in [true, false] {
            assert_eq!(kind("zz-found", unix_available), "a file");
            assert_eq!(kind("zz-lost", unix_available), "nothing");
        }
        #[cfg(feature = "coreutils")]
        {
            assert_eq!(kind("ls", false), "a tool");
            for name in crate::uutils::COREUTILS_UNIX_ONLY_TOOLS {
                assert_eq!(kind(name, false), "nothing", "{name}");
            }
        }
    }

    /// A name is resolved where it is decoded, on the `PATH` of the decoding
    /// env, as `` `dir `path `` is: no later `PATH` redirects it, and a name
    /// found nowhere keeps its veto, whatever file bears the name.
    #[cfg(unix)]
    #[test]
    fn a_name_found_at_decode_is_not_redirected_and_a_lost_name_keeps_its_veto() {
        let (_tmp, root) = tree();
        let (first, later) = (root.join("first"), root.join("later"));
        for (bin, name) in [(&first, "git"), (&later, "git"), (&later, "zz-lost")] {
            executable(bin, name);
        }
        let grant = |allow| {
            let deny = list([tagged("name", "zz-lost")]);
            let value = rec([
                ("allow", rec([("run", list([allow]))])),
                ("deny", rec([("run", deny)])),
            ]);
            let resolver = resolver_at(&root, &[("PATH", &first)]);
            stack([decode_capability_map(&value, "test", &resolver).unwrap()])
        };
        for allow in [tagged("name", "git"), dir(bare("path"))] {
            let grants = grant(allow);
            let admit = |at: PathBuf| {
                let program = Program::File {
                    located: Box::new(located(&at)),
                    arg0: at,
                };
                grants.admit(&Baseline::default(), program).map(drop)
            };
            assert!(admit(first.join("git")).is_ok());
            assert!(matches!(
                admit(later.join("git")),
                Err(ExecDenial::Run(Withheld::MissingAllowance))
            ));
            assert!(matches!(
                admit(later.join("zz-lost")),
                Err(ExecDenial::Run(Withheld::Excluded { scope, .. }))
                    if *scope == ExecDeny::Name(Veto::of("zz-lost"))
            ));
        }
    }

    // ── places ──

    #[cfg(unix)]
    #[test]
    fn places_resolve_against_their_base_and_lists_are_sets() {
        let cwd = || tagged("cwd", "src");
        let value = rec([
            (
                "allow",
                rec([
                    ("read", list([cwd(), cwd(), tagged("home", ".cache")])),
                    ("run", list([cwd(), dir(tagged("absolute", "/opt"))])),
                    ("editor", list([bare("read"), bare("tui")])),
                    ("shell", list([])),
                ]),
            ),
            ("deny", rec([("net", list([bare("any")]))])),
        ]);
        let layer = decode(&value).unwrap();
        let read = layer.files.allows(FsOp::Read);
        assert_eq!(
            read.filter_map(FsAllow::stated)
                .map(|place| place.written.as_str())
                .collect::<Vec<_>>(),
            ["/h/.cache", "/work/src"]
        );
        let programs = layer.run.0.allows().map(|allow| match allow {
            ExecAllow::Dir(dir) => format!("dir {}", dir.written.as_str()),
            ExecAllow::File { file, .. } => file.written.as_str().to_owned(),
            other => panic!("{other:?}"),
        });
        assert_eq!(programs.collect::<Vec<_>>(), ["dir /opt", "/work/src"]);
        let written = layer.written();
        assert!(written.deny.net.is_some());
        assert_eq!(
            written.allow.editor,
            listed([EditorVerb::Read, EditorVerb::Tui])
        );
        assert_eq!(written.allow.shell, listed([]));
    }

    /// An empty table, or one of places dead on this host, admits nothing: it
    /// is a layer, never the lack of one.
    #[test]
    fn a_table_of_no_live_place_admits_nothing() {
        let foreign = if cfg!(windows) { "/x" } else { r"C:\x" };
        for value in [
            on("allow", "read", [tagged("absolute", foreign)]),
            on("allow", "read", []),
        ] {
            assert_eq!(decode(&value).unwrap().files, FsLayer::default());
        }
        let layer = decode(&on("allow", "run", [])).unwrap();
        assert_eq!(layer.run.0.allows().count(), 0);
    }

    /// The root allowed is everywhere, on every host, made with no walk; denied,
    /// by its name or through a link, it is refused, as it would exclude every
    /// path.
    #[test]
    fn the_root_is_everywhere_and_no_exclusion() {
        let root = || tagged("absolute", "/");
        let everywhere = GrantPath::everywhere();
        let before = crate::test_access::walk_steps();
        let layer = decode(&on("allow", "read", [root()])).unwrap();
        assert_eq!(crate::test_access::walk_steps(), before);
        #[cfg(unix)]
        {
            drop(located("/"));
            let after = crate::test_access::walk_steps();
            assert!(after > before, "control: a walk of `/` is counted");
        }
        let reads: Vec<_> = (layer.files.allows(FsOp::Read))
            .filter_map(FsAllow::stated)
            .map(|prefix| &prefix.real)
            .collect();
        assert_eq!(reads, [&Extent::default()]);
        assert!(
            layer
                .files
                .allows(FsOp::Read)
                .any(|a| *a == FsAllow::Prefix(everywhere.clone()))
        );
        let layer = decode(&on("allow", "run", [dir(root())])).unwrap();
        let everywhere = ExecAllow::Dir(GrantPath::everywhere());
        assert!(layer.run.0.allows().any(|a| *a == everywhere));
        for deny in [
            on("deny", "read", [root()]),
            on("deny", "run", [dir(root())]),
        ] {
            let refused = decode(&deny).unwrap_err();
            assert!(refused.describe().contains("filesystem root"), "{refused}");
        }
        #[cfg(unix)]
        {
            let (_tmp, tree) = tree();
            std::os::unix::fs::symlink("/", tree.join("alias")).unwrap();
            let deny = on("deny", "read", [absolute(tree.join("alias"))]);
            let refused = decode_in(&tree, &deny).unwrap_err();
            assert!(refused.describe().contains("filesystem root"), "{refused}");
        }
    }

    /// A deny that leads into a directory the user cannot search is refused,
    /// naming it; one of the directory holds what lies beneath it.
    #[cfg(unix)]
    #[test]
    fn a_deny_within_an_unreadable_directory_is_refused_and_one_of_it_holds_beneath() {
        use std::os::unix::fs::PermissionsExt;
        if rustix::process::geteuid().is_root() {
            eprintln!("skip: root enters every directory");
            return;
        }
        let (_tmp, root) = tree();
        let locked = root.join("locked");
        let secret = locked.join("secret");
        std::fs::create_dir(&locked).unwrap();
        std::os::unix::fs::symlink("locked/secret", root.join("into")).unwrap();
        std::fs::set_permissions(&locked, PermissionsExt::from_mode(0o000)).unwrap();
        let lists = |denied: &Path| {
            rec([
                ("allow", rec([("read", list([absolute(&root)]))])),
                ("deny", rec([("read", list([absolute(denied)]))])),
            ])
        };
        let within = [&secret, &root.join("into")].map(|at| decode_in(&root, &lists(at)));
        let decoded = decode_in(&root, &lists(&locked));
        std::fs::set_permissions(&locked, PermissionsExt::from_mode(0o700)).unwrap();
        for refused in within {
            let said = refused.expect_err("what is denied is unseen").describe();
            assert!(said.contains(&format!("{locked:?} was denied")), "{said}");
        }
        let grants = stack([decoded.expect("the directory itself is seen")]);
        let baseline = Baseline::default();
        for held in [secret.clone(), secret.join("f")] {
            let read = grants.read(&baseline, &trace(&held));
            assert!(matches!(read, Err(Withheld::Excluded { .. })), "{held:?}");
        }
        assert!(grants.read(&baseline, &trace(root.join("open"))).is_ok());
    }

    /// A spelling whose walk fails, neither absent nor unenterable, refuses
    /// the layer and names the spelling, whichever subject wrote it.
    #[cfg(unix)]
    #[test]
    fn a_spelling_whose_walk_fails_refuses_the_layer_naming_it() {
        let (_tmp, root) = tree();
        std::os::unix::fs::symlink("cycle", root.join("cycle")).unwrap();
        let looped = root.join("cycle/x");
        for value in [
            on("allow", "read", [absolute(&looped)]),
            on("deny", "read", [absolute(&looped)]),
            on("allow", "run", [dir(absolute(&looped))]),
        ] {
            let refused = decode_in(&root, &value).unwrap_err();
            assert!(
                refused.to_string().contains(utf8(&looped).unwrap()),
                "{refused}"
            );
        }
    }

    /// `xdg-*` judges its base by the walk the layer keeps: a base linked out
    /// of the home is refused, one linked within it is held where it led, and
    /// stays there when the link is retargeted after.
    #[cfg(unix)]
    #[test]
    fn xdg_refuses_a_base_linked_out_of_home_as_it_was_at_decode() {
        use std::os::unix::fs::symlink;
        let (_tmp, root) = tree();
        let (home, outside) = (root.join("home"), root.join("outside"));
        let inside = home.join("inside");
        for dir in [&inside, &outside] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let base = home.join("base");
        let read = || {
            let env = [("HOME", &*home), ("XDG_CONFIG_HOME", &*base)];
            let value = on("allow", "read", [tagged("xdg-config", ".")]);
            decode_capability_map(&value, "test", &resolver_at(&root, &env))
        };
        symlink(&inside, &base).unwrap();
        let grants = stack([read().expect("a base linked within HOME")]);
        std::fs::remove_file(&base).unwrap();
        symlink(&outside, &base).unwrap();
        let refused = read().unwrap_err();
        assert!(refused.describe().contains("outside HOME"), "{refused}");
        let baseline = Baseline::default();
        assert!(grants.read(&baseline, &trace(inside.join("f"))).is_ok());
        assert!(grants.read(&baseline, &trace(outside.join("f"))).is_err());
    }
}
