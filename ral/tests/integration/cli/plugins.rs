//! Plugins end to end: a plugin is a module the rc links by `use`, applied to
//! its options in `plugins:`.  Every manifest is judged before the rc is
//! applied, so a wrong one refuses the whole rc.

use crate::common::{link, rc_home, repl};
use ral_core::test_helper::rc_source;
use std::path::{Path, PathBuf};

/// The module `dir/name.ral`: `before`, then a `plugin` of its options `o`
/// whose manifest has `handlers`.
fn module(dir: &Path, name: &str, before: &str, handlers: &str) -> PathBuf {
    let path = dir.join(format!("{name}.ral"));
    let manifest = format!("[name: {name}, adds: [`handlers {handlers}]]");
    std::fs::write(
        &path,
        format!("{before}\nlet plugin = {{ |o| {manifest} }}\n"),
    )
    .unwrap();
    path
}

/// An rc linking each module and applying it to its options, one a line.
fn rc_listing(plugins: &[(&Path, &str)], overrides: &[(&str, &str)]) -> String {
    let (links, elements): (Vec<_>, Vec<_>) = (plugins.iter().enumerate())
        .map(|(i, (path, options))| {
            let name = format!("_p{i}");
            let element = format!("\n        !{{${name}[plugin] {options}}},");
            (link(&name, path), element)
        })
        .unzip();
    let list = format!("[{}\n    ]", elements.concat());
    let keys = [&[("plugins", list.as_str())], overrides].concat();
    format!("{}{}", links.concat(), rc_source(&keys))
}

/// Each plugin's options take the type its own function gives them, and a
/// handler keeps the private helper its module defined.
#[test]
fn listed_plugins_install_their_handlers_at_options_of_their_own_types() {
    let dir = tempfile::tempdir().unwrap();
    let alpha = module(
        dir.path(),
        "alpha",
        "let _say = { |word args| echo $word ...$args }",
        "[:, ping-alpha: { _say !{get $o key none} }]",
    );
    let beta = module(
        dir.path(),
        "beta",
        "",
        "[:, ping-beta: { |args| echo \"beta $o[depth]\" }]",
    );
    let (_home, env) = rc_home(&rc_listing(
        &[
            (&alpha, "[:, key: ctrl-t]"),
            (&beta, "[depth: 3, quiet: true]"),
        ],
        &[],
    ));
    let out = repl(&["-i"], &env, "ping-alpha there\nping-beta\n");
    assert!(
        out.stdout.contains("ctrl-t there") && out.stdout.contains("beta 3"),
        "{out:?}"
    );
}

/// The rc is checked whole, at the element that is wrong, before any of it
/// runs, a module's top level included.
#[test]
fn a_mistyped_manifest_refuses_the_rc_before_anything_runs() {
    const RAN: &str = "echo must-not-run";
    let dir = tempfile::tempdir().unwrap();
    let module = |name, handlers| module(dir.path(), name, RAN, handlers);
    let whole = module("whole", "[:]");
    let mistyped = module("mistyped", "[:, greet: 3]");
    let keyed = module("keyed", "[:, k: { |args| echo !{get $o key none} }]");
    let partial = dir.path().join("partial.ral");
    std::fs::write(&partial, "let plugin = { |_| [name: partial] }").unwrap();
    for (plugin, options, says) in [
        (&mistyped, "[:]", "Int"),
        // Options are typed by application: a map is wanted.
        (
            &keyed,
            "[key: alt-q]",
            "a record and a map are different types",
        ),
        (&partial, "[:]", "adds: []"),
    ] {
        let rc = rc_listing(&[(&whole, "[:]"), (plugin, options)], &[]);
        let line = 1 + rc.lines().position(|l| l.contains("!{$_p1")).unwrap();
        let (_home, env) = rc_home(&rc);
        let at = format!("{}:{line}:", ral_core::path::shown(env[0].1.join("ral/rc")));
        let out = repl(&["-i"], &env, "echo alive\n");
        for part in ["skipped, since it does not compile", &at, says] {
            assert!(out.stderr.contains(part), "{plugin:?}, {part}: {out:?}");
        }
        assert!(
            out.stdout.contains("alive") && !out.stdout.contains("must-not-run"),
            "{out:?}"
        );
    }
}

/// The record that once named plugins by their files, and a plugin left
/// unapplied, are each refused in a line that says which, at its line.
#[test]
fn a_plugin_list_of_the_wrong_shape_is_told_in_a_short_message() {
    let dir = tempfile::tempdir().unwrap();
    let greeter = module(dir.path(), "greeter", "", "[:]");
    for (plugins, says) in [
        (
            "[greeter: [:]]",
            [
                "expected a list of plugins, got a record",
                "plugins: [!{$_shipped[zoxide] [:, key: alt-z]}]",
            ],
        ),
        (
            "[$_p[plugin]]",
            [
                "expected the record `plugin`, got a block",
                "applied to its arguments: `!{$f …}`",
            ],
        ),
    ] {
        let rc = format!(
            "{}{}",
            link("_p", &greeter),
            rc_source(&[("plugins", plugins)])
        );
        let line = 1 + rc.lines().position(|l| l.contains("plugins:")).unwrap();
        let (_home, env) = rc_home(&rc);
        let at = format!("{}:{line}:", ral_core::path::shown(env[0].1.join("ral/rc")));
        let out = repl(&["-i"], &env, "");
        for part in [says[0], says[1], &at] {
            assert!(out.stderr.contains(part), "{plugins}, {part}: {out:?}");
        }
        assert!(
            !out.stderr.contains("thunk") && !out.stderr.contains("U("),
            "{out:?}"
        );
    }
}

/// A relative `use` in the rc is read against the rc's own directory, not the
/// working directory.
#[test]
fn a_relative_use_in_the_rc_anchors_at_the_rcs_directory() {
    let (_home, env) = rc_home(&rc_listing(
        &[(Path::new("plugins/greeter.ral"), "[:]")],
        &[],
    ));
    let plugins = env[0].1.join("ral/plugins");
    std::fs::create_dir(&plugins).unwrap();
    module(
        &plugins,
        "greeter",
        "",
        "[:, hail: { |args| echo hail-from-plugin }]",
    );
    let out = repl(&["-i"], &env, "hail\n");
    assert!(out.stdout.contains("hail-from-plugin"), "{out:?}");
}

/// A plugin runs while the rc's tail is evaluated, so its failure refuses the
/// rc before any setting is committed.
#[test]
fn a_plugin_failing_at_run_time_refuses_the_rc() {
    let dir = tempfile::tempdir().unwrap();
    let failing = dir.path().join("failing.ral");
    std::fs::write(&failing, "let plugin = { |_| fail plugin-boom }").unwrap();
    let (_home, env) = rc_home(&rc_listing(
        &[(&failing, "[:]")],
        &[(
            "theme",
            r#"[value-prefix: `set "» ", value-color: `inherit]"#,
        )],
    ));
    let out = repl(&["-i"], &env, "let n = 41\n$n\n");
    assert!(
        out.stderr.contains("plugin-boom") && out.stderr.contains("sourcing stopped"),
        "{out:?}"
    );
    assert!(
        out.stdout.contains("=> 41"),
        "the theme was committed: {out:?}"
    );
}

/// The example rc applies as it stands, with ral's plugins where it says.
#[cfg(unix)]
#[test]
fn the_example_rc_applies() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let (_home, env) = rc_home(&std::fs::read_to_string(repo.join("docs/rc.example")).unwrap());
    std::os::unix::fs::symlink(repo.join("plugins"), env[0].1.join("ral/plugins")).unwrap();
    let out = repl(&["-i"], &env, "");
    assert!(out.stdout.contains("ready"), "{out:?}");
}
