//! `--check` agrees with a real run, and evaluates nothing of the script.

use crate::common::{self, Output, Scratch, output, ral, ral_command};
use serde_json::{Value, json};

fn report(out: &Output) -> Value {
    serde_json::from_str(&common::diagnostics(&out.stderr))
        .unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

/// A batch session has no editor builtins: the name is a command's in both.
#[test]
fn an_editor_builtin_is_an_external_in_batch() {
    let script = r#"_ed-history "hi" $[1] | from-json"#;
    let checked = ral(&["--check", "-c", script]);
    assert_eq!(checked.status, 0, "{checked:?}");
    let ran = ral(&["-c", script]);
    assert_eq!(ran.status, 127, "{ran:?}");
    assert!(
        ran.stderr.contains("_ed-history: command not found"),
        "{ran:?}"
    );
}

#[test]
fn dash_i_checks_against_the_interactive_shell() {
    let misused = r"_ed-history $[1] $[1]";
    let checked = ral(&["-i", "--check", "-c", misused]);
    assert_eq!(checked.status, 125, "{checked:?}");
    assert!(checked.stderr.contains("[T0010]"), "{checked:?}");

    let plugins = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins");
    for folder in [plugins.clone(), plugins.join("lib")] {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "ral") {
                let path = ral_core::path::shown(path);
                let checked = ral(&["-i", "--check", &path]);
                assert_eq!(checked.status, 0, "{path}: {checked:?}");
            }
        }
    }
}

#[test]
fn check_links_modules_without_evaluating_them_or_the_importer() {
    let dir = Scratch::new("check_no_evaluation");
    std::fs::write(
        dir.join("module.ral"),
        "echo module\nlet id = { |value| return $value }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("importer.ral"),
        "echo importer\nlet m = use './module.ral'\necho !{$m[id] $[1]} !{$m[id] 'a'}\n",
    )
    .unwrap();
    let importer = ral_core::path::shown(dir.join("importer.ral"));
    let checked = ral(&["--check", "--audit", &importer]);
    assert_eq!(
        (checked.status, checked.stdout.as_str()),
        (0, ""),
        "{checked:?}"
    );
    assert_eq!(
        report(&checked),
        json!({"outcome": {"tag": "checked"}, "trail": []})
    );
    let ran = ral(&[&importer]);
    assert_eq!(
        (ran.status, ran.stdout.as_str()),
        (0, "importer\nmodule\n1 a\n"),
        "{ran:?}"
    );
}

#[test]
fn check_and_run_refuse_an_unlinkable_module_alike_before_anything_runs() {
    let dir = Scratch::new("check_module_refusals");
    std::fs::write(dir.join("broken.ral"), "echo module-ran\nlet = \n").unwrap();
    for (module, code) in [("missing.ral", "U0001"), ("broken.ral", "P0001")] {
        let script = format!(
            "echo importer-ran\nuse '{}'\n",
            ral_core::path::shown(dir.join(module))
        );
        let [checked, ran] = [
            &["--check", "--audit", "-c", &script][..],
            &["--audit", "-c", &script],
        ]
        .map(|args| {
            let out = ral(args);
            assert_eq!(
                (out.status, out.stdout.as_str()),
                (125, ""),
                "{args:?}: {out:?}"
            );
            report(&out)
        });
        assert_eq!(checked, ran, "{module}");
        assert_eq!(ran["outcome"]["tag"], "static", "{ran}");
        assert_eq!(ran["outcome"]["payload"]["status"], 125, "{ran}");
        let rendered = ran["outcome"]["payload"]["rendered"].as_str().unwrap();
        assert!(
            rendered.contains(code) && rendered.contains(module),
            "{ran}"
        );
    }
}

/// A profile governs what is linked, and the refusal leaves its check, sited at
/// the written `use`, in the trail.
#[test]
fn check_and_run_deny_the_same_module_read_and_stamp_its_use() {
    let dir = Scratch::new("check_profile_denial");
    for module in ["allowed.ral", "denied.ral"] {
        std::fs::write(dir.join(module), "echo module-ran\n").unwrap();
        std::fs::write(
            dir.join(&format!("uses-{module}")),
            format!("echo importer-ran\nuse './{module}'\n"),
        )
        .unwrap();
    }
    std::fs::write(
        dir.join("profile.ral"),
        format!(
            "return [allow: [read: [{}]], deny: [read: [{}]]]\n",
            common::places(&[&dir.0]),
            common::places(&[&dir.join("denied.ral")]),
        ),
    )
    .unwrap();
    let under = |flags: &[&str], script: &str| {
        output(
            ral_command()
                .arg("--capabilities")
                .arg(dir.join("profile.ral"))
                .args(flags)
                .arg(dir.join(script)),
            "",
        )
    };
    let control = under(&[], "uses-allowed.ral");
    assert_eq!(control.stdout, "importer-ran\nmodule-ran\n", "{control:?}");
    assert_eq!(under(&["--check"], "uses-allowed.ral").status, 0);

    let outcomes = [&["--check", "--audit"][..], &["--audit"]].map(|flags| {
        let out = under(flags, "uses-denied.ral");
        assert_eq!(
            (out.status, out.stdout.as_str()),
            (125, ""),
            "{flags:?}: {out:?}"
        );
        let report = report(&out);
        assert_eq!(report["trail"].as_array().unwrap().len(), 1, "{report}");
        let check = &report["trail"][0];
        assert_eq!(
            check["site"],
            json!({
                "script": ral_core::path::shown(dir.join("uses-denied.ral")),
                "line": 2,
                "col": 5,
            })
        );
        let fact = &check["what"]["payload"];
        assert_eq!(check["what"]["tag"], "check", "{report}");
        assert_eq!(fact["resource"]["tag"], "fs", "{report}");
        assert_eq!(fact["decision"]["tag"], "denied", "{report}");
        assert_eq!(fact["fields"]["op"], "read", "{report}");
        report["outcome"].clone()
    });
    assert_eq!(outcomes[0], outcomes[1]);
    let rendered = outcomes[0]["payload"]["rendered"].as_str().unwrap();
    for part in [
        "U0001",
        "denied by grant",
        "an allowance cannot override an exclusion",
    ] {
        assert!(rendered.contains(part), "{part}: {rendered}");
    }
}

#[test]
fn a_profile_is_evaluated_even_for_a_check_and_under_the_recursion_limit() {
    let dir = Scratch::new("check_boot_recursion");
    let profile = dir.join("profile.ral");
    std::fs::write(
        &profile,
        "echo profile-boot\n\
         let f = { |n| if $[$n <= 0] { return $[0] } else { let prev = f $[$n - 1]; return $[$n + $prev] } }\n\
         let total = f $[100]\n\
         return [deny: [net: [`any]]]\n",
    )
    .unwrap();
    for (limit, status) in [("4096", 0), ("64", 125)] {
        let out = output(
            ral_command()
                .args(["--check", "--recursion-limit", limit, "--capabilities"])
                .arg(&profile)
                .args(["-c", "echo importer-ran"]),
            "",
        );
        assert_eq!(
            (out.status, out.stdout.as_str()),
            (status, "profile-boot\n"),
            "{out:?}"
        );
        assert_eq!(
            out.stderr.contains("recursion limit exceeded (64 frames)"),
            status != 0,
            "{out:?}"
        );
    }
}

/// A profile that reads `args` is given them under either check.
#[test]
fn both_checks_give_a_profile_the_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile.ral");
    let source = "let [name] = args\nreturn [allow: [read: [`cwd $name]]]\n";
    std::fs::write(&profile, source).unwrap();
    let profile = profile.to_str().unwrap();
    for as_which in [&["--check"][..], &["-i", "--check"]] {
        let rest = ["--capabilities", profile, "-c", "echo hi", "abc"];
        let checked = ral(&[as_which, &rest].concat());
        assert_eq!(checked.status, 0, "{as_which:?}: {checked:?}");
    }
}
