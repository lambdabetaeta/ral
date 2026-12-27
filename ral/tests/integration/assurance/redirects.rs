#![cfg(unix)]

//! The fs guard authorises the *object* a redirect lands on, not the name
//! written: a symlink is judged at its target, dangling or not, and a
//! before-image is a read, which writing admits.

use crate::common::{self, Output, Scratch, output, places, ral_command};
use ral_core::test_helper::confinement::admitted;

/// `echo new <op> work/<name>` where `work` is writable, `work/secret` denied
/// and nothing read.
fn redirect(d: &Scratch, flags: &[&str], op: &str, name: &str) -> Output {
    let profile = d.join("profile.ral");
    std::fs::write(
        &profile,
        format!(
            "return [allow: [write: [{}]], deny: [read: [{}]]]\n",
            places(&[&d.join("work")]),
            places(&[&d.join("work/secret")])
        ),
    )
    .unwrap();
    let to = d.join("work").join(name);
    output(
        ral_command()
            .arg("--capabilities")
            .arg(profile)
            .args(flags)
            .arg("-c")
            .arg(format!("echo new {op} '{}'; echo ok", to.display())),
        "",
    )
}

#[test]
fn a_redirect_through_a_link_is_judged_and_lands_at_its_target() {
    let proof = ral_core::require_confinement!();
    let d = Scratch::new("redirect_links");
    for dir in ["work/inner", "outside"] {
        std::fs::create_dir_all(d.join(dir)).unwrap();
    }
    std::fs::write(d.join("work/old"), "OLD-BEFORE-IMAGE\n").unwrap();
    std::fs::write(d.join("work/secret"), "keep\n").unwrap();
    for (link, target) in [
        ("to-old", "old"),
        ("to-new", "inner/new"),
        ("to-secret", "secret"),
        ("out", "../outside/marker"),
    ] {
        std::os::unix::fs::symlink(target, d.join("work").join(link)).unwrap();
    }

    for (op, link, target) in [(">", "to-old", "old"), (">>", "to-new", "inner/new")] {
        let out = redirect(&d, &["--audit"], op, link);
        admitted(&proof, &out, "ok");
        // Writing reads: the grant lists no read, and yet carries the old bytes.
        assert_eq!(
            out.stderr.contains("OLD-BEFORE-IMAGE"),
            link == "to-old",
            "{out:?}"
        );
        let written = std::fs::read_to_string(d.join("work").join(target)).unwrap();
        assert_eq!(written, "new\n");
        assert!(d.join("work").join(link).is_symlink());
    }

    let control = redirect(&d, &[], ">", "control");
    for op in [">", ">>", ">~"] {
        let out = redirect(&d, &[], op, "to-secret");
        common::denied_by_grant(&proof, &control, &out, "ok");
        let out = redirect(&d, &[], op, "out");
        common::unallowed_by_grant(&proof, &control, &out, "ok");
    }
    assert_eq!(
        std::fs::read_to_string(d.join("work/secret")).unwrap(),
        "keep\n"
    );
    assert!(!d.join("outside/marker").exists());
}

/// The granted prefix and an absent target beneath it are resolved alike, as
/// where `/tmp` is a link.
#[test]
fn a_write_under_a_symlinked_prefix_creates_a_file_that_was_absent() {
    let proof = ral_core::require_confinement!();
    let d = Scratch::new("redirect_prefix");
    let (real, link) = (d.join("real"), d.join("link"));
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let out = common::run(
        "redirect_prefix",
        &format!(
            "grant [allow: [write: [{}]]] {{ to-string hi > '{}' }}; echo ok",
            places(&[&link]),
            link.join("new").display()
        ),
    );
    admitted(&proof, &out, "ok");
    assert!(real.join("new").exists());
}
