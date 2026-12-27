#![cfg(target_os = "linux")]

//! A `#!` script launched through ral sees its own real path as `$0`, so the
//! lexical idiom for finding its siblings works, confined or not.

use crate::common::{self, Scratch, executable};

/// The probe uses shell builtins alone, since the exec grant admits nothing
/// else.  `${0%/*}` is `dirname "$0"`.
#[test]
fn a_script_sees_its_real_path_whatever_confines_it() {
    ral_core::require_landlock!(1);
    let _proof = ral_core::require_confinement!();
    let d = Scratch::new("script_name");
    let probe = d.join("probe");
    executable(
        &probe,
        "#!/bin/sh\nread -r l < \"${0%/*}/sibling\"; printf '%s %s\\n' \"$0\" \"$l\"\n",
    );
    std::fs::write(d.join("sibling"), "SIBLING\n").unwrap();
    let probe = probe.display();
    let read = format!("read: [{}]", common::places(&[&d.0]));
    for script in [
        format!("{probe}"),
        format!("grant [allow: [{read}]] {{ {probe} }}"),
        format!(
            "grant [allow: [{read}, run: [`absolute '{probe}', `absolute /bin/sh]]] {{ {probe} }}"
        ),
    ] {
        let out = common::run("script_name", &script);
        assert_eq!(
            out.stdout,
            format!("{probe} SIBLING\n"),
            "{script}: {out:?}"
        );
    }
}
