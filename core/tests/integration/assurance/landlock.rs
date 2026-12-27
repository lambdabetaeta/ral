#![cfg(target_os = "linux")]

//! Landlock judges aliases encountered during subtraction by inode.

use ral_core::authority::grant::freeze::{GrantResolver, Selector};
use ral_core::authority::grant::toolchains::Toolchain;
use ral_core::authority::grant::value::{Grant, Side, Target, listed};
use ral_core::authority::policy::GrantStack;
use ral_core::environ::EnvVars;
use ral_core::test_helper::confinement::{Output, admitted, denied, run};
use ral_core::test_helper::{absolute, layer, process_cwd, stack};
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::Command;

const SYSTEM: Target = Target::Select(Selector::Toolchain(Toolchain::System));

const NAMESPACE: &str = "RAL_TEST_LANDLOCK_ALIASES";
const TEST: &str = "assurance::landlock::encountered_bind_aliases_preserve_exec_exclusions";

fn bind(source: &Path, target: &Path) -> bool {
    let source = CString::new(source.as_os_str().as_bytes()).unwrap();
    let target = CString::new(target.as_os_str().as_bytes()).unwrap();
    // SAFETY: both paths are NUL-terminated; MS_BIND needs no data.
    if unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            libc::MS_BIND,
            std::ptr::null(),
        )
    } == 0
    {
        return true;
    }
    let error = std::io::Error::last_os_error();
    if matches!(error.raw_os_error(), Some(libc::EPERM | libc::EACCES)) {
        ral_core::errln!(
            "skip {TEST}: private namespace refused bind {source:?} at {target:?}: {error}"
        );
        return false;
    }
    panic!("cannot bind {source:?} at {target:?}: {error}");
}

fn exercise(root: &Path) {
    for (source, target) in [
        ("holding", "holding/loop"),
        ("holding/excluded", "listed/excluded-alias"),
        ("holding", "listed/holding-alias"),
    ] {
        if !bind(&root.join(source), &root.join(target)) {
            return;
        }
    }
    let proof = ral_core::require_confinement!();
    ral_core::require_landlock!(1);
    let under = |name: &str| absolute(root.join(name));
    let caps = Grant {
        allow: Side {
            read: listed([absolute(root)]),
            run: listed([
                Target::File(absolute("/bin/sh")),
                Target::Dir(absolute(root)),
            ]),
            ..Side::default()
        },
        deny: Side {
            run: listed([
                Target::Dir(under("holding/excluded")),
                Target::File(under("holding/blocked")),
                Target::File(under("listed/blocked")),
            ]),
            ..Side::default()
        },
    };
    let grants = stack([layer(caps)]);
    let launch = |name: &str| {
        run(
            grants.clone(),
            &format!(
                "/bin/sh -c 'exec \"$1\" ok' sh '{}'",
                root.join(name).display()
            ),
        )
    };
    let control = launch("control/ok");
    admitted(&proof, &control, "ok");
    for prefix in ["holding", "holding/loop", "listed/holding-alias"] {
        let allowed = launch(&format!("{prefix}/ok"));
        admitted(&proof, &allowed, "ok");
        for suffix in ["excluded/tool", "blocked"] {
            let refused = launch(&format!("{prefix}/{suffix}"));
            denied(&proof, &allowed, &refused, "ok");
        }
    }
    let listed = launch("listed/ok");
    admitted(&proof, &listed, "ok");
    for name in [
        "listed/excluded-alias/tool",
        "listed/blocked",
        "listed/file-alias",
    ] {
        denied(&proof, &listed, &launch(name), "ok");
    }
}

const HELPER: &str = "/usr/lib/systemd/systemd";
const GITS: [&str; 2] = ["/usr/bin/git", "/usr/lib/git-core/git"];

fn running(allow: &[Target], deny: &[&str]) -> Grant {
    Grant {
        allow: Side {
            run: listed(allow.to_vec()),
            ..Side::default()
        },
        deny: Side {
            run: listed((deny.iter()).map(|name| Target::Name((*name).into()))),
            ..Side::default()
        },
    }
}

/// `program --version`, started by ral and by a child, under `grants`.
fn versions(grants: &[Grant], program: &str) -> [Output; 2] {
    started(&stack(grants.iter().cloned().map(layer)), program)
}

/// [`versions`], `grants` having been read where `PATH` was `search`.
fn versions_on(search: &str, grants: &[Grant], program: &str) -> [Output; 2] {
    let env = EnvVars::from_pairs([("PATH", search)]).expect("`PATH` is not reserved");
    let reader = GrantResolver::at(env, process_cwd());
    let read = |grant: &Grant| {
        (grant.clone().resolve("test grant", &reader)).expect("a test grant resolves")
    };
    started(&stack(grants.iter().map(read)), program)
}

fn started(grants: &GrantStack, program: &str) -> [Output; 2] {
    let child = format!("/bin/sh -c '{program} --version; exit 0'");
    [format!("{program} --version"), child].map(|line| run(grants.clone(), &line))
}

/// Whether this host keeps the programs these tests run where Debian does.
fn as_debian() -> bool {
    let found = GITS
        .iter()
        .chain([&HELPER])
        .all(|at| Path::new(at).is_file());
    if !found {
        ral_core::errln!("skip: no systemd or git where Debian installs them");
    }
    found
}

/// What the system installed runs from its own folder, and a denied name in a
/// folder that is searched does not, whether ral starts it or a child does.
#[test]
fn a_helper_of_the_system_runs_and_a_denied_name_does_not() {
    let proof = ral_core::require_confinement!();
    ral_core::require_landlock!(1);
    if !as_debian() {
        return;
    }
    let grants = [running(&[SYSTEM], &["git"])];
    for ran in versions(&grants, HELPER) {
        admitted(&proof, &ran, "systemd 2");
    }
    for git in GITS {
        let [control, _] = versions(&[running(&[SYSTEM], &[])], git);
        for refused in versions(&grants, git) {
            denied(&proof, &control, &refused, "git version");
        }
    }
}

/// A child finds a denied name in a library folder only if the grant names that
/// folder, or one in it, whatever `system` is beside, above or beneath it; a
/// file that `PATH` finds for the name is denied wherever it is.
#[test]
fn a_library_folder_named_by_a_grant_is_searched() {
    let proof = ral_core::require_confinement!();
    ral_core::require_landlock!(1);
    if !as_debian() {
        return;
    }
    let deny = &["systemd"];
    // No file is found for the name, which leaves the name alone to deny.
    let unfound = "";
    let [_, control] = versions_on(unfound, &[running(&[SYSTEM], &[])], HELPER);
    let [ral, child] = versions_on(unfound, &[running(&[SYSTEM], deny)], HELPER);
    denied(&proof, &control, &ral, "systemd 2");
    // A host that links `libexec` to `lib` has `system` search its libraries.
    if std::fs::canonicalize("/usr/libexec").is_ok_and(|at| at == Path::new("/usr/lib")) {
        denied(&proof, &control, &child, "systemd 2");
    } else {
        admitted(&proof, &child, "systemd 2");
    }
    let holding = "/usr/lib/systemd";
    for refused in versions_on(holding, &[running(&[SYSTEM], deny)], HELPER) {
        denied(&proof, &control, &refused, "systemd 2");
    }
    for at in ["/lib", "/usr/lib/systemd"] {
        let bin = ["/usr/bin", "/bin"].map(|at| Target::Dir(absolute(at)));
        let named = [&[Target::Dir(absolute(at))], &bin[..]].concat();
        let both = [&[SYSTEM], &named[..]].concat();
        for grants in [
            vec![running(&named, deny)],
            vec![running(&both, deny)],
            vec![running(&named, deny), running(&[SYSTEM], &[])],
            vec![running(&[SYSTEM], &[]), running(&named, deny)],
            vec![running(&named, &[]), running(&[SYSTEM], deny)],
            vec![running(&both, &[]), running(&[SYSTEM], deny)],
        ] {
            let [_, refused] = versions_on(unfound, &grants, HELPER);
            denied(&proof, &control, &refused, "systemd 2");
        }
    }
}

#[test]
fn encountered_bind_aliases_preserve_exec_exclusions() {
    if let Some(root) = std::env::var_os(NAMESPACE) {
        exercise(Path::new(&root));
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in [
        "holding/excluded",
        "holding/loop",
        "listed/excluded-alias",
        "listed/holding-alias",
        "control",
    ] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    for name in [
        "holding/ok",
        "holding/blocked",
        "holding/excluded/tool",
        "listed/ok",
        "listed/blocked",
        "control/ok",
    ] {
        ral_core::test_helper::copy_program(Path::new("/bin/echo"), &root.join(name));
    }
    std::fs::hard_link(root.join("holding/blocked"), root.join("listed/file-alias")).unwrap();
    let out = Command::new("unshare")
        .args(["--mount", "--propagation", "private"])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", TEST, "--nocapture"])
        .env(NAMESPACE, root)
        .env("LC_ALL", "C")
        .output();
    let out = match out {
        Ok(out) => out,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            ral_core::errln!("skip {TEST}: unshare is unavailable: {error}");
            return;
        }
        Err(error) => panic!("cannot start the private mount namespace: {error}"),
    };
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success()
        && stderr.starts_with("unshare: unshare failed:")
        && (stderr.contains("Operation not permitted") || stderr.contains("Permission denied"))
    {
        ral_core::errln!("skip {TEST}: private mount namespace refused: {stderr}");
        return;
    }
    assert!(
        out.status.success(),
        "private namespace test failed ({}):\nstdout: {}\nstderr: {stderr}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("1 passed"),
        "the nested run must run exactly {TEST}: rename it in step with TEST; stdout:\n{stdout}"
    );
    eprint!("{stderr}");
}
