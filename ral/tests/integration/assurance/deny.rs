//! A deny holds under every spelling some filesystem takes for its name —
//! case and Unicode normalisation alike — while an allow holds the name as
//! stored.  An absent deny follows names in Seatbelt and the launch snapshot
//! in bwrap.  Each denial is paired with an admitted control.

#[cfg(any(target_os = "linux", windows))]
use crate::common::unallowed_by_grant;
use crate::common::{self, Scratch, denied_by_grant};
#[cfg(any(target_os = "linux", windows))]
use ral_core::test_helper::confinement::Confining;
use ral_core::test_helper::confinement::admitted;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use ral_core::test_helper::confinement::{Output, denied};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::io::{Read, Write};
use std::path::Path;
#[cfg(any(target_os = "linux", windows))]
use std::path::PathBuf;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::process::{Child, Stdio};

/// Run `body` under a grant reading `read`, writing `write` and denying
/// `deny`, all absolute.
fn under(read: &Path, write: &Path, deny: &[&Path], body: &str) -> common::Output {
    common::run(
        "deny_spelling",
        &format!(
            "grant [allow: [read: [`absolute '{}'], write: [`absolute '{}']], deny: [read: [{}]]] {{ {body} }}",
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

/// An absent deny holds the spelling a create would make, in case and in
/// Unicode normalisation, and the refusal names the deny and why.
#[test]
fn an_absent_deny_refuses_a_case_variant_create() {
    let proof = ral_core::require_confinement!();
    let d = Scratch::new("deny_spelling_case");
    let control = write_under_deny(&d.0, "Secrets", &d.join("Secrets.txt"));
    admitted(&proof, &control, "key");
    for (deny, made) in [("Secrets", "secrets"), ("caf\u{e9}", "cafe\u{301}")] {
        let out = write_under_deny(&d.0, deny, &d.join(made));
        denied_by_grant(&proof, &control, &out, "key");
        let said = format!(
            "is excluded by `deny: [read: …]` of {:?}, a name that some filesystem takes for the same",
            ral_core::path::shown(d.join(deny))
        );
        assert!(out.stderr.contains(&said), "{said}: {out:?}");
        assert!(!d.join(made).exists(), "the refused create landed");
    }
}

/// The allow-side pairs, in a case-sensitive `d` holding the distinct `Work` and
/// `work`.  A deny on `Work` reaches `work` — the over-deny a deny accepts,
/// so that it holds on every volume; an allow on `Work` does not.
#[cfg(any(target_os = "linux", windows))]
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
        "grant [allow: [read: [`absolute '{}']], deny: [read: [`absolute '{}']]] {{ {body} }}",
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
    let read = child.stdout.as_mut().unwrap().read_exact(&mut ready);
    if read.is_err() || &ready != b"ready" {
        drop(child.stdin.take());
        panic!("no handshake: {:?}", child.wait_with_output());
    }
    child
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn release(mut child: Child) -> Output {
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"go\n").unwrap();
    child.wait_with_output().unwrap().into()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn own_read(root: &Path, path: &Path) -> Output {
    let body = format!("echo !{{from-string < '{}'}}", path.display());
    common::ral(&["-c", &grant(root, &body)])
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
