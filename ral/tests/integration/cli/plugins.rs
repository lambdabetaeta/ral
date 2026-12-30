//! Plugins end to end: a plugin is a module that `plugins.ral` links by `use`
//! and applies to its options.  The file is read after the rc, and judged
//! whole: a wrong one installs no plugin and costs the rc nothing.

use crate::common::{diagnostics, link, output, plugins_ral, ral_command, rc_home, repl};
use ral_core::test_helper::{plugins_source, rc_source};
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

/// A plugins file linking each module and applying it to its options, one a
/// line.
fn listing(plugins: &[(&Path, &str)]) -> String {
    let (links, elements): (Vec<_>, Vec<_>) = (plugins.iter().enumerate())
        .map(|(i, (path, options))| {
            let name = format!("_p{i}");
            let element = format!("\n    !{{${name}[plugin] {options}}},");
            (link(&name, path), element)
        })
        .unzip();
    let list = format!("[{}\n]", elements.concat());
    format!("{}{}", links.concat(), plugins_source(&list))
}

type Env = Vec<(&'static str, PathBuf)>;

/// A config directory holding `rc`, and `plugins` as its plugins file.
fn home(rc: &str, plugins: &str) -> (tempfile::TempDir, Env) {
    let (dir, env) = rc_home(rc);
    plugins_ral(&env[0].1, plugins);
    (dir, env)
}

/// Where `env`'s plugins file is shown to be.
fn shown(env: &Env) -> String {
    ral_core::path::shown(env[0].1.join("ral").join("plugins.ral"))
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
    let file = listing(&[
        (&alpha, "[:, key: ctrl-t]"),
        (&beta, "[depth: 3, quiet: true]"),
    ]);
    let (_home, env) = home(&rc_source(&[]), &file);
    let out = repl(&["-i"], &env, "ping-alpha there\nping-beta\n");
    assert!(
        out.stdout.contains("ctrl-t there") && out.stdout.contains("beta 3"),
        "{out:?}"
    );
}

/// The file is checked whole, at the element that is wrong, before any of it
/// runs, a module's top level included; the rc stands.
#[test]
fn a_mistyped_manifest_installs_no_plugin_and_keeps_the_rc() {
    const RAN: &str = "echo must-not-run";
    let dir = tempfile::tempdir().unwrap();
    let module = |name, handlers| module(dir.path(), name, RAN, handlers);
    let whole = module("whole", "[:, hail: { |args| echo from-whole }]");
    let mistyped = module("mistyped", "[:, greet: $[3]]");
    let keyed = module("keyed", "[:, k: { |args| echo !{get $o key none} }]");
    let partial = dir.path().join("partial.ral");
    std::fs::write(&partial, "let plugin = { |_| [name: partial] }").unwrap();
    let rc = rc_source(&[
        ("handlers", "[:, mine: { |args| echo from-rc }]"),
        ("startup", "`set { echo started }"),
    ]);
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
        let file = listing(&[(&whole, "[:]"), (plugin, options)]);
        let line = 1 + file.lines().position(|l| l.contains("!{$_p1")).unwrap();
        let (_home, env) = home(&rc, &file);
        let at = format!("{}:{line}:", shown(&env));
        let out = repl(&["-i"], &env, "mine\nhail\n");
        for part in [
            "skipped, since it does not compile; no plugin was installed",
            &at,
            says,
        ] {
            assert!(out.stderr.contains(part), "{plugin:?}, {part}: {out:?}");
        }
        for part in ["started", "from-rc"] {
            assert!(out.stdout.contains(part), "{plugin:?}, {part}: {out:?}");
        }
        assert!(
            !out.stdout.contains("from-whole") && !out.stdout.contains("must-not-run"),
            "{out:?}"
        );
    }
}

/// The record that once named plugins by their files, and a plugin left
/// unapplied, are each refused in words that show how to list one.
#[test]
fn a_plugin_list_of_the_wrong_shape_is_told_in_a_short_message() {
    let dir = tempfile::tempdir().unwrap();
    let greeter = module(dir.path(), "greeter", "", "[:]");
    for (plugins, says) in [
        ("[greeter: [:]]", "expected a list of plugins, got a record"),
        ("[$_p[plugin]]", "expected the record `plugin`, got a block"),
    ] {
        let file = format!("{}{}", link("_p", &greeter), plugins_source(plugins));
        let line = 1 + file.lines().position(|l| l.contains("plugins:")).unwrap();
        let (_home, env) = home(&rc_source(&[]), &file);
        let at = format!("{}:{line}:", shown(&env));
        let out = repl(&["-i"], &env, "");
        let shows = "!{$p[zoxide] [`key alt-z]}";
        for part in [says, shows, "use plugins/shipped.ral", &at] {
            assert!(out.stderr.contains(part), "{plugins}, {part}: {out:?}");
        }
        assert!(
            !out.stderr.contains("thunk") && !out.stderr.contains("U("),
            "{out:?}"
        );
    }
}

/// `z` fails where it goes nowhere, so nothing after it runs elsewhere.
#[test]
fn a_jump_that_finds_nothing_fails() {
    let zoxide = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/zoxide.ral");
    let file = format!(
        "{}{}",
        link("_z", &zoxide),
        plugins_source("[!{$_z[plugin] []}]")
    );
    let (_home, env) = home(&rc_source(&[]), &file);
    let line =
        "within [handlers: [:, zoxide: { |_| fail [status: 1, message: none] }]] { z nosuch }";
    let out = repl(&["-i"], &env, &format!("{line}; echo RAN\n"));
    assert!(!out.stdout.contains("RAN\n"), "{out:?}");
}

/// An option the plugin does not take is refused where it is applied, before
/// anything runs, naming the option meant.
#[test]
fn a_misspelled_option_is_refused_naming_the_one_meant() {
    let zoxide = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/zoxide.ral");
    let file = format!(
        "{}echo must-not-run\n{}",
        link("_z", &zoxide),
        plugins_source("[!{$_z[plugin] [`kye alt-z]}]")
    );
    let (_home, env) = home(&rc_source(&[]), &file);
    let out = repl(&["-i"], &env, "");
    for part in ["`kye", "`key", "no plugin was installed"] {
        assert!(out.stderr.contains(part), "{part}: {out:?}");
    }
    assert!(!out.stdout.contains("must-not-run"), "{out:?}");
}

/// A relative `use` in the file is read against its own directory, not the
/// working directory.
#[test]
fn a_relative_use_anchors_at_the_plugins_files_directory() {
    let (_home, env) = home(
        &rc_source(&[]),
        &listing(&[(Path::new("plugins/greeter.ral"), "[:]")]),
    );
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

/// A plugin that fails while the file runs, and a command handler that the rc
/// defines too, each cost the plugins alone.
#[test]
fn a_plugins_file_refused_at_run_time_keeps_the_rc() {
    let dir = tempfile::tempdir().unwrap();
    let failing = dir.path().join("failing.ral");
    std::fs::write(
        &failing,
        "let plugin = { |_| fail [status: 1, message: plugin-boom] }",
    )
    .unwrap();
    let clashing = module(
        dir.path(),
        "clashing",
        "",
        "[:, mine: { |args| echo theirs }]",
    );
    let rc = rc_source(&[("handlers", "[:, mine: { |args| echo from-rc }]")]);
    for (plugin, says) in [
        (&failing, &["plugin-boom"][..]),
        (&clashing, &["plugin 'clashing'", "mine"]),
    ] {
        let (_home, env) = home(&rc, &listing(&[(plugin, "[:]")]));
        let out = repl(&["-i"], &env, "mine\n");
        for part in says.iter().chain(&["no plugin was installed"]) {
            assert!(out.stderr.contains(part), "{part}: {out:?}");
        }
        assert!(out.stdout.contains("from-rc"), "{out:?}");
    }
}

/// A refused rc does not stop the plugins file from being read, `exit` in it
/// ends the session, and `--norc` reads neither.
#[test]
fn the_plugins_file_is_read_beside_a_refused_rc_and_not_under_norc() {
    let dir = tempfile::tempdir().unwrap();
    let hail = module(dir.path(), "hail", "", "[:, hail: { |args| echo hailed }]");
    let listed = listing(&[(&hail, "[:]")]);
    let exiting = format!("exit 23\n{}", plugins_source("[]"));
    for (args, rc, plugins, hailed, status) in [
        (&["-i"][..], "return 1", &*listed, true, None),
        (&["-i"], "", &exiting, false, Some(23)),
        (&["-i", "--norc"], "", &listed, false, None),
        (&["-i", "--norc"], "", &exiting, false, None),
    ] {
        let (_home, env) = home(rc, plugins);
        let out = repl(args, &env, "echo alive\nhail\n");
        assert_eq!(
            out.stdout.contains("alive"),
            status.is_none(),
            "{args:?}: {out:?}"
        );
        assert_eq!(out.stdout.contains("hailed"), hailed, "{args:?}: {out:?}");
        if let Some(status) = status {
            assert_eq!(out.status, status, "{out:?}");
        }
    }
}

/// No plugins file is no plugins, and nothing is said or made.
#[test]
fn a_session_without_a_plugins_file_says_nothing_of_it() {
    let (_home, env) = rc_home(&rc_source(&[]));
    let out = output(ral_command().args(["-i"]).envs(env.iter().cloned()), "");
    assert_eq!(diagnostics(&out.stderr), "");
    assert!(!env[0].1.join("ral/plugins.ral").exists());
}

/// An rc that still lists plugins is told where they go.
#[test]
fn an_rc_with_a_plugins_key_is_told_of_the_plugins_file() {
    let rc = rc_source(&[]).replace("return [", "return [\n    plugins: [],");
    let (_home, env) = rc_home(&rc);
    let out = repl(&["-i"], &env, "");
    for part in ["plugins", "listed in `plugins.ral`, beside the rc"] {
        assert!(out.stderr.contains(part), "{part}: {out:?}");
    }
}

/// The example rc and the example plugins file apply as they stand, with ral's
/// plugins where they say.
#[cfg(unix)]
#[test]
fn the_example_startup_files_apply() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let read = |name| std::fs::read_to_string(repo.join("docs").join(name)).unwrap();
    let (_home, env) = home(&read("rc.example"), &read("plugins.example.ral"));
    std::os::unix::fs::symlink(repo.join("plugins"), env[0].1.join("ral/plugins")).unwrap();
    let out = repl(&["-i"], &env, "");
    assert!(out.stdout.contains("ready"), "{out:?}");
    assert!(!out.stderr.contains("plugins.ral"), "{out:?}");
}
