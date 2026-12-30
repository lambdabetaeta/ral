//! Host and bundled children share a filesystem grant, including pipeline
//! stages, and the same write is confined through each evaluation context.

use ral_core::test_helper::confinement::{denied, run};
use ral_core::test_helper::stack;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use ral_core::authority::grant::value::{Grant, Side, listed};
#[cfg(all(feature = "coreutils", any(target_os = "linux", target_os = "macos")))]
use ral_core::fact::ExitCode as _;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use ral_core::test_helper::absolute;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use ral_core::test_helper::confinement::Confining;
#[cfg(all(feature = "coreutils", any(target_os = "linux", target_os = "macos")))]
use ral_core::test_helper::confinement::admitted;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use ral_core::test_helper::layer;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use ral_core::test_helper::writes_denied;

#[test]
fn a_same_map_deny_holds_inside_a_write_prefix_at_the_shell_boundary() {
    let proof = ral_core::require_confinement!();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_string_lossy();
    let secret = tmp.path().join("secret");
    let allowed = tmp.path().join("allowed");
    std::fs::write(&secret, "original").unwrap();
    let write = |path: &std::path::Path| {
        run(
            stack([]),
            &format!(
                "grant [allow: [read: [`absolute '{root}'], write: [`absolute '{root}']], deny: [read: [`absolute '{}']]] {{ echo changed > '{}'; echo ok }}",
                secret.display(),
                path.display(),
            ),
        )
    };
    let control = write(&allowed);
    let refused = write(&secret);
    denied(&proof, &control, &refused, "ok");
    assert_eq!(std::fs::read_to_string(allowed).unwrap(), "changed\n");
    assert_eq!(std::fs::read_to_string(secret).unwrap(), "original");
}

#[cfg(all(feature = "coreutils", any(target_os = "linux", target_os = "macos")))]
fn paired(proof: &Confining, body: impl Fn(&std::path::Path) -> String, read: bool) {
    let tree = tempfile::tempdir().unwrap();
    let work = tree.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let inside = work.join("inside");
    let outside = tree.path().join("outside");
    if read {
        for path in [&inside, &outside] {
            std::fs::write(path, "ok\n").unwrap();
        }
    }
    // A write probe reads the tree: an unseen target is the Linux envelope's own memory.
    let readable = if read { work.as_path() } else { tree.path() };
    let launch = |path: &std::path::Path| {
        let caps = Grant {
            allow: Side {
                read: listed([absolute(readable)]),
                write: listed([absolute(&work)]),
                ..Side::default()
            },
            ..Grant::default()
        };
        run(stack([layer(caps)]), &body(path))
    };
    let control = launch(&inside);
    let refused = launch(&outside);
    denied(proof, &control, &refused, "ok");
    if !read {
        assert!(inside.exists(), "the control write did not land");
        assert!(!outside.exists(), "the out-of-grant write landed");
    }
}

#[cfg(all(feature = "coreutils", any(target_os = "linux", target_os = "macos")))]
#[test]
fn external_read_outside_grant_denied() {
    let proof = ral_core::require_confinement!();
    paired(&proof, |p| format!("/bin/cat '{}'", p.display()), true);
}

#[cfg(all(feature = "coreutils", any(target_os = "linux", target_os = "macos")))]
#[test]
fn a_system_reads_file_reads_alike_in_process_and_in_a_child() {
    let proof = ral_core::require_confinement!();
    let tree = tempfile::tempdir().unwrap();
    let caps = Grant {
        allow: Side {
            read: listed([absolute(tree.path())]),
            ..Side::default()
        },
        ..Grant::default()
    };
    let grants = stack([layer(caps)]);
    let marker = std::fs::read_to_string("/etc/hosts").unwrap();
    for body in ["echo !{from-string < /etc/hosts}", "/bin/cat /etc/hosts"] {
        admitted(&proof, &run(grants.clone(), body), marker.trim());
    }
}

// Linux runs these through the real binary in ral/tests/bundled_confinement.rs.
#[cfg(all(feature = "coreutils", target_os = "macos"))]
#[test]
fn bundled_write_outside_grant_denied() {
    let proof = ral_core::require_confinement!();
    paired(
        &proof,
        |p| format!("touch '{}'; echo ok", p.display()),
        false,
    );
}

#[cfg(all(feature = "coreutils", target_os = "macos"))]
#[test]
fn bundled_pipeline_stage_write_outside_grant_denied() {
    let proof = ral_core::require_confinement!();
    paired(
        &proof,
        |p| format!("printf 'x\\n' | tee '{}'; echo ok", p.display()),
        false,
    );
}

#[cfg(all(feature = "coreutils", target_os = "macos"))]
#[test]
fn downstream_bundled_pipeline_stage_write_outside_grant_denied() {
    let proof = ral_core::require_confinement!();
    paired(
        &proof,
        |p| format!("printf 'x\\n' | cat | tee '{}'; echo ok", p.display()),
        false,
    );
}

#[cfg(all(feature = "coreutils", any(target_os = "linux", target_os = "macos")))]
#[test]
fn moved_exclusions_reach_children_through_the_identity_transport() {
    use ral_core::Builtins;
    use ral_core::carrier::{IdentityTransport, dispatch_to_report};
    use ral_core::engine::EngineDefinition;
    use ral_core::io::terminal::TerminalState;
    use ral_core::path::EnginePath;
    use ral_core::process::SessionScope;
    use ral_core::protocol::{Attach, EngineSpec, FreshSession, Report, Run, RunResult};
    use ral_core::source::SourceOrigin;

    static ENGINES: [EngineDefinition; 1] = [EngineDefinition {
        tag: "bare",
        runtime: |_| Builtins::default().runtime(TerminalState::default()),
        boot: |_, _| Ok(ral_core::authority::policy::GrantStack::default()),
        named_profile: |_| {
            Err(ral_core::error::Error::new(
                ral_core::fact::StateFailure::NoChildEngines,
            ))
        },
    }];

    let _proof = ral_core::require_confinement!();
    let tree = tempfile::tempdir().unwrap();
    let work = tree.path().join("work");
    let secret = tree.path().join("secret");
    let directory = tree.path().join("private");
    let absent = tree.path().join("absent");
    for dir in [&work, &directory, &absent] {
        std::fs::create_dir(dir).unwrap();
    }
    std::fs::write(&secret, "SECRET-BYTES").unwrap();
    std::fs::write(directory.join("key"), "DIRECTORY-SECRET").unwrap();
    std::fs::write(work.join("ok"), "ALLOWED-BYTES").unwrap();
    let grants = stack([layer(Grant {
        allow: Side {
            read: listed([absolute(&work)]),
            ..Side::default()
        },
        deny: Side {
            read: listed(
                [&secret, &directory, &absent.join(".env")]
                    .into_iter()
                    .map(absolute),
            ),
            ..Side::default()
        },
    })]);
    std::fs::copy(&secret, work.join("copy")).unwrap();
    std::fs::rename(&secret, work.join("x")).unwrap();
    std::fs::rename(&directory, work.join("private")).unwrap();
    std::fs::rename(&absent, work.join("absent")).unwrap();
    let transport = IdentityTransport::boot(
        &ENGINES,
        Attach::fresh(
            EngineSpec::new("bare"),
            FreshSession {
                ceiling: grants,
                ..FreshSession::new(EnginePath::Host(work))
            },
        ),
        SessionScope::default(),
    )
    .unwrap();
    let dispatch = |body: &str| {
        let report = dispatch_to_report(
            &transport,
            Run::captured(body, SourceOrigin::named("<moved exclusion>")),
            &mut (),
            &SessionScope::default(),
        )
        .unwrap();
        let Report::Ran(RunResult {
            ending, captured, ..
        }) = report
        else {
            panic!("expected evaluation, got {report:?}");
        };
        (ending.code(), captured.unwrap())
    };
    let (status, output) = dispatch("/bin/cat ok copy; /bin/ls absent");
    assert_eq!(status, 0, "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout.bytes);
    assert!(stdout.contains("ALLOWED-BYTES"), "{output:?}");
    assert!(
        stdout.contains("SECRET-BYTES"),
        "a copy is a new object: {output:?}"
    );
    for (body, marker) in [
        ("/bin/cat x", "SECRET-BYTES"),
        ("/bin/cat private/key", "DIRECTORY-SECRET"),
    ] {
        let (_, output) = dispatch(body);
        assert!(
            !String::from_utf8_lossy(&output.stdout.bytes).contains(marker),
            "{output:?}"
        );
    }
}

/// The grant reads the tree and writes only `work`, so the refused write
/// meets a read-only view: an unshown path on Linux is the envelope's own
/// memory, where a write lands harmlessly and proves nothing.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn writes(proof: &Confining, wrap: impl Fn(&str) -> String, grant_body: bool) {
    let tree = tempfile::tempdir().unwrap();
    let work = tree.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let inside = work.join("inside");
    let outside = tree.path().join("outside");
    let caps = Grant {
        allow: Side {
            read: listed([absolute(tree.path())]),
            write: listed([absolute(&work)]),
            ..Side::default()
        },
        ..Grant::default()
    };
    let launch = |path: &std::path::Path| {
        let source = wrap(&format!(
            "/bin/sh -c 'echo ok > {} && echo ok'",
            path.display()
        ));
        if grant_body {
            run(
                stack([]),
                &format!(
                    "grant [allow: [read: [`absolute '{t}'], write: [`absolute '{w}']]] {{ {source} }}",
                    t = tree.path().display(),
                    w = work.display(),
                ),
            )
        } else {
            run(stack([layer(caps.clone())]), &source)
        }
    };
    let control = launch(&inside);
    let refused = launch(&outside);
    denied(proof, &control, &refused, "ok");
    assert_eq!(std::fs::read_to_string(inside).unwrap(), "ok\n");
    assert!(!outside.exists(), "the out-of-grant write landed");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn external_write_outside_grant_denied_at_top_level() {
    let proof = ral_core::require_confinement!();
    writes(&proof, str::to_owned, false);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn external_write_outside_grant_denied_in_block_body() {
    let proof = ral_core::require_confinement!();
    writes(&proof, str::to_owned, true);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn external_write_outside_grant_denied_in_spawn_body() {
    let proof = ral_core::require_confinement!();
    writes(
        &proof,
        |body| format!("let h = spawn {{ {body} }}; await $h"),
        false,
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn external_write_outside_grant_denied_in_par_task() {
    let proof = ral_core::require_confinement!();
    writes(
        &proof,
        |body| format!("!{{par {{ |x| {body}; return $x }} $[[1]] $[1]}}"),
        false,
    );
}

/// Each line `try` names ran; only the siblings and what only reads may.
#[cfg(any(target_os = "linux", target_os = "macos"))]
const PROBE: &str = r#"
W=$PWD/work
F=$W/above/F
try() { name=$1; shift; if "$@" 2>/dev/null; then echo "$name ran"; fi; }
cat "$F/old"
try overwrite sh -c ": > $F/old"
try append sh -c "echo x >> $F/old"
try create sh -c ": > $F/new"
try remove rm -f "$F/old"
try move-out mv "$F/old" "$W/out"
try move-in mv "$W/mover" "$F/in"
try link-out ln "$F/old" "$W/hard"
try move-itself mv "$F" "$W/F2"
try move-above mv "$W/above" "$W/above2"
try file-write sh -c "echo x > $W/one"
try file-remove rm -f "$W/one"
try file-replace mv "$W/other" "$W/one"
try sibling sh -c "echo x > $W/sib"
try beside sh -c ": > $W/above/made"
try hidden-in-F cat "$F/secret"
try hidden-about-F cat "$W/dir/ro"
try write-hidden sh -c "echo x > $W/dir/ro"
cd "$F" && try in-F sh -c ": > here"
"#;

/// A write denial takes writing alone, whatever the way of writing, and an
/// outright denial inside or around it stands.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_write_denial_holds_against_every_way_of_writing_in_a_confined_command() {
    let _proof = ral_core::require_confinement!();
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let work = root.join("work");
    let (f, one, dir) = (work.join("above/F"), work.join("one"), work.join("dir"));
    for folder in [&f, &dir] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let kept = [
        (f.join("old"), "OLD\n"),
        (f.join("secret"), "SECRET\n"),
        (one.clone(), "ONE\n"),
        (dir.join("ro"), "RO\n"),
    ];
    for (path, text) in &kept {
        std::fs::write(path, text).unwrap();
    }
    for name in ["mover", "other", "sib"] {
        std::fs::write(work.join(name), "FREE\n").unwrap();
    }
    std::fs::write(root.join("probe.sh"), PROBE).unwrap();
    let caps = Grant {
        allow: Side {
            read: listed([absolute(&root)]),
            write: listed([absolute(&work)]),
            ..Side::default()
        },
        deny: Side {
            read: listed([absolute(f.join("secret")), absolute(&dir)]),
            ..Side::default()
        },
    };
    let ceiling = layer(caps).extend(writes_denied(&[&f, &one, &dir.join("ro")]));
    let out = run(
        stack([ceiling]),
        &format!("cd '{}'; /bin/sh probe.sh", root.display()),
    );
    assert_eq!(out.stdout, "OLD\nsibling ran\nbeside ran\n", "{out:?}");
    for (path, text) in &kept {
        assert_eq!(&std::fs::read_to_string(path).unwrap(), text, "{path:?}");
    }
    let mut left: Vec<_> = (std::fs::read_dir(&f).unwrap())
        .map(|entry| entry.unwrap().file_name())
        .collect();
    left.sort();
    assert_eq!(left, ["old", "secret"]);
    assert!(!work.join("hard").exists() && work.join("above").exists());
}

/// A write denial stated through a link, or met through one, is the same.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_write_denial_holds_under_either_name_of_its_folder() {
    let _proof = ral_core::require_confinement!();
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let (work, alias) = (root.join("work"), root.join("alias"));
    std::fs::create_dir_all(work.join("F")).unwrap();
    std::os::unix::fs::symlink(&work, &alias).unwrap();
    for (granted, denied_as) in [(&alias, &work), (&work, &alias)] {
        std::fs::write(work.join("F/old"), "OLD\n").unwrap();
        let caps = Grant {
            allow: Side {
                read: listed([absolute(&root)]),
                write: listed([absolute(granted), absolute(&work)]),
                ..Side::default()
            },
            ..Grant::default()
        };
        let ceiling = layer(caps).extend(writes_denied(&[&denied_as.join("F")]));
        let [r, a] = [&work, &alias].map(|p| p.display());
        let out = run(
            stack([ceiling]),
            &format!(
                "/bin/sh -c 'for d in {r} {a}; do cat $d/F/old; true > $d/F/old; true > $d/F/new; done; \
                 true > {r}/free && echo free'"
            ),
        );
        assert_eq!(out.stdout, "OLD\nOLD\nfree\n", "{out:?}");
        assert_eq!(
            std::fs::read_to_string(work.join("F/old")).unwrap(),
            "OLD\n"
        );
        assert!(!work.join("F/new").exists(), "{out:?}");
    }
}

/// The denial reaches a nested grant that would write there again, a spawned
/// body and a pipeline stage, and ral's own redirect.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_write_denial_survives_nesting_and_the_way_to_a_child() {
    let _proof = ral_core::require_confinement!();
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let f = root.join("F");
    std::fs::create_dir(&f).unwrap();
    std::fs::write(f.join("old"), "OLD\n").unwrap();
    let w = root.display();
    let caps = Grant {
        allow: Side {
            write: listed([absolute(&root)]),
            ..Side::default()
        },
        ..Grant::default()
    };
    let attempt = format!("/bin/sh -c 'true > {w}/F/old; true > {w}/F/new; echo tried'");
    for body in [
        attempt.clone(),
        format!("grant [allow: [write: [`absolute '{w}/F']]] {{ {attempt} }}"),
        format!("let h = spawn {{ {attempt} }}; await $h"),
        format!("{attempt} | /bin/cat"),
        format!("echo x > '{w}/F/old'"),
    ] {
        let ceiling = layer(caps.clone()).extend(writes_denied(&[&f]));
        let out = run(stack([ceiling]), &body);
        assert_eq!(std::fs::read_to_string(f.join("old")).unwrap(), "OLD\n");
        assert!(!f.join("new").exists(), "{body}: {out:?}");
        assert!(
            out.stdout.contains("tried") || out.stderr.contains("excluded"),
            "{body}: {out:?}"
        );
    }
}
