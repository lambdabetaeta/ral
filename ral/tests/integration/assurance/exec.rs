#![cfg(any(target_os = "linux", target_os = "macos"))]

//! An exec grant is enforced by the kernel: the in-process guard never sees a
//! command an interpreter spawns, so only the kernel closes the `sh -c cat`
//! route, Seatbelt by a `process-exec` regex after the broad allow, Landlock by
//! leaving the vetoed name out of the walk.

use crate::common::{Scratch, places, ral, script};
use ral_core::test_helper::confinement::{admitted, denied};

/// The veto holds wherever the name resolves.  No write reaches the
/// directory: beneath one, Linux holds a veto only in the guard.  The programs
/// are scripts, since a relocated Apple binary fails its code signature.
#[test]
fn a_bare_name_deny_stops_a_grandchild_the_guard_never_sees() {
    ral_core::require_landlock!(1);
    let proof = ral_core::require_confinement!();
    let d = Scratch::new("exec_veto");
    std::fs::write(d.join("secret"), "ran\n").unwrap();
    script(&d.join("mimic"));
    script(&d.join("cat"));
    let at = d.0.display();
    let child = |command: &str| {
        ral(&[
            "-c",
            &format!(
                "grant [fs: [read: [`absolute '{at}']], \
                 exec: [allow: [`dir `absolute /bin, `dir `absolute '{at}'], deny: [`name cat]]] \
                 {{ /bin/sh -c '{command}' }}"
            ),
        ])
    };
    let control = child(&format!("{at}/mimic"));
    for vetoed in [format!("/bin/cat {at}/secret"), format!("{at}/cat")] {
        denied(&proof, &control, &child(&vetoed), "ran");
    }
}

/// The declared limit that replaced the write freeze: a write prefix that
/// covers an admitted dir lets the child author in it.
#[test]
fn a_write_prefix_covering_an_admitted_dir_can_author_in_it() {
    ral_core::require_landlock!(1);
    let proof = ral_core::require_confinement!();
    let d = Scratch::new("exec_author");
    let tools = d.join("tools");
    std::fs::create_dir(&tools).unwrap();
    let (all, tools) = (places(&[&d.0]), tools.display());
    let out = ral(&[
        "-c",
        &format!(
            "grant [fs: [read: [{all}], write: [{all}]], \
             exec: [allow: [`dir `absolute /bin, `dir `absolute '{tools}']]] \
             {{ /bin/sh -c 'echo x > {tools}/planted && echo ok' }}"
        ),
    ]);
    admitted(&proof, &out, "ok");
    assert!(d.join("tools/planted").exists());
}
