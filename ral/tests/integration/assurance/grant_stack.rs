//! A stack's authority is the meet of its layers: exclusions join, allowances
//! meet, and an exclusion beats every allowance however specific.

use crate::common::{self, Output, Scratch, places};
use ral_core::test_helper::confinement::admitted;
#[cfg(unix)]
use ral_core::test_helper::confinement::denied;
use std::path::Path;

/// `body` under an fs layer of `outer`'s reads, writes and denies, and under
/// `inner`'s within it.
fn stacked(outer: [&[&Path]; 3], inner: [&[&Path]; 3], body: &str) -> Output {
    let layer = |[read, write, deny]: [&[&Path]; 3]| {
        format!(
            "allow: [read: [{}], write: [{}]], deny: [read: [{}]]",
            places(read),
            places(write),
            places(deny)
        )
    };
    common::run(
        "grant_stack",
        &format!(
            "grant [{}] {{ grant [{}] {{ {body} }} }}",
            layer(outer),
            layer(inner)
        ),
    )
}

#[test]
fn a_write_needs_every_layers_allowance_and_no_layers_deny() {
    let proof = ral_core::require_confinement!();
    let d = Scratch::new("stack_meet");
    let [root, a, b] = [d.0.clone(), d.join("a"), d.join("b")];
    let [root, a, b] = [root.as_path(), a.as_path(), b.as_path()];
    for dir in [a, b] {
        std::fs::create_dir(dir).unwrap();
    }
    let all: &[&Path] = &[root];
    for (outer, inner, refusal) in [
        ([all, all, &[]], [all, &[a], &[]], None),
        (
            [all, &[b], &[]],
            [all, &[a], &[]],
            Some("grant does not allow"),
        ),
        ([all, all, &[]], [all, all, &[a]], Some("denied by grant")),
        ([all, all, &[a]], [all, &[a], &[]], Some("denied by grant")),
    ] {
        let file = a.join("f");
        let body = format!("echo x > '{}'; echo written", ral_core::path::shown(&file));
        let out = stacked(outer, inner, &body);
        let Some(refusal) = refusal else {
            admitted(&proof, &out, "written");
            std::fs::remove_file(file).unwrap();
            continue;
        };
        assert!(
            out.status != 0 && out.stderr.contains(refusal),
            "{outer:?} {inner:?}: {out:?}"
        );
        assert!(
            !file.exists(),
            "{outer:?} {inner:?}: the refused write landed"
        );
    }
}

/// Allows meet at their resolved forms: an inner grant through a symlink
/// cannot escape the outer ceiling, in the guard or in a child.
#[cfg(unix)]
#[test]
fn a_symlinked_inner_grant_cannot_escape_the_outer_ceiling() {
    let proof = ral_core::require_confinement!();
    let d = Scratch::new("stack_symlink");
    let (within, outside) = (d.join("within"), d.join("outside"));
    for dir in [&within.join("sub"), &outside] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("f"), "escaped\n").unwrap();
    }
    let link = within.join("link");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let read = |inner: &Path, body: &str| {
        let body = body.replace('F', &inner.join("f").display().to_string());
        stacked([&[&within], &[], &[]], [&[inner], &[], &[]], &body)
    };
    for body in ["echo !{from-string < 'F'}", "sh -c 'cat F'"] {
        let control = read(&within.join("sub"), body);
        admitted(&proof, &control, "escaped");
        denied(&proof, &control, &read(&link, body), "escaped");
    }
}

/// What a confined program links in the project is no grant of where it leads,
/// when the grant is read again.
#[cfg(unix)]
#[test]
fn a_link_planted_under_a_grant_is_no_grant_when_it_is_read_again() {
    let proof = ral_core::require_confinement!();
    let d = Scratch::new("stack_planted");
    let (project, outside) = (d.join("project"), d.join("outside"));
    for dir in [&project, &outside] {
        std::fs::create_dir(dir).unwrap();
    }
    std::fs::write(outside.join("key"), "secret\n").unwrap();
    let (data, bin) = (project.join("data"), project.join("bin"));
    let key = data.join("key");
    let shown = ral_core::path::shown;
    let writing = format!("allow: [write: [{}]]", places(&[&project]));
    for link in [&data, &bin] {
        let body = format!(
            "grant [{writing}] {{ ln -s '{}' '{}'; echo planted }}",
            shown(&outside),
            shown(link)
        );
        admitted(&proof, &common::run("planting", &body), "planted");
    }
    for grant in [
        format!(
            "allow: [read: [{}], write: [{}]]",
            places(&[&data]),
            places(&[&project])
        ),
        format!(
            "allow: [write: [{}], run: [`dir `path, `dir `system]]",
            places(&[&project])
        ),
    ] {
        let body = format!(
            "within [env: [:, PATH: '{}:/usr/bin:/bin']] {{ grant [{grant}] {{ cat '{}' }} }}",
            shown(&bin),
            shown(&key)
        );
        let out = common::run("reading", &body);
        assert!(
            out.status != 0 && out.stderr.contains("which a confined program could change"),
            "{out:?}"
        );
        assert!(!out.stdout.contains("secret"), "{out:?}");
    }
}
