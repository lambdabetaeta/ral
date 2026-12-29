//! Loader overrides, whether set after the inert parent has started or by a
//! `within`, never reach a confined child.

#[cfg(all(feature = "coreutils", target_os = "macos"))]
use ral_core::test_helper::confinement::{Confining, Output};
#[cfg(unix)]
use ral_core::test_helper::confinement::{admitted, run};
#[cfg(unix)]
use ral_core::test_helper::stack;
#[cfg(all(feature = "coreutils", target_os = "macos"))]
use std::io::Write;

#[cfg(all(feature = "coreutils", target_os = "macos"))]
const LOADER_VARS: &[(&str, &str)] = &[
    ("DYLD_INSERT_LIBRARIES", "/usr/lib/libSystem.B.dylib"),
    ("DYLD_LIBRARY_PATH", "/nonexistent/ral-libraries"),
];
#[cfg(all(feature = "coreutils", target_os = "macos"))]
const MARKER: &str = "RAL_LOADER_PROBE=present";
#[cfg(all(feature = "coreutils", target_os = "macos"))]
const FULL_VERBS: &str = "allow: [editor: [`read, `write, `tui], shell: [`chdir, `detach]]";

#[cfg(all(feature = "coreutils", target_os = "macos"))]
pub(crate) fn fixture() {
    let Some(source) = std::env::var_os("RAL_LOADER_PARENT") else {
        return;
    };
    // SAFETY: this fixture runs before libtest starts any threads.
    unsafe {
        std::env::remove_var("RAL_LOADER_PARENT");
        for (key, value) in LOADER_VARS {
            std::env::set_var(key, value);
        }
        std::env::set_var("RAL_LOADER_PROBE", "present");
    }
    let out = run(stack([]), source.to_str().expect("a UTF-8 probe"));
    std::io::stdout().write_all(out.stdout.as_bytes()).unwrap();
    std::io::stderr().write_all(out.stderr.as_bytes()).unwrap();
    std::process::exit(out.status);
}

#[cfg(all(feature = "coreutils", target_os = "macos"))]
fn child_env(source: &str) -> Output {
    let mut parent = std::process::Command::new(std::env::current_exe().unwrap());
    parent.env("RAL_LOADER_PARENT", source);
    for (key, _) in LOADER_VARS {
        parent.env_remove(key);
    }
    parent
        .output()
        .expect("the inert loader parent starts")
        .into()
}

#[cfg(all(feature = "coreutils", target_os = "macos"))]
fn stripped(proof: &Confining, source: &str) -> Output {
    let out = child_env(source);
    admitted(proof, &out, MARKER);
    for (key, _) in LOADER_VARS {
        assert!(
            !out.stdout.contains(&format!("{key}=")),
            "loader override reached the confined child: {out:?}"
        );
    }
    out
}

#[cfg(all(feature = "coreutils", target_os = "macos"))]
#[test]
fn loader_overrides_never_reach_a_confined_child() {
    let proof = ral_core::require_confinement!();
    let dir = tempfile::tempdir().unwrap();
    stripped(
        &proof,
        &format!(
            "grant [allow: [read: [`absolute '{}']]] {{ printenv }}",
            dir.path().display()
        ),
    );
}

#[cfg(all(feature = "coreutils", target_os = "macos"))]
#[test]
fn within_overrides_never_reach_a_confined_child() {
    let proof = ral_core::require_confinement!();
    let vars = LOADER_VARS
        .iter()
        .map(|(key, value)| format!("{key}: '{value}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let out = stripped(
        &proof,
        &format!(
            "within [env: [:, {vars}, RAL_LOADER_WITHIN: 'present']] {{ grant [allow: [shell: [`chdir]]] {{ printenv }} }}"
        ),
    );
    admitted(&proof, &out, "RAL_LOADER_WITHIN=present");
}

#[cfg(all(feature = "coreutils", target_os = "macos"))]
#[test]
fn a_withheld_verb_strips_loader_overrides() {
    let proof = ral_core::require_confinement!();
    stripped(&proof, "grant [allow: [shell: [`chdir]]] { printenv }");
}

#[cfg(all(feature = "coreutils", target_os = "macos"))]
#[test]
fn neutral_layers_around_a_restriction_keep_stripping() {
    let proof = ral_core::require_confinement!();
    let dir = tempfile::tempdir().unwrap();
    for neutral in [
        "",
        "allow: [editor: [`read, `write, `tui]]",
        "allow: [shell: [`chdir, `detach]]",
        FULL_VERBS,
    ] {
        stripped(
            &proof,
            &format!(
                "grant [{neutral}] {{ grant [allow: [read: [`absolute '{}']]] {{ grant [{neutral}] {{ printenv }} }} }}",
                dir.path().display(),
            ),
        );
    }
}

#[cfg(all(feature = "coreutils", target_os = "macos"))]
#[test]
fn a_neutral_policy_leaves_loader_overrides_alone() {
    let proof = ral_core::require_confinement!();
    for neutral in [
        "",
        "allow: [editor: [`read, `write, `tui]]",
        "allow: [shell: [`chdir, `detach]]",
        FULL_VERBS,
    ] {
        let out = child_env(&format!("grant [{neutral}] {{ printenv }}"));
        admitted(&proof, &out, MARKER);
        for (key, value) in LOADER_VARS {
            assert!(
                out.stdout.contains(&format!("{key}={value}")),
                "an ambient child lost a loader override: {out:?}"
            );
        }
    }
}

#[cfg(all(feature = "coreutils", target_os = "linux"))]
const LOADER_VARS: &[&str] = &["LD_PRELOAD", "LD_AUDIT", "LD_LIBRARY_PATH"];

#[cfg(all(feature = "coreutils", target_os = "linux"))]
#[test]
fn within_overrides_never_reach_a_confined_child() {
    let proof = ral_core::require_confinement!();
    let vars = LOADER_VARS
        .iter()
        .map(|key| format!("{key}: '/nonexistent/ral-loader'"))
        .collect::<Vec<_>>()
        .join(", ");
    let out = run(
        stack([]),
        &format!(
            "within [env: [:, {vars}, RAL_LOADER_WITHIN: 'present']] {{ grant [allow: [shell: [`chdir]]] {{ /usr/bin/printenv }} }}"
        ),
    );
    admitted(&proof, &out, "RAL_LOADER_WITHIN=present");
    for key in LOADER_VARS {
        assert!(
            !out.stdout.contains(&format!("{key}=")),
            "loader override reached the confined child: {out:?}"
        );
    }
}

/// ral starts a launcher outside the sandbox, which so must not hear what a
/// script tells its program. The program's parent began with what the launcher
/// had, and with the `PWD` that bwrap sets.
#[cfg(target_os = "linux")]
#[test]
fn a_launcher_is_told_nothing_of_the_programs_environment() {
    let proof = ral_core::require_confinement!();
    let out = run(
        stack([]),
        "within [env: [:, RAL_TOLD: 'present']] { grant [deny: [net: [`any]]] {
             ^/bin/sh -c 'echo \"program: $RAL_TOLD\"; echo parent:; cat /proc/$PPID/environ'
         } }",
    );
    admitted(&proof, &out, "program: present");
    let (_, parent) = out.stdout.split_once("parent:").expect("the script ran on");
    let mut told = parent.trim().split_terminator('\0');
    assert!(told.all(|var| var.starts_with("PWD=")), "{out:?}");
}

#[cfg(unix)]
#[test]
fn a_confined_program_sees_the_environment_that_an_unconfined_one_sees() {
    let proof = ral_core::require_confinement!();
    // On musl a test's binary serves no bundled tool; ral itself does.
    let bundled = cfg!(all(feature = "coreutils", not(target_env = "musl"))).then_some("printenv");
    for program in std::iter::once("^/usr/bin/env").chain(bundled) {
        let seen = |grant: &str| {
            let out = run(
                stack([]),
                &format!(
                    "within [env: [:, LD_RUN_PATH: '/a b', RAL_EMPTY: '', RAL_SET: 'é = 1']] {{ grant [{grant}] {{ {program} }} }}"
                ),
            );
            admitted(&proof, &out, "LD_RUN_PATH=/a b");
            let mut lines: Vec<_> = out.stdout.lines().map(str::to_owned).collect();
            lines.sort();
            lines
        };
        // Withholding a verb confines no program, and strips the loader's variables alike.
        let free = seen("allow: [shell: [`chdir]]");
        assert_eq!(seen("deny: [net: [`any]]"), free, "{program}");
    }
}
