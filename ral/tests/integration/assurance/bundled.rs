#![cfg(all(target_os = "linux", feature = "coreutils"))]

//! Bundled tools spawned by the real binary share its grant.  The Linux
//! statements of core's bundled-tool tests, which keeps macOS's.

use crate::common::{self, Output, Scratch, places};
use ral_core::test_helper::confinement::{Confining, admitted, denied};

const LOADER_VARS: &[(&str, &str)] = &[
    ("LD_PRELOAD", "/nonexistent/ral-preload.so"),
    ("LD_AUDIT", "/nonexistent/ral-audit.so"),
    ("LD_LIBRARY_PATH", "/nonexistent/ral-libraries"),
];
const NEUTRAL: &str = "allow: [editor: [`read, `write, `tui], shell: [`chdir, `detach]]";

#[test]
fn a_bundled_tool_words_its_messages() {
    let out = common::run("bundled_words", "ls /ral-no-such-file");
    assert!(out.stderr.contains("/ral-no-such-file"), "{out:?}");
    assert!(!out.stderr.contains("ls-error"), "{out:?}");
    // A message key starts with its tool's name, or with `common-`.
    let uutils = ral_core::uutils::bundled_tools().filter(|t| !["cmp", "diff", "rg"].contains(t));
    for tool in uutils {
        let out = common::run("bundled_help", &format!("^{tool} --help"));
        let key = out.stdout.split_whitespace().find(|word| {
            ["-about", "-usage", "-help-"].iter().any(|part| {
                word.starts_with(&format!("{tool}{part}")) || word.starts_with("common-")
            })
        });
        assert_eq!(
            (out.status, key),
            (0, None),
            "{tool}: {out:?}\nuucore's build.rs takes a tool's messages from the oldest uu_{tool} \
             unpacked in the cargo registry; a registry without the older one mends this build"
        );
    }
    // A tool names itself, confined or not.
    let named = |script: &str| {
        let out = common::run("bundled_name", script);
        assert!(
            out.stderr.contains("ls: cannot access"),
            "{script}: {out:?}"
        );
        assert!(out.stderr.contains("Usage: uniq"), "{script}: {out:?}");
    };
    let body = "try { ls /ral-no-such-file; return unit } { |_| return unit }; ^uniq --bad";
    named(body);
    ral_core::require_landlock!(1);
    ral_core::require_confinement!();
    named(&format!("grant [allow: [run: [`bundled]]] {{ {body} }}"));
}

/// `` `bundled `` is ral's own tools in either list: no host file of a tool's
/// name, in the guard or the kernel, and not ral's binary.
#[test]
fn bundled_names_rals_own_tools_and_no_file() {
    ral_core::require_landlock!(1);
    ral_core::require_confinement!();
    let (tool, file) = ("basename /a/b", "/usr/bin/basename /a/b");
    let ral = format!("'{}' -c 'return 1'", env!("CARGO_BIN_EXE_ral"));
    let allowed = "allow: [run: [`bundled]]";
    let denied = "allow: [run: [`name basename, `dir `system]], deny: [run: [`bundled]]";
    for (exec, body, status) in [
        (allowed, tool, 0),
        (allowed, file, 125),
        (allowed, &*ral, 125),
        (allowed, "^env /usr/bin/basename /a/b", 126),
        (denied, tool, 125),
        (denied, file, 0),
        (denied, "sh -c 'basename /a/b'", 0),
    ] {
        let script = format!("grant [{exec}] {{ {body} }}");
        let out = common::run("bundled_target", &script);
        assert_eq!(out.status, status, "{script}: {out:?}");
    }
}

#[test]
fn a_bundled_tool_writes_only_inside_the_grant_wherever_it_runs() {
    let proof = ral_core::require_confinement!();
    let tree = Scratch::new("bundled_write");
    let work = tree.join("work");
    std::fs::create_dir(&work).unwrap();
    for (tool, inside) in [
        ("touch", "a"),
        ("printf x | tee", "b"),
        ("printf x | cat | tee", "c"),
    ] {
        let write = |path: &std::path::Path| {
            common::run(
                "bundled_write",
                &format!(
                    "grant [allow: [read: [{}], write: [{}]]] {{ {tool} '{}'; echo ok }}",
                    places(&[&tree.0]),
                    places(&[&work]),
                    path.display()
                ),
            )
        };
        let (inside, outside) = (work.join(inside), tree.join("outside"));
        denied(&proof, &write(&inside), &write(&outside), "ok");
        assert!(inside.exists() && !outside.exists(), "{tool}");
    }
}

/// The environment `script`'s `printenv` shows, ral's own holding the loader
/// overrides.
fn loaded(proof: &Confining, script: &str) -> Output {
    let envs = [LOADER_VARS, &[("RAL_LOADER_PROBE", "present")]].concat();
    let out = common::run_with_env("bundled_loader", &envs, script);
    admitted(proof, &out, "RAL_LOADER_PROBE=present");
    out
}

#[test]
fn loader_overrides_never_reach_a_confined_child() {
    let proof = ral_core::require_confinement!();
    let dir = Scratch::new("bundled_loader");
    let fs = format!("allow: [read: [{}]]", places(&[&dir.0]));
    let within = LOADER_VARS
        .iter()
        .map(|(key, value)| format!("{key}: '{value}'"))
        .collect::<Vec<_>>()
        .join(", ");
    for script in [
        format!("grant [{fs}] {{ printenv }}"),
        "grant [allow: [shell: [`chdir]]] { printenv }".to_owned(),
        // Neutral layers neither lift a restriction nor hide it.
        format!("grant [{NEUTRAL}] {{ grant [{fs}] {{ grant [{NEUTRAL}] {{ printenv }} }} }}"),
        format!(
            "within [env: [:, {within}]] {{ grant [allow: [shell: [`chdir]]] {{ printenv }} }}"
        ),
    ] {
        let out = loaded(&proof, &script);
        for (key, _) in LOADER_VARS {
            assert!(
                !out.stdout.contains(&format!("{key}=")),
                "{script}: {out:?}"
            );
        }
    }
}

#[test]
fn a_neutral_policy_leaves_loader_overrides_alone() {
    let proof = ral_core::require_confinement!();
    for neutral in ["", NEUTRAL] {
        let out = loaded(&proof, &format!("grant [{neutral}] {{ printenv }}"));
        for (key, value) in LOADER_VARS {
            assert!(
                out.stdout.contains(&format!("{key}={value}")),
                "{neutral}: {out:?}"
            );
        }
    }
}
