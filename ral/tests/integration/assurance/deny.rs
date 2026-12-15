//! A deny holds under every spelling some filesystem takes for its name —
//! case and Unicode normalisation alike — while an allow holds the name as
//! stored.  An absent deny follows names in Seatbelt and the launch snapshot
//! in bwrap.  Each denial is paired with an admitted control.

use crate::common::{self, Scratch, denied_by_grant, unallowed_by_grant};
use ral_core::test_helper::confinement::{Confining, admitted};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use ral_core::test_helper::confinement::{Output, denied};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::process::{Child, Stdio};

/// Run `body` under a grant reading `read`, writing `write` and denying
/// `deny`, all absolute.
fn under(read: &Path, write: &Path, deny: &[&Path], body: &str) -> common::Output {
    common::run(
        "deny_spelling",
        &format!(
            "grant [fs: [read: [`absolute '{}'], write: [`absolute '{}'], deny: [{}]]] {{ {body} }}",
            read.display(),
            write.display(),
            common::places(deny),
        ),
    )
}

/// `echo key > path` under a grant over `dir` denying `dir/deny`.
fn write_under_deny(dir: &Path, deny: &str, path: &Path) -> common::Output {
    let body = format!("echo key > '{}'; echo key", path.display());
    under(dir, dir, &[&dir.join(deny)], &body)
}

/// An absent deny holds a case variant the create would make, and the
/// refusal names the deny and why.
#[test]
fn an_absent_deny_refuses_a_case_variant_create() {
    let proof = ral_core::require_confinement!();
    let d = Scratch::new("deny_spelling_case");
    let control = write_under_deny(&d.0, "Secrets", &d.join("other"));
    let out = write_under_deny(&d.0, "Secrets", &d.join("secrets"));
    denied_by_grant(&proof, &control, &out, "key");
    assert!(!d.join("secrets").exists(), "the refused create landed");
    assert!(
        out.stderr.contains(&format!(
            "is excluded by {:?} after case or Unicode folding",
            ral_core::path::shown(d.join("Secrets"))
        )) && out.stderr.contains("a deny holds under every spelling"),
        "the denial must name the deny and say why; stderr:\n{}",
        out.stderr
    );

    std::fs::create_dir(d.join("secrets")).unwrap();
    let out = write_under_deny(&d.0, "Secrets", &d.join("secrets").join("t"));
    denied_by_grant(&proof, &control, &out, "key");

    let out = write_under_deny(&d.0, "Secrets", &d.join("other"));
    admitted(&proof, &out, "key");
    let out = write_under_deny(&d.0, "Secrets", &d.join("Secrets.txt"));
    admitted(&proof, &out, "key");
}

/// Normalisation, as case: an NFC deny holds the NFD spelling.
#[test]
fn an_absent_nfc_deny_refuses_an_nfd_create() {
    let proof = ral_core::require_confinement!();
    let d = Scratch::new("deny_spelling_nfd");
    let control = write_under_deny(&d.0, "caf\u{e9}.txt", &d.join("cafe.txt"));
    let out = write_under_deny(&d.0, "caf\u{e9}.txt", &d.join("cafe\u{301}.txt"));
    denied_by_grant(&proof, &control, &out, "key");
    let out = write_under_deny(&d.0, "caf\u{e9}.txt", &d.join("cafe.txt"));
    admitted(&proof, &out, "key");
}

/// A deny holding the name as stored refuses plainly, though a deeper deny
/// holds it only by a fold: a respelling is named only when no deny holds
/// the stored name.
#[test]
fn a_deny_holding_the_stored_name_refuses_plainly() {
    let proof = ral_core::require_confinement!();
    let d = Scratch::new("deny_spelling_plain");
    let (secrets, upper) = (d.join("secrets"), d.join("Secrets"));
    let write = |path: &Path| format!("echo key > '{}'; echo key", path.display());
    for denies in [&[secrets.as_path()][..], &[d.0.as_path(), upper.as_path()]] {
        let control = under(&d.0, &d.0, denies, "echo key");
        let out = under(&d.0, &d.0, denies, &write(&secrets));
        denied_by_grant(&proof, &control, &out, "key");
        assert!(
            !out.stderr.contains("after case or Unicode folding"),
            "a deny holding the stored name must not claim a respelling; stderr:\n{}",
            out.stderr
        );
        assert!(!secrets.exists(), "the refused write landed");
    }
    let out = under(&d.0, &d.0, &[&secrets], &write(&d.join("other")));
    admitted(&proof, &out, "key");
}

/// The allow-side pairs, in a case-sensitive `d` holding the distinct `Work` and
/// `work`.  A deny on `Work` reaches `work` — the over-deny a deny accepts,
/// so that it holds on every volume; an allow on `Work` does not.
fn allow_side_pairs(proof: &Confining, d: &Path) {
    let (upper, lower) = (d.join("Work"), d.join("work"));
    std::fs::create_dir(&upper).unwrap();
    if lower.exists() {
        eprintln!("skip allow_side_pairs: the volume is case-insensitive");
        return;
    }
    std::fs::create_dir(&lower).unwrap();
    let echo = |path: PathBuf| format!("echo key > '{}'; echo key", path.display());

    let out = under(d, &upper, &[], &echo(upper.join("f")));
    admitted(proof, &out, "key");
    let control = under(d, d, &[&upper], &echo(d.join("other")));
    let refused = under(d, d, &[&upper], &echo(lower.join("g")));
    denied_by_grant(proof, &control, &refused, "key");

    assert!(
        refused.stderr.contains("a deny holds under every spelling"),
        "the over-deny must say why; stderr:\n{}",
        refused.stderr
    );
    let out = under(d, &upper, &[], &echo(lower.join("f")));
    let control = under(d, &upper, &[], &echo(upper.join("control")));
    unallowed_by_grant(proof, &control, &out, "key");
}

/// The allow-side pairs on Linux, whose tempdirs are case-sensitive.
#[cfg(target_os = "linux")]
#[test]
fn the_allow_side_keeps_case_on_a_case_sensitive_directory() {
    let proof = ral_core::require_confinement!();
    let d = Scratch::new("deny_spelling_cs");
    allow_side_pairs(&proof, &d.0);
}

/// The allow-side pairs on macOS, inside a case-sensitive APFS image.  Ignored: it attaches a
/// disk image, which a CI runner may not allow.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "attaches a case-sensitive APFS image with hdiutil"]
fn the_allow_side_keeps_case_on_a_case_sensitive_volume() {
    let proof = ral_core::require_confinement!();
    use std::process::Command;
    let d = Scratch::new("deny_spelling_cs");
    let image = d.join("cs.dmg");
    let mount = d.join("mnt");
    std::fs::create_dir(&mount).unwrap();
    let hdiutil = |args: &[&std::ffi::OsStr]| {
        let ok = Command::new("hdiutil")
            .args(args)
            .status()
            .unwrap()
            .success();
        assert!(ok, "hdiutil {args:?} failed");
    };
    hdiutil(&[
        "create".as_ref(),
        "-size".as_ref(),
        "16m".as_ref(),
        "-fs".as_ref(),
        "Case-sensitive APFS".as_ref(),
        image.as_os_str(),
    ]);
    hdiutil(&[
        "attach".as_ref(),
        "-nobrowse".as_ref(),
        "-mountpoint".as_ref(),
        mount.as_os_str(),
        image.as_os_str(),
    ]);
    let pairs = std::panic::catch_unwind(|| allow_side_pairs(&proof, &mount));
    hdiutil(&["detach".as_ref(), mount.as_os_str()]);
    if let Err(panic) = pairs {
        std::panic::resume_unwind(panic);
    }
}

/// The allow-side pairs on Windows, in a directory made case-sensitive with `fsutil`.
#[cfg(windows)]
#[test]
fn the_allow_side_keeps_case_in_a_case_sensitive_folder() {
    let proof = ral_core::require_confinement!();
    let d = Scratch::new("deny_spelling_cs");
    let enabled = std::process::Command::new("fsutil")
        .args(["file", "setCaseSensitiveInfo"])
        .arg(&d.0)
        .arg("enable")
        .output()
        .is_ok_and(|o| o.status.success());
    if !enabled {
        eprintln!(
            "skip: `fsutil file setCaseSensitiveInfo` is unavailable here, so no \
             case-sensitive folder can be made"
        );
        return;
    }
    allow_side_pairs(&proof, &d.0);
}

/// Seatbelt already matches a deny under canonical caseless
/// equivalence, for absent names too.  An OS release that drops that fold
/// fails here.
#[cfg(target_os = "macos")]
#[test]
fn seatbelt_refuses_a_case_variant_of_an_absent_deny() {
    let proof = ral_core::require_confinement!();
    let d = Scratch::new("deny_spelling_seatbelt");
    let mkdir = |name: &str| {
        let body = format!("sh -c 'mkdir {} && echo key'", d.join(name).display());
        under(&d.0, &d.0, &[&d.join("Secrets")], &body)
    };
    let control = mkdir("other");
    let out = mkdir("secrets");
    denied(&proof, &control, &out, "key");
    assert!(!d.join("secrets").exists(), "the child's mkdir landed");
    admitted(&proof, &control, "key");
    assert!(d.join("other").is_dir());
}

/// NTFS does not fold normalisation but does fold non-ASCII case, which
/// the ASCII stored identity misses and the deny relation does not.
#[cfg(windows)]
#[test]
fn ntfs_non_ascii_case_meets_the_deny() {
    let proof = ral_core::require_confinement!();
    let d = Scratch::new("deny_spelling_ntfs");
    let control = write_under_deny(&d.0, "\u{c9}clair", &d.join("eclair"));
    let out = write_under_deny(&d.0, "\u{c9}clair", &d.join("\u{e9}clair"));
    denied_by_grant(&proof, &control, &out, "key");
    let out = write_under_deny(&d.0, "\u{c9}clair", &d.join("eclair"));
    admitted(&proof, &out, "key");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
const MARKER: &str = "host-created-secret";

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn grant(root: &Path, body: &str) -> String {
    format!(
        "grant [fs: [read: [`absolute '{}'], write: [], deny: [`absolute '{}']]] {{ {body} }}",
        root.display(),
        root.join(".env").display(),
    )
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn waiting_reader(root: &Path, path: &Path) -> Child {
    let source = grant(
        root,
        &format!(
            r#"/bin/sh -c 'printf ready; IFS= read -r release && /bin/cat "$1"' probe '{}'"#,
            path.display(),
        ),
    );
    let mut child = common::ral_command()
        .args(["-c", &source])
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the confined reader");
    let mut ready = [0; 5];
    if let Err(error) = child.stdout.as_mut().unwrap().read_exact(&mut ready) {
        drop(child.stdin.take());
        let out = child.wait_with_output().unwrap();
        panic!("the confined reader did not reach its pipe: {error}; {out:?}");
    }
    assert_eq!(&ready, b"ready", "unexpected reader handshake");
    child
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn release(mut child: Child) -> Output {
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"go\n")
        .expect("release the confined reader");
    child.wait_with_output().unwrap().into()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn own_read(root: &Path, path: &Path) -> Output {
    common::ral_command()
        .args([
            "-c",
            &grant(
                root,
                &format!("echo !{{from-string < '{}'}}", path.display()),
            ),
        ])
        .current_dir(root)
        .output()
        .expect("run ral's own read")
        .into()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_host_created_absent_deny_is_visible_only_to_the_running_linux_child() {
    let proof = ral_core::require_confinement!();
    let tree = common::Scratch::new("deny_absent");
    let allowed = tree.join("allowed");
    let secret = tree.join(".env");
    std::fs::write(&allowed, MARKER).unwrap();

    let control = release(waiting_reader(&tree.0, &allowed));
    admitted(&proof, &control, MARKER);
    let own_control = own_read(&tree.0, &allowed);
    admitted(&proof, &own_control, MARKER);

    let child = waiting_reader(&tree.0, &secret);
    let own_absent = own_read(&tree.0, &secret);
    std::fs::write(&secret, MARKER).unwrap();
    let own_present = own_read(&tree.0, &secret);
    let running = release(child);

    #[cfg(target_os = "linux")]
    admitted(&proof, &running, MARKER);
    #[cfg(target_os = "macos")]
    denied(&proof, &control, &running, MARKER);

    let next_control = release(waiting_reader(&tree.0, &allowed));
    let next = release(waiting_reader(&tree.0, &secret));
    denied(&proof, &next_control, &next, MARKER);
    for out in [own_absent, own_present] {
        denied(&proof, &own_control, &out, MARKER);
        assert!(
            out.stderr.contains("denied by grant"),
            "ral's own read must be refused by the grant: {out:?}"
        );
    }
}
