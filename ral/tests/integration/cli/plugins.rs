//! Plugins end to end: a plugin is a module the rc links by `use`, applied to
//! its options in `plugins:`.  Every manifest is judged before the rc is
//! applied, so a wrong one refuses the whole rc.

use crate::common::{Output, diagnostics, link, rc_home, repl};
use ral_core::test_helper::rc_source;
use std::path::{Path, PathBuf};

/// `source` written to `dir/name.ral`.
fn module(dir: &Path, name: &str, source: &str) -> PathBuf {
    let path = dir.join(format!("{name}.ral"));
    std::fs::write(&path, source).unwrap();
    path
}

/// An rc linking each module and listing its manifest at `options`, one
/// element a line, its other keys `overrides` or blank.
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

/// `rc`'s path and the 1-based line `fragment` starts on, as a report
/// locates it.
fn located(env: &[(&str, PathBuf)], rc: &str, fragment: &str) -> String {
    let at = rc.find(fragment).expect("the rc holds the fragment");
    let line = rc[..at].matches('\n').count() + 1;
    format!("{}:{line}:", ral_core::path::shown(env[0].1.join("ral/rc")))
}

/// The rc was refused before it ran, and the shell started anyway.
#[track_caller]
fn refused(out: &Output) {
    assert!(
        out.stderr.contains("skipped, since it does not compile"),
        "{}",
        diagnostics(&out.stderr)
    );
    assert!(out.stdout.contains("alive"), "{out:?}");
}

#[test]
fn a_listed_plugin_installs_a_handler() {
    let dir = tempfile::tempdir().unwrap();
    let greeter = module(
        dir.path(),
        "greeter",
        "let plugin = { |_| [name: greeter, handlers: [:, hail: { |args| echo hail-from-plugin }], hooks: [], keybindings: []] }",
    );
    let (_home, env) = rc_home(&rc_listing(&[(&greeter, "[:]")], &[]));
    let out = repl(&["-i"], &env, "hail\n");
    assert_eq!(
        out.stdout.matches("hail-from-plugin").count(),
        1,
        "{}{}",
        out.stdout,
        out.stderr
    );
}

/// A handler keeps the private helper its module defined.
#[test]
fn a_plugin_handler_calls_a_helper_its_module_held() {
    let dir = tempfile::tempdir().unwrap();
    let greeter = module(
        dir.path(),
        "greeter",
        "let _greet = { |word args| echo $word ...$args }\n\
         let plugin = { |_| [name: greeter, handlers: [:, hail: { _greet hail-from-plugin }], hooks: [], keybindings: []] }\n",
    );
    let (_home, env) = rc_home(&rc_listing(&[(&greeter, "[:]")], &[]));
    let out = repl(&["-i"], &env, "hail there\n");
    assert!(
        out.stdout.contains("hail-from-plugin there"),
        "{}{}",
        out.stdout,
        out.stderr
    );
}

/// Each plugin's options take the type its own function gives them: a map
/// for one, a record for another, in one list.
#[test]
fn plugins_take_options_of_their_own_types() {
    let dir = tempfile::tempdir().unwrap();
    let alpha = module(
        dir.path(),
        "alpha",
        "let plugin = { |o| [name: alpha, handlers: [:, ping-alpha: { |args| echo \"alpha !{get $o key none}\" }], hooks: [], keybindings: []] }",
    );
    let beta = module(
        dir.path(),
        "beta",
        "let plugin = { |o| [name: beta, handlers: [:, ping-beta: { |args| echo \"beta $o[depth]\" }], hooks: [], keybindings: []] }",
    );
    let (_home, env) = rc_home(&rc_listing(
        &[
            (&alpha, "[:, key: ctrl-t]"),
            (&beta, "[depth: 3, quiet: true]"),
        ],
        &[],
    ));
    let out = repl(&["-i"], &env, "ping-alpha\nping-beta\n");
    assert!(
        out.stdout.contains("alpha ctrl-t") && out.stdout.contains("beta 3"),
        "{}{}",
        out.stdout,
        out.stderr
    );
}

/// Options are typed by application: a plugin reading a map, given a record,
/// is refused where the rc applies it.
#[test]
fn options_of_the_wrong_type_are_refused_at_the_application() {
    let dir = tempfile::tempdir().unwrap();
    let keyed = module(
        dir.path(),
        "keyed",
        "let plugin = { |o| [name: keyed, handlers: [:], hooks: [], keybindings: [[key: !{get $o key alt-q}, guard: `always, handler: { |_| return () }]]] }",
    );
    let rc = rc_listing(&[(&keyed, "[key: alt-q]")], &[]);
    let (_home, env) = rc_home(&rc);
    let out = repl(&["-i"], &env, "echo alive\n");
    refused(&out);
    assert!(
        out.stderr.contains(&located(&env, &rc, "!{$_p0")),
        "{}",
        diagnostics(&out.stderr)
    );
}

/// A manifest lacking a key is refused at its element, offered the blank.
#[test]
fn a_manifest_lacking_a_key_is_refused_at_its_element() {
    let dir = tempfile::tempdir().unwrap();
    let whole = module(
        dir.path(),
        "whole",
        "let plugin = { |_| [name: whole, handlers: [:], hooks: [], keybindings: []] }",
    );
    let partial = module(
        dir.path(),
        "partial",
        "let plugin = { |_| [name: partial, handlers: [:], hooks: []] }",
    );
    let rc = rc_listing(&[(&whole, "[:]"), (&partial, "[:]")], &[]);
    let (_home, env) = rc_home(&rc);
    let out = repl(&["-i"], &env, "echo alive\n");
    refused(&out);
    let stderr = diagnostics(&out.stderr);
    assert!(
        stderr.contains(&located(&env, &rc, "!{$_p1")) && stderr.contains("keybindings: []"),
        "{stderr}"
    );
}

/// The rc is checked whole before any of it runs, a module's top level
/// included.
#[test]
fn an_ill_typed_manifest_refuses_the_rc_before_anything_runs() {
    let dir = tempfile::tempdir().unwrap();
    let greeter = module(
        dir.path(),
        "greeter",
        "echo must-not-run\nlet plugin = { |_| [name: greeter, handlers: [:, greet: 3], hooks: [], keybindings: []] }",
    );
    let rc = rc_listing(&[(&greeter, "[:]")], &[]);
    let (_home, env) = rc_home(&rc);
    let out = repl(&["-i"], &env, "echo alive\n");
    refused(&out);
    assert!(
        out.stderr.contains(&located(&env, &rc, "!{$_p0")),
        "{}",
        diagnostics(&out.stderr)
    );
    assert!(!out.stdout.contains("must-not-run"), "{out:?}");
}

/// A relative `use` in the rc is read against the rc's own directory, not
/// the working directory.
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
        "let plugin = { |_| [name: greeter, handlers: [:, hail: { |args| echo hail-from-plugin }], hooks: [], keybindings: []] }",
    );
    let out = repl(&["-i"], &env, "hail\n");
    assert!(
        out.stdout.contains("hail-from-plugin"),
        "{}{}",
        out.stdout,
        diagnostics(&out.stderr)
    );
}

/// A plugin runs while the rc's tail is evaluated, so its failure refuses the
/// rc before any setting is committed.
#[test]
fn a_plugin_failing_at_run_time_refuses_the_rc() {
    let dir = tempfile::tempdir().unwrap();
    let failing = module(
        dir.path(),
        "failing",
        "let plugin = { |_| fail plugin-boom }",
    );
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
        out.stdout.contains("=> 41") && !out.stdout.contains("» 41"),
        "the rc's theme must not be committed: {out:?}"
    );
}
