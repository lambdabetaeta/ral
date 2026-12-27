use super::{check_exec, check_flag, fs_denial};
use crate::authority::grant::value::{Grant, Side, Target, listed};
use crate::authority::policy::{
    Baseline, EditorVerb, ExecDenial, Flag, FsOp, GrantStack, Program, Refused, ShellVerb, Withheld,
};
use crate::fact::{Denial, PinnedBinary, Resource};
use crate::path::{LexicalPath, MatchedBy};
use crate::test_helper::{Tree, absolute, layer, located, trace};
use std::collections::BTreeMap;
use std::path::Path;

fn stack(layers: impl IntoIterator<Item = Grant>) -> GrantStack {
    crate::test_helper::stack(layers.into_iter().map(layer))
}

/// Reading `read` but not `deny`.
fn reading(read: &[&Path], deny: &[&str]) -> Grant {
    Grant {
        allow: Side {
            read: listed(read.iter().map(absolute)),
            ..Side::default()
        },
        deny: Side {
            read: listed(deny.iter().map(absolute)),
            ..Side::default()
        },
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

fn dir(path: impl AsRef<Path>) -> Target {
    Target::Dir(absolute(path))
}

/// `names` laid in a tempdir.
fn laid(names: &[&str]) -> (tempfile::TempDir, Tree) {
    let tmp = tempfile::tempdir().unwrap();
    let tree = Tree::lay(tmp.path(), names);
    (tmp, tree)
}

/// The pinned file is known by its object, even without an active filesystem
/// grant, and may still be read.
#[test]
fn a_write_onto_a_pinned_binary_is_guarded_before_any_grant_is_consulted() {
    use crate::path::{Located, Reading, Writing};
    crate::authority::sandbox::pin();
    let (open, baseline) = (GrantStack::root(), Baseline::of_host().unwrap());
    let own = std::env::current_exe().unwrap();
    let (_tmp, tree) = laid(&["/other"]);
    let link = tree.path("/link-to-own");
    let linked = std::fs::hard_link(&own, &link).is_ok();
    for (path, guarded) in [(own, true), (tree.path("/other"), false), (link, true)] {
        if !linked && !path.exists() {
            continue;
        }
        let at = LexicalPath::absolute(&path).unwrap();
        assert!(
            open.locate::<Reading, Located>(&baseline, &at).is_ok(),
            "{at:?}"
        );
        let refused = open.judge::<Writing, _>(&baseline, located(&path)).err();
        assert_eq!(
            matches!(refused, Some(Refused::Guarded(PinnedBinary::Ral))),
            guarded,
            "{at:?}: {refused:?}"
        );
        assert_eq!(refused.is_some(), guarded);
    }
}

mod exec_words {
    use super::*;

    fn file(real: &str) -> Program {
        Program::File {
            arg0: real.into(),
            located: Box::new(located(real)),
        }
    }

    fn refusal(grants: &GrantStack, shown: &str, real: &str) -> Denial {
        match check_exec(grants, &Baseline::default(), shown, file(real)) {
            Ok(_) => panic!("{real} should be refused"),
            Err(denial) => *denial,
        }
    }

    /// A missing allowance mentions an enclosing grant only where more than
    /// one layer supplies the axis.
    #[test]
    fn a_missing_allowance_mentions_an_enclosing_grant_only_when_nested() {
        let (_tmp, tree) = laid(&["/x/t", "/other/"]);
        let [outer, only] = ["/x", "/other"].map(|p| exec(vec![dir(tree.path(p))], vec![]));
        let one = refusal(&stack([only.clone()]), "t", &tree.at("/x/t"));
        assert!(
            !one.to_string().contains("some layer's"),
            "{}",
            one.to_string()
        );
        let two = refusal(&stack([outer, only]), "t", &tree.at("/x/t"));
        let told = "some layer's `allow: [run: …]` does not let it run";
        assert!(two.to_string().contains(told), "{}", two.to_string());
        assert!(two.advice()[0].contains("enclosing grant"));
    }

    #[test]
    fn a_refused_bundled_tool_is_admitted_by_its_name_or_with_them_all() {
        let (_tmp, tree) = laid(&["/x/"]);
        let grants = stack([exec(vec![dir(tree.path("/x"))], vec![])]);
        let Err(denial) = check_exec(&grants, &Baseline::default(), "ls", Program::Tool("ls"))
        else {
            panic!("a directory allowance holds no bundled tool");
        };
        let advice = &denial.advice()[0];
        assert!(
            advice.contains("`` `name ls ``, or `` `bundled ``"),
            "{advice}"
        );
    }

    /// A guard refusal and a kernel denial of one exclusion, on either axis,
    /// end in the same remedy.
    #[test]
    fn a_guard_refusal_and_a_kernel_denial_of_one_exclusion_give_one_remedy() {
        use crate::authority::sandbox::{SandboxProjection, interpreter_hint};
        let (_tmp, tree) = laid(&["/x/sh"]);
        let sh = tree.at("/x/sh");
        let x = tree.path("/x");
        let mut by_exec = reading(&[&x], &[]);
        by_exec.allow.run = listed([dir(&x)]);
        by_exec.deny.run = listed([Target::File(absolute(&sh))]);
        for grant in [by_exec, reading(&[&x], &[&sh])] {
            let grants = stack([grant]);
            let refused = refusal(&grants, "t", &sh);
            let guard = &refused.advice()[0];
            let projection = SandboxProjection::of(&grants, &Baseline::default(), None).unwrap();
            let kernel = interpreter_hint(&projection, Path::new(&sh)).unwrap();
            assert!(
                kernel.ends_with(&**guard),
                "guard: {guard}\nkernel: {kernel}"
            );
        }
    }

    /// The record names the program as typed and the exclusion, and never the
    /// target it resolved to.
    #[test]
    fn an_exec_refusal_records_its_name_and_exclusion_alone() {
        let (_tmp, tree) = laid(&["/x/t"]);
        let x = || vec![dir(tree.path("/x"))];
        let denial = refusal(&stack([exec(x(), x())]), "t", &tree.at("/x/t"));
        let check = denial.audit_check().unwrap();
        assert_eq!(check.resource, Resource::Exec);
        assert_eq!(check.fields.keys().collect::<Vec<_>>(), ["deny", "name"]);
        assert_eq!(check.fields["name"], "t");
        assert!(!denial.to_string().contains(&tree.at("/x/t")));
    }

    #[test]
    fn a_link_under_an_admitted_folder_refuses_its_outside_target_without_disclosing_it() {
        let (_tmp, tree) = laid(&["/tools/", "/elsewhere/prog"]);
        let [link, target] = ["/tools/prog", "/elsewhere/prog"].map(|p| tree.at(p));
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let [only, outer] = ["/tools", "/elsewhere"].map(|p| exec(vec![dir(tree.path(p))], vec![]));
        for layers in [vec![only.clone()], vec![outer, only]] {
            let grants = stack(layers);
            assert!(matches!(
                grants.admit(&Baseline::default(), file(&link)),
                Err(ExecDenial::Run(Withheld::MissingAllowance))
            ));
            let denial = refusal(&grants, &link, &link);
            assert_eq!(
                denial.audit_check().unwrap().fields,
                BTreeMap::from([("name".into(), link.clone())])
            );
            let plain = refusal(&grants, &link, &target);
            assert_eq!(denial.to_string(), plain.to_string());
            assert_eq!(denial.advice(), plain.advice());
            let said = format!("{} {:?}", denial, denial.advice());
            assert!(!said.contains(&tree.at("/elsewhere")), "{said}");
        }
    }

    /// A layer reads only what it and the layers beneath it run, so the fs
    /// layer sits beneath the exec layer.
    #[test]
    fn an_unreadable_program_is_refused_for_what_it_reads() {
        let (_tmp, tree) = laid(&["/x/t"]);
        let runs = exec(vec![dir(tree.path("/x"))], vec![]);
        let grants = stack([reading(&[], &[]), runs]);
        let denial = refusal(&grants, "t", &tree.at("/x/t"));
        let told = "may run, but it is not readable";
        assert!(denial.to_string().contains(told), "{}", denial.to_string());
    }

    /// A bundled tool is refused when an fs exclusion covers ral's binary,
    /// which the refusal names.
    #[test]
    fn a_bundled_tool_names_ral_when_its_binary_is_excluded() {
        crate::authority::sandbox::pin();
        let own = std::env::current_exe().unwrap();
        let above = crate::path::utf8(own.parent().unwrap()).unwrap();
        let grants = stack([reading(&[Path::new("/")], &[above])]);
        let baseline = Baseline::of_host().unwrap();
        let Err(denial) = check_exec(&grants, &baseline, "ls", Program::Tool("ls")) else {
            panic!("an fs exclusion over ral's binary refuses a bundled tool");
        };
        for part in [r#""ls" is built into ral"#, "ral's binary"] {
            assert!(denial.to_string().contains(part), "{}", denial.to_string());
        }
    }
}

/// Default APFS answers `SECRET` with `secret`: the walk must spell it as
/// stored, or the deny on `secret` never meets the access.
#[cfg(target_os = "macos")]
#[test]
fn a_case_variant_spelling_meets_the_deny() {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let secret = root.join("secret");
    std::fs::create_dir(&secret).unwrap();
    std::fs::write(secret.join("key"), "x").unwrap();
    if !root.join("SECRET").exists() {
        use std::io::Write;
        let _ = writeln!(
            std::io::stderr(),
            "skip a_case_variant_spelling_meets_the_deny: the volume is case-sensitive"
        );
        return;
    }
    let hidden = crate::path::utf8(&secret).unwrap();
    let grants = stack([reading(&[&root], &[hidden])]);
    let access = trace(root.join("SECRET/key"));
    assert_eq!(access.real().as_path(), secret.join("key"));
    assert!(!grants.admits_fs(&Baseline::default(), FsOp::Read, &access));
}

/// The fact a refused fs check leaves on the trail: which op, at what path,
/// and by which exclusion or pinned binary.
#[test]
fn an_fs_refusal_records_its_op_its_path_and_what_withheld_it() {
    crate::authority::sandbox::pin();
    let (_tmp, tree) = laid(&["/secret"]);
    std::fs::hard_link(tree.path("/secret"), tree.path("/alias")).unwrap();
    let mut writing = reading(&[tree.root()], &[&tree.at("/secret")]);
    writing.allow.write = listed([absolute(tree.root())]);
    let grants = stack([writing]);
    let own = std::env::current_exe().unwrap();
    let (none, host) = (Baseline::default(), Baseline::of_host().unwrap());
    let nothing = stack([reading(&[], &[])]);
    let secret = tree.at("/secret");
    for (grants, baseline, op, at, by) in [
        (&nothing, &none, FsOp::Read, Path::new("/nowhere/x"), None),
        (&nothing, &none, FsOp::Write, Path::new("/nowhere/x"), None),
        (
            &grants,
            &none,
            FsOp::Read,
            &tree.path("/secret"),
            Some(("deny", secret.as_str())),
        ),
        (
            &grants,
            &none,
            FsOp::Write,
            &tree.path("/alias"),
            Some(("deny", &secret)),
        ),
        (
            &GrantStack::root(),
            &host,
            FsOp::Write,
            &own,
            Some(("pinned", "ral")),
        ),
    ] {
        let path = LexicalPath::absolute(at).unwrap();
        let refused = grants.refusal_fs(baseline, op, &trace(at)).unwrap_err();
        if at.ends_with("alias") {
            let by_object = |refused: &Refused| {
                matches!(
                    refused,
                    Refused::Withheld(Withheld::Excluded { matched_by, .. })
                        if *matched_by == MatchedBy::Identity
                )
            };
            assert!(by_object(&refused), "{refused:?}");
        }
        let denial = fs_denial(grants, refused, op, &path);
        let check = denial.audit_check().unwrap();
        assert_eq!(check.resource, Resource::Fs);
        let mut fields = check.fields;
        assert_eq!(fields.remove("op").as_deref(), Some(<&str>::from(op)));
        assert_eq!(fields.remove("path"), Some(path.shown()));
        match by {
            None => assert_eq!(fields, BTreeMap::new()),
            Some((key, value)) => {
                assert_eq!(fields.len(), 1, "{fields:?}");
                assert!(fields[key].contains(value), "{fields:?}");
            }
        }
        assert!(denial.advice().iter().any(|hint| !hint.is_empty()));
    }
}

#[test]
fn a_flag_refusal_names_its_verb_to_the_audit() {
    let grants = stack([Grant {
        allow: Side {
            shell: listed([ShellVerb::Chdir]),
            ..Side::default()
        },
        ..Grant::default()
    }]);
    assert_eq!(
        check_flag(&grants, Flag::Shell(ShellVerb::Chdir), "who"),
        Ok(())
    );
    assert_eq!(
        check_flag(&grants, Flag::Editor(EditorVerb::Tui), "who"),
        Ok(())
    );
    let refused = check_flag(&grants, Flag::Shell(ShellVerb::Detach), "who").unwrap_err();
    assert!(matches!(refused, Denial::Flag { .. }));
    let check = refused.audit_check().expect("a denial is recorded");
    assert_eq!(check.resource, Resource::Shell);
    assert_eq!(check.fields["verb"], "detach");
    assert!(!refused.missing_allowance());
}

#[test]
fn a_denied_verb_is_refused_by_the_list_that_denies_it() {
    let grants = stack([Grant {
        deny: Side {
            shell: listed([ShellVerb::Chdir]),
            ..Side::default()
        },
        ..Grant::default()
    }]);
    let refused = check_flag(&grants, Flag::Shell(ShellVerb::Chdir), "who").unwrap_err();
    let said = format!("{refused} {:?}", refused.advice());
    assert!(said.contains("`deny: [shell: [`chdir]]`"), "{said}");
    assert!(!said.contains("requires `allow:"), "{said}");
}
