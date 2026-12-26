#![cfg(target_os = "linux")]

//! Landlock judges aliases encountered during subtraction by inode.

use ral_core::authority::grant::freeze::Selector;
use ral_core::authority::grant::toolchains::{Toolchain, expand};
use ral_core::authority::grant::value::{ExecTable, FsTable, Grant, Target};
use ral_core::test_helper::confinement::{Output, admitted, denied, run};
use ral_core::test_helper::{absolute, layer, stack};
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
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
        fs: Some(FsTable {
            read: vec![absolute(root)],
            ..FsTable::default()
        }),
        exec: Some(ExecTable {
            allow: vec![
                Target::File(absolute("/bin/sh")),
                Target::Dir(absolute(root)),
            ],
            deny: vec![
                Target::Dir(under("holding/excluded")),
                Target::File(under("holding/blocked")),
                Target::File(under("listed/blocked")),
            ],
        }),
        ..Grant::default()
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
        exec: Some(ExecTable {
            allow: allow.to_vec(),
            deny: (deny.iter())
                .map(|name| Target::Name((*name).into()))
                .collect(),
        }),
        ..Grant::default()
    }
}

/// `program --version`, started by ral and by a child, under `grants`.
fn versions(grants: &[Grant], program: &str) -> [Output; 2] {
    let child = format!("/bin/sh -c '{program} --version; exit 0'");
    [format!("{program} --version"), child]
        .map(|line| run(stack(grants.iter().cloned().map(layer)), &line))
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

/// The folders of `system` other than its libraries that hold [`HELPER`]'s or
/// lie in it, and so have it searched; and what this host makes of each.
fn helper_searched() -> (Vec<PathBuf>, String) {
    let folder = Path::new(HELPER).parent().expect("a file has a folder");
    let rows = expand(Toolchain::System, None).expect("`system` expands");
    let searched = (rows.iter())
        .filter(|at| {
            !["/usr/lib", "/usr/lib64", "/usr/share"]
                .map(Path::new)
                .contains(&at.as_path())
        })
        .filter(|at| {
            std::fs::canonicalize(at)
                .is_ok_and(|real| folder.starts_with(&real) || real.starts_with(folder))
        })
        .cloned()
        .collect();
    let at = (rows.iter().map(PathBuf::as_path))
        .chain([folder, Path::new(HELPER), Path::new("/proc/self")])
        .map(|at| {
            let held = std::fs::metadata(at)
                .map(|m| format!("uid {} mode {:o} links {}", m.uid(), m.mode(), m.nlink()));
            format!(
                "{} -> {:?}, {held:?}",
                at.display(),
                std::fs::canonicalize(at)
            )
        });
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let beneath = mounts.lines().filter(|line| line.contains(" /usr"));
    let host = at.chain(beneath.map(str::to_owned)).collect::<Vec<_>>();
    (searched, host.join("\n"))
}

/// A grant that names a library folder, or one in it, keeps a child from a
/// denied name there, whatever `system` is beside, above or beneath it.
#[test]
fn a_library_folder_named_by_a_grant_is_searched() {
    let proof = ral_core::require_confinement!();
    ral_core::require_landlock!(1);
    if !as_debian() {
        return;
    }
    let (searched, host) = helper_searched();
    assert!(
        searched.is_empty(),
        "`system` searches {HELPER}'s folder by {searched:?}\n{host}"
    );
    let deny = &["systemd"];
    let [_, control] = versions(&[running(&[SYSTEM], &[])], HELPER);
    let [ral, child] = versions(&[running(&[SYSTEM], deny)], HELPER);
    denied(&proof, &control, &ral, "systemd 2");
    assert!(
        child.status == 0 && child.stdout.contains("systemd 2"),
        "a child was refused what `system` alone does not search: {child:?}\n{host}"
    );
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
            let [_, refused] = versions(&grants, HELPER);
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
