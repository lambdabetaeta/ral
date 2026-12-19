//! A written grant read from data, in the words a grant author is refused in,
//! and frozen against an anchor ([`Grant::freeze`]).
//!
//! The record's refusals are [`Datum::decode`]'s, at the path where they
//! stood; the vocabulary of the declared `grant` table words them here: its
//! own sentence for a tag it does not know, and its advice for a value that is
//! no tag or a tag with the wrong payload.

use crate::authority::grant::freeze::FreezeCtx;
use crate::authority::grant::value::Grant;
use crate::authority::policy::Resolved;
use crate::data::FOValue;
use crate::data::datum::Datum;
use crate::error::Error;
use crate::fact::{
    DataStep, DecodeCause, DecodeFailure, Expected, InvalidCause, InvalidFailure, Located, Reason,
};
use crate::shell::runtime::Value;
use crate::typecheck::Reason as Clash;
use crate::typecheck::table::{Form as TableForm, Holds, Vocab, declared};

/// The vocabulary of the value at `path`, as the declared `grant` table has
/// it: a list's items are members of its key's vocabulary, and a payload of
/// one of the member's own.
fn vocab_at(path: &[DataStep]) -> Option<&'static Vocab> {
    let mut table = declared(TableForm::Grant);
    let mut vocab = None;
    for step in path {
        match step {
            DataStep::Field(label) => {
                let key = table.keys.iter().find(|key| key.label == label)?;
                match (&key.holds, &key.reason) {
                    (Holds::Table(inner), _) => (table, vocab) = (*inner, None),
                    (_, Some(Clash::Vocabulary(own))) => vocab = Some(*own),
                    _ => vocab = None,
                }
            }
            DataStep::Index(_) => {}
            DataStep::Payload(tag) => vocab = vocab.map(|own| within(own, tag).unwrap_or(own)),
        }
    }
    vocab
}

/// The vocabulary a member's payload is in, for the members that have one.
fn within(vocab: &'static Vocab, tag: &str) -> Option<&'static Vocab> {
    vocab
        .within
        .iter()
        .find_map(|&(label, inner)| (label == tag).then_some(inner))
}

/// What a grant author is told beyond the cause: the vocabulary's advice for
/// a value that is no tag of it, or a tag whose payload is missing or wrong,
/// and what an `exec` or `fs` that is no table is written as.
fn hint(failure: &DecodeFailure, vocab: Option<&'static Vocab>) -> Option<String> {
    let in_payload = matches!(failure.path.last(), Some(DataStep::Payload(_)));
    match (&*failure.cause, vocab) {
        (DecodeCause::Shape { expected, .. }, Some(vocab)) => match expected {
            Expected::Tags(_) => Some(vocab.untagged.into()),
            Expected::Shape(_) if in_payload => Some(vocab.payload.into()),
            _ => None,
        },
        (DecodeCause::MissingPayload(tag), Some(vocab)) => {
            let advice = within(vocab, tag).map_or(vocab.payload, |inner| inner.untagged);
            Some(advice.into())
        }
        (DecodeCause::UnexpectedPayload { .. }, Some(vocab)) => Some(vocab.payload.into()),
        (
            DecodeCause::Shape {
                expected: Expected::Record(keys),
                ..
            },
            _,
        ) => match (&failure.path[..], keys.first()) {
            ([DataStep::Field(axis)], Some(first)) => Some(format!(
                "for a table that admits nothing write `{axis}: [{first}: []]`"
            )),
            _ => None,
        },
        _ => None,
    }
}

/// `failure`, a written grant's refusal, as the error its author reads.  Its
/// context is the axis it stood in.
fn refusal(failure: DecodeFailure, err_prefix: &str) -> Error {
    let vocab = vocab_at(&failure.path);
    let hint = hint(&failure, vocab);
    let context = match failure.path.first() {
        Some(DataStep::Field(axis)) => format!("{err_prefix} {axis}"),
        _ => err_prefix.to_owned(),
    };
    let unknown = match (&*failure.cause, vocab) {
        (DecodeCause::UnknownTag { tag, .. }, Some(vocab)) => Some(vocab.refuse(tag)),
        _ => None,
    };
    let invalid = match unknown {
        Some(cause) => InvalidFailure::located(
            "grant".into(),
            Located {
                path: failure.path,
                cause: InvalidCause::Grant(cause),
            },
        ),
        None => InvalidFailure::decoding("grant".into(), failure),
    };
    let error = Error::new(Reason::Invalid(Box::new(invalid))).with_context(context);
    match hint {
        Some(hint) => error.with_hint(hint),
        None => error,
    }
}

/// A written grant read from first-order data.
///
/// # Errors
/// An [`Error`] naming where the data is not a grant, and what is.
pub fn read_grant(value: &FOValue, err_prefix: &str) -> Result<Grant, Error> {
    Grant::decode(value).map_err(|failure| refusal(failure, err_prefix))
}

/// A capability file's value as the grant it states: `()`, what an empty file
/// or `return ()` yields, states none.
///
/// # Errors
/// As [`read_grant`].
pub fn read_profile(value: &FOValue, err_prefix: &str) -> Result<Grant, Error> {
    match value {
        FOValue::Unit => Ok(Grant::default()),
        value => read_grant(value, err_prefix),
    }
}

/// A capability `Value` (the argument of `grant [...]` or a `--capabilities`
/// profile) read as a written grant and frozen against `ctx`, so "a
/// [`Grant<Resolved>`] has every spelling already resolved" holds whoever comes
/// through.
///
/// # Errors
/// As [`read_grant`], then as [`Grant::freeze`]; a value that is not
/// data names the block or handle in it.
pub(crate) fn decode_capability_map(
    value: &Value,
    err_prefix: &str,
    ctx: &FreezeCtx,
) -> Result<Grant<Resolved>, Error> {
    let data = FOValue::try_from(value).map_err(|opaque| {
        Error::invalid("grant", InvalidCause::NonData(opaque)).with_context(err_prefix)
    })?;
    read_grant(&data, err_prefix)?.freeze(err_prefix, ctx)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::authority::grant::freeze::Anchor;
    use crate::authority::grant::name_rules;
    #[cfg(unix)]
    use crate::authority::policy::{Baseline, ExecDenial, Program, Withheld};
    use crate::authority::policy::{
        EditorVerb, ExecAllow, ExecDeny, ExecRules, FsLayer, FsOp, GrantPath, Net, Rule, Veto,
    };
    use crate::environ::EnvVars;
    use crate::fact::{
        DataStep, Found, GrantFailure, InvalidCause, Located, Reason, TextPreview, ValueShape,
    };
    use crate::path::{Excluded, Trace, utf8};
    use crate::shell::runtime::View;
    #[cfg(unix)]
    use crate::test_helper::{located, stack, trace};
    use crate::typecheck::table::{DIR_TARGET, NET, PLACE, SHELL, Table};
    use std::collections::BTreeSet;

    /// The declared table of a nested grant key, whose words refuse an unknown
    /// key at that depth.
    fn nested(key: &str) -> &'static Table {
        match declared(TableForm::Grant).holds(key) {
            Some(Holds::Table(table)) => table,
            _ => panic!("`grant` declares `{key}` as a nested table"),
        }
    }

    fn bare(label: &str) -> Value {
        Value::variant(label, None)
    }

    fn tagged(label: &str, payload: &str) -> Value {
        Value::variant(label, Some(Value::string(payload)))
    }

    fn dir(inner: Value) -> Value {
        Value::variant("dir", Some(inner))
    }

    fn rec(entries: &[(&str, Value)]) -> Value {
        Value::map(entries.iter().map(|(k, v)| (k.to_string(), v.clone())))
    }

    fn list(items: Vec<Value>) -> Value {
        Value::list(items)
    }

    fn exec(allow: Vec<Value>, deny: Vec<Value>) -> Value {
        rec(&[("allow", list(allow)), ("deny", list(deny))])
    }

    /// Host-absolute anchors: `/work` is drive-relative on Windows, which
    /// `anchored` refuses.
    fn ctx() -> FreezeCtx {
        let (home, cwd) = if cfg!(windows) {
            (r"C:\h", r"C:\work")
        } else {
            ("/h", "/work")
        };
        FreezeCtx::at(
            EnvVars::from_pairs([("HOME", home)]).unwrap(),
            crate::path::CwdPath::new(cwd.into()).expect("a fixture cwd is absolute"),
        )
    }

    fn decode(value: &Value) -> Result<Grant<Resolved>, Error> {
        decode_capability_map(value, "test", &ctx())
    }

    fn rules_of(exec_value: Value) -> Result<ExecRules, Error> {
        decode(&rec(&[("exec", exec_value)])).map(|layer| layer.exec().cloned().unwrap())
    }

    /// Read as a fragment, a grant value leaves what it omits to the base:
    /// over the top, an exclusion is every program less it, the fs silent.
    #[test]
    fn a_fragment_over_the_top_is_every_program_less_its_exclusions() {
        let veto = exec(vec![], vec![tagged("name", "ral-no-such-tool")]);
        let record = FOValue::try_from(&rec(&[("exec", veto)])).unwrap();
        let any = |rules: &ExecRules| rules.0.allows().any(|a| *a == ExecAllow::Any);
        let grant = read_grant(&record, "test").unwrap();
        let policy = grant.freeze("test", &ctx()).unwrap();
        assert!(!any(policy.exec().unwrap()), "{policy:?}");
        let carved = Grant::<Resolved>::root().extend(grant.fragment("test", &ctx()).unwrap());
        let rules = carved.exec().expect("an exec axis");
        assert!(any(rules) && vetoed(rules, "ral-no-such-tool"), "{rules:?}");
        assert!(carved.fs().is_none());
    }

    /// The tool and found-file allowances, by the bare name they answer to.
    fn allowed_names(rules: &ExecRules) -> BTreeSet<&str> {
        rules
            .0
            .allows()
            .filter_map(|a| match a {
                ExecAllow::Tool(name)
                | ExecAllow::File {
                    found_as: Some(name),
                    ..
                } => Some(name.as_str()),
                _ => None,
            })
            .collect()
    }

    fn vetoed(rules: &ExecRules, name: &str) -> bool {
        rules
            .0
            .denies()
            .any(|d| *d == ExecDeny::Name(Veto::of(name)))
    }

    /// The allowed files and directories as written, a directory under `dir`.
    #[cfg(unix)]
    fn written(rules: &ExecRules) -> Vec<String> {
        rules
            .0
            .allows()
            .filter_map(|a| match a {
                ExecAllow::Dir(dir) => Some(format!("dir {}", dir.written.as_str())),
                ExecAllow::File { written, .. } => Some(written.as_str().to_string()),
                _ => None,
            })
            .collect()
    }

    /// The read allowances of an fs layer as written.
    #[cfg(unix)]
    fn read_prefixes(layer: &Grant<Resolved>) -> Vec<&str> {
        layer
            .fs()
            .expect("an fs layer")
            .allows(FsOp::Read)
            .map(|prefix| prefix.written.as_str())
            .collect()
    }

    fn refusal(value: &Value) -> Error {
        decode(value).unwrap_err()
    }

    fn assert_invalid(error: &Error, path: Vec<DataStep>, cause: impl Into<InvalidCause>) {
        assert_eq!(
            error.reason,
            Reason::Invalid(Box::new(crate::fact::InvalidFailure::located(
                "grant".into(),
                Located {
                    path,
                    cause: cause.into(),
                },
            )))
        );
    }

    fn assert_shape(error: &Error, path: Vec<DataStep>, expected: Expected, found: Found) {
        let description = format!("expected {}, got {}", expected.describe(), found.describe());
        assert!(error.describe().ends_with(&description), "{error}");
        assert_invalid(
            error,
            path,
            InvalidCause::Decode(DecodeCause::Shape { expected, found }),
        );
    }

    fn tags(vocab: &Vocab) -> Expected {
        Expected::Tags(vocab.names())
    }

    fn exec_refusal(exec_value: Value) -> Error {
        refusal(&rec(&[("exec", exec_value)]))
    }

    fn fs_refusal(read: Vec<Value>) -> Error {
        refusal(&rec(&[("fs", rec(&[("read", list(read))]))]))
    }

    /// The key path says where the decoder stood: report context, never the
    /// record a handler reads.
    #[test]
    fn the_key_path_is_context_and_not_the_reason() {
        let e = exec_refusal(rec(&[("alow", list(vec![]))]));
        assert!(e.to_string().starts_with("test exec: "), "{e}");
        assert!(!e.describe().contains("test exec"), "{}", e.describe());
        assert_eq!(e.context(), Some("test exec"));
    }

    // ── exec ──

    #[test]
    fn exec_names_decode_to_allowances_and_vetoes_by_their_list() {
        let g = rules_of(exec(
            vec![tagged("name", "ls")],
            vec![tagged("name", "bash")],
        ))
        .unwrap();
        assert_eq!(allowed_names(&g), BTreeSet::from(["ls"]));
        assert!(vetoed(&g, "bash"), "{g:?}");
        assert!(!vetoed(&g, "ls"), "{g:?}");
    }

    /// A name the platform does not bundle and the `PATH` does not find allows
    /// nothing, and keeps its veto: off Unix a Unix-only tool is such a name.
    #[cfg(feature = "coreutils")]
    #[test]
    fn a_dead_name_makes_no_allowance_and_keeps_its_veto() {
        let tmp = tempfile::tempdir().unwrap();
        let path = crate::path::utf8(tmp.path()).unwrap();
        let dead = crate::uutils::COREUTILS_UNIX_ONLY_TOOLS
            .iter()
            .chain(&["zzz-no-such"]);
        for name in dead {
            let allow = name_rules::<Trace>(name, Some(path), false).unwrap();
            assert!(allow.is_empty(), "{name}: {allow:?}");
            let deny = name_rules::<Excluded>(name, Some(path), false).unwrap();
            assert!(
                matches!(&deny[..], [Rule::Deny(d)] if **d == ExecDeny::Name(Veto::of(name))),
                "{name}: {deny:?}"
            );
        }
        let kept = name_rules::<Trace>("ls", Some(path), false).unwrap();
        assert!(
            matches!(&kept[..], [Rule::Allow(ExecAllow::Tool(name))] if name == "ls"),
            "a cross-platform bundled tool survives: {kept:?}"
        );
    }

    /// A bare name decodes to the file the `PATH` finds, or to no allowance and
    /// its veto, whatever `unix_available` says: the platform decides only
    /// what it bundles, and no tool is bundled here.
    #[test]
    fn a_name_is_a_found_file_or_no_rule_with_unix_available_a_parameter() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = crate::test_helper::real(tmp.path()).as_path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let file = bin.join(format!("zz-found{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&file, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = Some(utf8(&bin).unwrap());
        for unix_available in [true, false] {
            let found = name_rules::<Trace>("zz-found", path, unix_available).unwrap();
            assert!(
                matches!(&found[..], [Rule::Allow(ExecAllow::File { found_as: Some(n), .. })] if n == "zz-found"),
                "{unix_available}: {found:?}"
            );
            let lost = name_rules::<Trace>("zz-lost", path, unix_available).unwrap();
            assert!(lost.is_empty(), "{unix_available}: {lost:?}");
            let veto = name_rules::<Excluded>("zz-lost", path, unix_available).unwrap();
            assert!(
                matches!(&veto[..], [Rule::Deny(d)] if **d == ExecDeny::Name(Veto::of("zz-lost"))),
                "{unix_available}: {veto:?}"
            );
        }
    }

    /// A name is resolved where it is decoded, on the `PATH` of the decoding
    /// env: no later `PATH` redirects it, and a name found nowhere keeps its
    /// veto, which holds whatever file bears the name.
    #[cfg(unix)]
    #[test]
    fn a_name_found_at_decode_is_not_redirected_and_a_lost_name_keeps_its_veto() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::test_helper::real(tmp.path()).as_path().to_path_buf();
        let (first, later) = (root.join("first"), root.join("later"));
        for (bin, names) in [(&first, &["git"][..]), (&later, &["git", "zz-lost"][..])] {
            std::fs::create_dir(bin).unwrap();
            for name in names {
                std::fs::write(bin.join(name), "").unwrap();
                std::fs::set_permissions(bin.join(name), PermissionsExt::from_mode(0o755)).unwrap();
            }
        }
        let on = |path: &std::path::Path| {
            let env = [("HOME", "/h"), ("PATH", utf8(path).unwrap())];
            let cwd = crate::path::CwdPath::new(root.clone()).unwrap();
            FreezeCtx::at(EnvVars::from_pairs(env).unwrap(), cwd)
        };
        let layer = decode_capability_map(
            &rec(&[(
                "exec",
                exec(vec![tagged("name", "git")], vec![tagged("name", "zz-lost")]),
            )]),
            "test",
            &on(&first),
        )
        .unwrap();
        let grants = stack([layer]);
        let baseline = Baseline::default();
        let withheld = |at: &std::path::Path| {
            grants
                .admit(
                    &baseline,
                    Program::File {
                        located: Box::new(located(at)),
                        arg0: at.to_path_buf(),
                    },
                )
                .map(drop)
        };
        assert!(withheld(&first.join("git")).is_ok());
        assert!(
            matches!(
                withheld(&later.join("git")),
                Err(ExecDenial::Run(Withheld::MissingAllowance))
            ),
            "a later `PATH` finds another git, which the grant never named"
        );
        assert!(
            withheld(&later.join("zz-lost")).is_err_and(|denied| matches!(
                denied,
                ExecDenial::Run(Withheld::Excluded { scope, .. })
                    if *scope == ExecDeny::Name(Veto::of("zz-lost"))
            ))
        );
    }

    /// `name` and `` `dir `path `` read one environment: an overlay `PATH` is
    /// the `PATH` of both, and the process `PATH` of neither.
    #[cfg(unix)]
    #[test]
    fn a_name_and_the_path_selector_read_the_same_path() {
        use std::os::unix::fs::PermissionsExt;
        let (_tmp, root) = tree();
        let bin = root.join("opt-tools");
        std::fs::create_dir(&bin).unwrap();
        std::fs::write(bin.join("tool"), "").unwrap();
        std::fs::set_permissions(bin.join("tool"), PermissionsExt::from_mode(0o755)).unwrap();
        let ctx = anchored_at(&root, &root, &[("PATH", &bin)]);
        let layer = decode_capability_map(
            &rec(&[(
                "exec",
                exec(vec![tagged("name", "tool"), dir(bare("path"))], vec![]),
            )]),
            "test",
            &ctx,
        )
        .unwrap();
        let mut allowed = written(layer.exec().unwrap());
        allowed.sort();
        let bin = utf8(&bin).unwrap();
        let mut expected = [format!("dir {bin}"), format!("{bin}/tool")];
        expected.sort();
        assert_eq!(allowed, expected);
    }

    #[cfg(unix)]
    #[test]
    fn exec_places_decode_to_file_allowances_and_dir_to_dir_allowances() {
        let g = rules_of(exec(
            vec![
                tagged("absolute", "/bin/sh"),
                tagged("cwd", "tools/build"),
                dir(tagged("absolute", "/opt/tools")),
            ],
            vec![],
        ))
        .unwrap();
        assert_eq!(
            written(&g),
            ["dir /opt/tools", "/bin/sh", "/work/tools/build"]
        );
        assert_eq!(g.0.denies().count(), 0);
    }

    /// A target in both lists is an allowance and a veto, which refuses.
    #[test]
    fn a_target_in_both_lists_is_both() {
        let g = rules_of(exec(vec![tagged("name", "ls")], vec![tagged("name", "ls")])).unwrap();
        assert_eq!(allowed_names(&g), BTreeSet::from(["ls"]));
        assert!(vetoed(&g, "ls"), "{g:?}");
    }

    #[test]
    fn a_path_shaped_name_is_refused_with_a_place_hint() {
        for name in [
            "./tool",
            "/bin/sh",
            "~",
            "xdg:bin",
            r"xdg:config\x",
            r"~\x",
            "..",
            "",
            "C:tool.exe",
            "c:x",
            "a\\b",
        ] {
            let e = exec_refusal(exec(vec![tagged("name", name)], vec![]));
            assert!(e.to_string().contains("bare command name"), "{name}: {e}");
            assert!(e.reason.advice()[0].contains("`` `absolute /path ``"));
        }
    }

    #[test]
    fn an_unwrapped_directory_place_is_refused_with_the_dir_hint() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().to_string_lossy().into_owned();
        let e = exec_refusal(exec(vec![tagged("absolute", &path)], vec![]));
        assert!(e.to_string().contains("is a directory"), "{e}");
        assert!(e.reason.advice()[0].contains("`dir `absolute"), "dir hint");
    }

    #[test]
    fn dir_takes_a_place_or_a_selector_only() {
        for payload in [
            tagged("name", "git"),
            dir(bare("path")),
            Value::string("/x"),
        ] {
            let e = exec_refusal(exec(vec![dir(payload.clone())], vec![]));
            let path = vec![
                DataStep::Field("exec".into()),
                DataStep::Field("allow".into()),
                DataStep::Index(0usize.into()),
                DataStep::Payload("dir".into()),
            ];
            if let View::Variant { label, .. } = payload.view() {
                assert_invalid(&e, path, InvalidCause::Grant(DIR_TARGET.refuse(label)));
                assert!(e.describe().contains("place or a selector"), "{e}");
            } else {
                assert_shape(&e, path, tags(&DIR_TARGET), payload.found());
                assert_eq!(e.hints(), [Box::<str>::from(DIR_TARGET.untagged)]);
                assert!(e.hints()[0].contains("place or a selector"));
            }
        }
        let e = exec_refusal(exec(vec![bare("dir")], vec![]));
        assert_invalid(
            &e,
            vec![
                DataStep::Field("exec".into()),
                DataStep::Field("allow".into()),
                DataStep::Index(0usize.into()),
            ],
            DecodeCause::MissingPayload("dir".into()),
        );
        assert!(e.describe().contains("tag \"dir\" requires a value"), "{e}");
        assert_eq!(e.hints(), [Box::<str>::from(DIR_TARGET.untagged)]);
        assert!(e.hints()[0].contains("place or a selector"));
    }

    /// A string or a list is no exec table, and is never read as an
    /// unrestricted allow.
    #[test]
    fn a_string_or_list_is_no_exec_table() {
        for value in [Value::string("allow"), list(vec![Value::string("git")])] {
            let e = exec_refusal(value.clone());
            assert_shape(
                &e,
                vec![DataStep::Field("exec".into())],
                Expected::Record(vec!["allow".into(), "deny".into()]),
                value.found(),
            );
            assert_eq!(
                e.hints(),
                [Box::<str>::from(
                    "for a table that admits nothing write `exec: [allow: []]`"
                )]
            );
            assert_eq!(e.context(), Some("test exec"));
        }
    }

    /// A key no table declares is an unknown key, whatever it once meant.
    #[test]
    fn a_retired_spelling_is_an_unknown_key() {
        let exec = vec![DataStep::Field("exec".into())];
        for (value, path, table, key) in [
            (
                rec(&[("detach", Value::bool(true))]),
                vec![],
                declared(TableForm::Grant),
                "detach",
            ),
            (
                rec(&[("exec", rec(&[("git", Value::string("allow"))]))]),
                exec.clone(),
                nested("exec"),
                "git",
            ),
            (
                rec(&[(
                    "exec",
                    rec(&[("cargo", list(vec![Value::string("build")]))]),
                )]),
                exec,
                nested("exec"),
                "cargo",
            ),
        ] {
            let e = refusal(&value);
            assert_invalid(&e, path, table.unknown_key(key));
            assert!(e.hints().is_empty(), "{key}: {:?}", e.hints());
        }
    }

    /// An unknown key is refused before its value is read.
    #[test]
    fn an_unknown_fs_key_is_refused_before_its_places() {
        let e = refusal(&rec(&[(
            "fs",
            rec(&[("raed", list(vec![tagged("cwdd", ".")]))]),
        )]));
        assert_invalid(
            &e,
            vec![DataStep::Field("fs".into())],
            nested("fs").unknown_key("raed"),
        );
        assert!(e.describe().contains("unknown field \"raed\""), "{e}");
    }

    #[test]
    fn a_nested_table_is_a_record() {
        // an empty map is a record at run time: it restricts to the baseline
        for (value, accepted) in [
            (Value::UNIT, false),
            (rec(&[]), true),
            (Value::string("x"), false),
        ] {
            assert_eq!(decode(&rec(&[("fs", value)])).is_ok(), accepted);
        }
    }

    // ── fs ──

    #[cfg(unix)]
    #[test]
    fn fs_lists_decode_places_as_sets() {
        let places = vec![
            tagged("cwd", "src"),
            tagged("cwd", "src"),
            tagged("home", ".cache"),
        ];
        let layer = decode(&rec(&[("fs", rec(&[("read", list(places))]))])).unwrap();
        assert_eq!(read_prefixes(&layer), ["/h/.cache", "/work/src"]);
    }

    #[test]
    fn fs_lists_refuse_what_is_not_a_place() {
        for item in [
            tagged("name", "git"),
            dir(tagged("cwd", ".")),
            bare("path"),
            bare("system"),
            bare("homebrew"),
        ] {
            let e = fs_refusal(vec![item.clone()]);
            let View::Variant { label, .. } = item.view() else {
                panic!("an item that is no place is a tag")
            };
            assert_invalid(
                &e,
                vec![
                    DataStep::Field("fs".into()),
                    DataStep::Field("read".into()),
                    DataStep::Index(0usize.into()),
                ],
                InvalidCause::Grant(PLACE.refuse(label)),
            );
            assert!(e.to_string().contains("is not a place"), "{e}");
            assert!(e.reason.advice()[0].contains("fs lists take places"));
        }
        let e = fs_refusal(vec![Value::string("/tmp")]);
        assert_shape(
            &e,
            vec![
                DataStep::Field("fs".into()),
                DataStep::Field("read".into()),
                DataStep::Index(0usize.into()),
            ],
            tags(&PLACE),
            Found::Text(TextPreview::new("/tmp")),
        );
        assert!(e.hints()[0].contains("`absolute /tmp"));
        let m = fs_refusal(vec![tagged("cwdd", "x")]).to_string();
        assert!(
            m.contains(
                "`` `cwdd `` is not a place; a place is one of `` `absolute ``, `` `cwd ``, "
            ),
            "{m}"
        );
        assert!(
            m.ends_with("`` `xdg-bin `` (did you mean `` `cwd ``?)"),
            "{m}"
        );
        let e = fs_refusal(vec![bare("cwd")]);
        assert_invalid(
            &e,
            vec![
                DataStep::Field("fs".into()),
                DataStep::Field("read".into()),
                DataStep::Index(0usize.into()),
            ],
            DecodeCause::MissingPayload("cwd".into()),
        );
        assert!(e.describe().contains("tag \"cwd\" requires a value"), "{e}");
        assert_eq!(e.hints(), [Box::<str>::from(PLACE.payload)]);
    }

    #[test]
    fn a_dead_place_is_dropped_not_refused() {
        let foreign = if cfg!(windows) { "/x" } else { r"C:\x" };
        let layer = decode(&rec(&[(
            "fs",
            rec(&[("read", list(vec![tagged("absolute", foreign)]))]),
        )]))
        .unwrap();
        assert_eq!(layer.fs(), Some(&FsLayer::default()));
    }

    /// `/tmp` is a Unix place: Windows has no such root, so it is dropped.
    #[cfg(windows)]
    #[test]
    fn a_unix_tmp_is_dropped_on_windows() {
        let layer = decode(&rec(&[(
            "fs",
            rec(&[("read", list(vec![tagged("absolute", "/tmp")]))]),
        )]))
        .unwrap();
        assert_eq!(layer.fs(), Some(&FsLayer::default()));
    }

    /// A freeze anchor at the real `home` and `root`, binding `extra` too.
    #[cfg(unix)]
    fn anchored_at(
        home: &std::path::Path,
        root: &std::path::Path,
        extra: &[(&str, &std::path::Path)],
    ) -> FreezeCtx {
        let env = EnvVars::from_pairs(
            std::iter::once(("HOME", home))
                .chain(extra.iter().copied())
                .map(|(k, v)| (k, utf8(v).unwrap())),
        )
        .unwrap();
        FreezeCtx::at(env, crate::path::CwdPath::new(root.to_path_buf()).unwrap())
    }

    /// A tempdir and the real path of its root.
    #[cfg(unix)]
    fn tree() -> (tempfile::TempDir, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::test_helper::real(tmp.path()).as_path().to_path_buf();
        (tmp, root)
    }

    /// A deny through a directory the user cannot enter is resolved at its
    /// position, and holds what lies beneath it.
    #[cfg(unix)]
    #[test]
    fn a_deny_through_an_unreadable_directory_resolves_positionally_and_holds_beneath() {
        use std::os::unix::fs::PermissionsExt;
        if rustix::process::geteuid().is_root() {
            eprintln!("skip: root enters every directory");
            return;
        }
        let (_tmp, root) = tree();
        let (locked, open) = (root.join("locked"), root.join("open"));
        std::fs::create_dir(&locked).unwrap();
        std::fs::create_dir(&open).unwrap();
        let secret = locked.join("secret");
        std::fs::set_permissions(&locked, PermissionsExt::from_mode(0o000)).unwrap();
        let decoded = decode_capability_map(
            &rec(&[(
                "fs",
                rec(&[
                    ("read", list(vec![tagged("absolute", utf8(&root).unwrap())])),
                    (
                        "deny",
                        list(vec![tagged("absolute", utf8(&secret).unwrap())]),
                    ),
                ]),
            )]),
            "test",
            &anchored_at(&root, &root, &[]),
        );
        std::fs::set_permissions(&locked, PermissionsExt::from_mode(0o700)).unwrap();
        let grants = stack([decoded.expect("an unenterable directory is no refusal")]);
        let baseline = Baseline::default();
        for held in [secret.clone(), secret.join("f")] {
            assert!(
                matches!(
                    grants.read(&baseline, &trace(&held)),
                    Err(Withheld::Excluded { .. })
                ),
                "{held:?}"
            );
        }
        assert!(grants.read(&baseline, &trace(open.join("f"))).is_ok());
    }

    /// A spelling whose walk fails, neither absent nor unenterable, refuses
    /// the layer and names the spelling, whichever axis wrote it.
    #[cfg(unix)]
    #[test]
    fn a_spelling_whose_walk_fails_refuses_the_layer_naming_it() {
        let (_tmp, root) = tree();
        let (a, b) = (root.join("a"), root.join("b"));
        std::os::unix::fs::symlink(&b, &a).unwrap();
        std::os::unix::fs::symlink(&a, &b).unwrap();
        let looped = a.join("x");
        let place = tagged("absolute", utf8(&looped).unwrap());
        for value in [
            rec(&[("fs", rec(&[("read", list(vec![place.clone()]))]))]),
            rec(&[("fs", rec(&[("deny", list(vec![place.clone()]))]))]),
            rec(&[("exec", exec(vec![dir(place)], vec![]))]),
        ] {
            let why = decode_capability_map(&value, "test", &anchored_at(&root, &root, &[]))
                .expect_err("a link cycle cannot be walked");
            assert!(why.to_string().contains(utf8(&looped).unwrap()), "{why}");
        }
    }

    /// An exclusion of the root is refused where it is decoded, whichever axis
    /// writes it.
    #[test]
    fn a_root_exclusion_is_refused_at_decode() {
        let root = tagged("absolute", "/");
        for value in [
            rec(&[("fs", rec(&[("deny", list(vec![root.clone()]))]))]),
            rec(&[("exec", exec(vec![], vec![dir(root)]))]),
        ] {
            let why = refusal(&value);
            assert!(why.to_string().contains("filesystem root"), "{why}");
        }
    }

    /// The root as an allowance is everywhere, on every host: an fs prefix,
    /// an exec `dir`; as an exec file it is a directory, not a program.
    #[test]
    fn an_authored_root_allowance_is_everywhere() {
        let root = tagged("absolute", "/");
        let layer = decode(&rec(&[("fs", rec(&[("read", list(vec![root.clone()]))]))])).unwrap();
        let everywhere = GrantPath::everywhere();
        let fs = layer.fs().expect("an fs layer");
        assert!(fs.allows(FsOp::Read).any(|a| *a == everywhere), "{fs:?}");
        let rules = rules_of(exec(vec![dir(root.clone())], vec![])).unwrap();
        let everywhere = ExecAllow::Dir(GrantPath::everywhere());
        assert!(rules.0.allows().any(|a| *a == everywhere), "{rules:?}");
        let why = exec_refusal(exec(vec![root], vec![]));
        assert!(why.to_string().contains("a directory"), "{why}");
    }

    /// So is a link that leads to it.
    #[cfg(unix)]
    #[test]
    fn a_link_to_the_root_is_refused_as_an_exclusion() {
        let (_tmp, root) = tree();
        std::os::unix::fs::symlink("/", root.join("alias")).unwrap();
        let alias = tagged("absolute", utf8(&root.join("alias")).unwrap());
        let why = decode_capability_map(
            &rec(&[("fs", rec(&[("deny", list(vec![alias]))]))]),
            "test",
            &anchored_at(&root, &root, &[]),
        )
        .expect_err("a link to the root excludes every path");
        assert!(why.to_string().contains("filesystem root"), "{why}");
    }

    /// `xdg-*` judges its base by the walk the layer keeps: a base linked out
    /// of the home is refused, one linked within it is held where it led, and
    /// stays there when the link is retargeted after.
    #[cfg(unix)]
    #[test]
    fn xdg_refuses_a_base_linked_out_of_home_as_it_was_at_decode() {
        let (_tmp, root) = tree();
        let (home, outside) = (root.join("home"), root.join("outside"));
        let inside = home.join("inside");
        for dir in [&inside, &outside] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let (leaves, stays) = (home.join("leaves"), home.join("stays"));
        std::os::unix::fs::symlink(&outside, &leaves).unwrap();
        std::os::unix::fs::symlink(&inside, &stays).unwrap();
        let read = |base: &std::path::Path| {
            decode_capability_map(
                &rec(&[(
                    "fs",
                    rec(&[("read", list(vec![tagged("xdg-config", ".")]))]),
                )]),
                "test",
                &anchored_at(&home, &root, &[("XDG_CONFIG_HOME", base)]),
            )
        };
        let why = read(&leaves).expect_err("a base linked out of HOME");
        assert!(why.to_string().contains("outside HOME"), "{why}");

        let grants = stack([read(&stays).expect("a base linked within HOME")]);
        std::fs::remove_file(&stays).unwrap();
        std::os::unix::fs::symlink(&outside, &stays).unwrap();
        let baseline = Baseline::default();
        assert!(grants.read(&baseline, &trace(inside.join("f"))).is_ok());
        assert!(grants.read(&baseline, &trace(outside.join("f"))).is_err());
    }

    // ── net, gpu, editor, shell ──

    #[test]
    fn net_offline_decodes_and_nothing_else_does() {
        let layer = decode(&rec(&[("net", bare("offline"))])).unwrap();
        assert_eq!(layer.thaw().net, Some(Net::Offline));
        for value in [Value::bool(true), Value::bool(false)] {
            let e = refusal(&rec(&[("net", value.clone())]));
            assert_shape(
                &e,
                vec![DataStep::Field("net".into())],
                tags(&NET),
                value.found(),
            );
            assert_eq!(e.context(), Some("test net"));
            assert!(
                e.hints()[0].contains("omit `net` to inherit, or write `` net: `offline ``"),
                "hint"
            );
        }
        let m = refusal(&rec(&[("net", bare("online"))])).to_string();
        assert!(m.contains("`` `online `` is not a net mode"), "{m}");
        let m = refusal(&rec(&[(
            "net",
            Value::variant("offline", Some(Value::bool(true))),
        )]))
        .to_string();
        assert!(m.contains("takes no value"), "{m}");
    }

    #[test]
    fn verb_lists_decode_as_sets() {
        let grant = decode(&rec(&[
            (
                "editor",
                list(vec![bare("read"), bare("tui"), bare("read")]),
            ),
            ("shell", list(vec![])),
        ]))
        .unwrap()
        .thaw();
        assert_eq!(
            grant.editor,
            Some([EditorVerb::Read, EditorVerb::Tui].into())
        );
        assert_eq!(grant.shell, Some(BTreeSet::new()));
    }

    #[test]
    fn the_boolean_record_surface_is_refused() {
        for key in ["editor", "shell"] {
            let e = refusal(&rec(&[(key, rec(&[("read", Value::bool(true))]))]));
            assert_shape(
                &e,
                vec![DataStep::Field(key.into())],
                Expected::Shape(ValueShape::List),
                Found::Map,
            );
            assert_eq!(e.context(), Some(format!("test {key}").as_str()));
        }
        let e = refusal(&rec(&[("shell", list(vec![Value::string("chdir")]))]));
        assert_shape(
            &e,
            vec![
                DataStep::Field("shell".into()),
                DataStep::Index(0usize.into()),
            ],
            tags(&SHELL),
            Found::Text(TextPreview::new("chdir")),
        );
        assert!(e.hints()[0].contains("`shell` takes the list of verbs"));
        let m = refusal(&rec(&[(
            "editor",
            list(vec![Value::variant("read", Some(Value::bool(true)))]),
        )]))
        .to_string();
        assert!(m.contains("takes no value"), "{m}");
    }

    // ── drift ──

    /// A valid value for each key the grant table declares.
    fn representative(key: &str) -> Value {
        match key {
            "exec" => exec(vec![tagged("name", "git")], vec![dir(bare("system"))]),
            "fs" => rec(&[("read", list(vec![tagged("cwd", ".")]))]),
            "net" => bare("offline"),
            "gpu" => bare("withheld"),
            "editor" => list(vec![bare("read")]),
            "shell" => list(vec![bare("chdir")]),
            other => panic!("declared key '{other}' has no representative value here"),
        }
    }

    /// A valid list entry for each key a nested table declares.
    fn entry(table: &str) -> Value {
        match table {
            "exec" => tagged("name", "git"),
            "fs" => tagged("cwd", "."),
            other => panic!("nested table '{other}' has no representative entry here"),
        }
    }

    /// Every key `Form::Grant` declares, at every depth, reaches its own arm
    /// and decodes a valid value.
    #[test]
    fn every_declared_grant_key_is_handled_by_decode_capability_map() {
        let table = declared(TableForm::Grant);
        for key in table.keys {
            if let Holds::Table(sub) = &key.holds {
                for inner in sub.keys {
                    let value = rec(&[(inner.label, list(vec![entry(key.label)]))]);
                    decode(&rec(&[(key.label, value)]))
                        .unwrap_or_else(|e| panic!("'{} {}': {e}", key.label, inner.label));
                }
            } else {
                let value = rec(&[(key.label, representative(key.label))]);
                decode(&value).unwrap_or_else(|e| panic!("'{}': {e}", key.label));
            }
        }
    }

    /// The record a grant is written as has the keys `grant` declares, at
    /// each depth.
    #[test]
    fn the_written_record_is_keyed_as_grant_declares() {
        use crate::authority::grant::value::{ExecTable, FsTable, Target};
        let place = Anchor::Cwd.place(".");
        let grant: Grant = Grant {
            exec: Some(ExecTable {
                allow: vec![Target::Name("git".into())],
                deny: vec![Target::Name("sh".into())],
            }),
            fs: Some(FsTable {
                read: vec![place.clone()],
                write: vec![place.clone()],
                deny: vec![place],
            }),
            ..Grant::deny_all()
        };
        fn keys(value: &FOValue) -> Vec<&str> {
            let FOValue::Map { entries } = value else {
                panic!("a record: {value:?}")
            };
            let mut keys: Vec<_> = entries.iter().map(|(key, _)| key.as_str()).collect();
            keys.sort_unstable();
            keys
        }
        let sorted = |table: &Table| {
            let mut labels = table.offered();
            labels.sort_unstable();
            labels
        };
        let written = grant.encode();
        let table = declared(TableForm::Grant);
        assert_eq!(keys(&written), sorted(table));
        for key in table.keys {
            if let Holds::Table(inner) = &key.holds {
                let FOValue::Map { entries } = &written else {
                    unreachable!()
                };
                let (_, nested) = entries.iter().find(|(k, _)| k == key.label).unwrap();
                assert_eq!(keys(nested), sorted(inner), "{}", key.label);
            }
        }
    }

    /// A key the table does not declare is refused in that table's words, at
    /// each depth.
    #[test]
    fn an_unknown_key_is_refused_in_its_tables_words_at_each_depth() {
        let table = declared(TableForm::Grant);
        let e = refusal(&rec(&[("bogus", Value::UNIT)]));
        assert_invalid(&e, vec![], table.unknown_key("bogus"));
        assert_eq!(e.context(), Some("test"));
        for key in table.keys {
            if let Holds::Table(sub) = &key.holds {
                let e = refusal(&rec(&[(key.label, rec(&[("bogus", list(vec![]))]))]));
                assert_invalid(
                    &e,
                    vec![DataStep::Field(key.label.into())],
                    sub.unknown_key("bogus"),
                );
                assert_eq!(e.context(), Some(format!("test {}", key.label).as_str()));
            }
        }
    }
    #[test]
    fn grant_decode_dir_subpath_failure_keeps_both_payload_steps() {
        let error = exec_refusal(exec(vec![dir(tagged("cwd", "/x"))], vec![]));
        assert_invalid(
            &error,
            vec![
                DataStep::Field("exec".into()),
                DataStep::Field("allow".into()),
                DataStep::Index(0usize.into()),
                DataStep::Payload("dir".into()),
                DataStep::Payload("cwd".into()),
            ],
            InvalidCause::Grant(GrantFailure::Subpath {
                anchor: Anchor::Cwd,
                raw: "/x".into(),
                cause: crate::path::RelativeSubpathRefusal::Rooted,
            }),
        );
        assert_eq!(error.context(), Some("test exec"));
        assert!(error.describe().contains("takes a relative path"));
        assert!(error.describe().contains("`absolute /x"));
        assert_eq!(error.hints(), []);
    }

    #[test]
    fn grant_decode_prefixes_only_present_payload_values_once() {
        for (value, cause, payload_path) in [
            (
                Value::variant("cwd", Some(Value::bool(true))),
                InvalidCause::Decode(DecodeCause::Shape {
                    expected: Expected::Shape(ValueShape::String),
                    found: Found::Bool(true),
                }),
                vec![DataStep::Payload("cwd".into())],
            ),
            (
                bare("cwd"),
                InvalidCause::Decode(DecodeCause::MissingPayload("cwd".into())),
                vec![],
            ),
            (
                bare("unknown"),
                InvalidCause::Grant(PLACE.refuse("unknown")),
                vec![],
            ),
        ] {
            let error = fs_refusal(vec![value]);
            let mut path = vec![
                DataStep::Field("fs".into()),
                DataStep::Field("read".into()),
                DataStep::Index(0usize.into()),
            ];
            path.extend(payload_path);
            assert_invalid(&error, path, cause);
        }
        for (inner, cause, payload_path) in [
            (
                Value::variant("cwd", Some(Value::bool(true))),
                InvalidCause::Decode(DecodeCause::Shape {
                    expected: Expected::Shape(ValueShape::String),
                    found: Found::Bool(true),
                }),
                vec![DataStep::Payload("cwd".into())],
            ),
            (
                bare("cwd"),
                InvalidCause::Decode(DecodeCause::MissingPayload("cwd".into())),
                vec![],
            ),
            (
                bare("unknown"),
                InvalidCause::Grant(DIR_TARGET.refuse("unknown")),
                vec![],
            ),
            (
                Value::variant("system", Some(Value::bool(true))),
                InvalidCause::Decode(DecodeCause::UnexpectedPayload {
                    tag: "system".into(),
                    found: Found::Bool(true),
                }),
                vec![],
            ),
        ] {
            let error = exec_refusal(exec(vec![dir(inner)], vec![]));
            let mut path = vec![
                DataStep::Field("exec".into()),
                DataStep::Field("allow".into()),
                DataStep::Index(0usize.into()),
                DataStep::Payload("dir".into()),
            ];
            path.extend(payload_path);
            assert_invalid(&error, path, cause);
        }
        let context = FreezeCtx::at(
            EnvVars::from_pairs([
                ("PATH", ""),
                ("HOME", if cfg!(windows) { r"C:\h" } else { "/h" }),
            ])
            .unwrap(),
            crate::path::CwdPath::new(if cfg!(windows) {
                r"C:\work".into()
            } else {
                "/work".into()
            })
            .unwrap(),
        );
        let error = decode_capability_map(
            &rec(&[("exec", exec(vec![dir(bare("path"))], vec![]))]),
            "test",
            &context,
        )
        .unwrap_err();
        assert_invalid(
            &error,
            vec![
                DataStep::Field("exec".into()),
                DataStep::Field("allow".into()),
                DataStep::Index(0usize.into()),
                DataStep::Payload("dir".into()),
            ],
            InvalidCause::Grant(GrantFailure::EmptyPathSelector),
        );
    }
}
