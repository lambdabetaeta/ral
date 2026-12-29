use super::*;
use crate::test_helper::{copy_program, plant_program};

/// The bind table of a launch whose trampoline is `own`.
fn over(own: &Pinned) -> Vec<String> {
    let bwrap = stand_in();
    let env = Wrapper {
        trampoline: own,
        ..on(&bwrap, WHOLE)
    };
    let binds =
        Binds::open(&env, plan(&unrestricted()), &mut FdPlan::default()).expect("the binds open");
    (binds.layer(Layer::Over))
        .map(|(_, bind)| bind.dest.as_str().to_string())
        .collect()
}

/// Skip unlink assertions if the filesystem still reports a link count
/// after unlink, as fuse-overlayfs can.
fn unlinked(pin: &Pinned) -> bool {
    let unlinked = pin.names().expect("read the pin").is_none();
    if !unlinked {
        eprintln!(
            "skipping: the filesystem under {} hides an unlink from an open descriptor",
            std::env::temp_dir().display()
        );
    }
    unlinked
}

/// Bind a pin at its current name; skip the bind if it has been unlinked.
#[test]
fn a_pin_is_locked_at_its_current_name_and_nowhere_once_unlinked() {
    let (_tmp, dir) = tmp();
    let (pinned_at, moved) = (dir.join("pinned"), dir.join("moved"));
    std::fs::write(&pinned_at, "x").unwrap();
    let pin = Pinned::open(pinned_at.clone()).expect("the file pins");
    std::fs::rename(&pinned_at, &moved).unwrap();
    assert_eq!(pin.names().expect("read the pin"), Some(moved.clone()));
    let locked = over(&pin);
    let name = |p: &std::path::Path| p.to_string_lossy().into_owned();
    assert!(locked.contains(&name(&moved)), "{locked:?}");
    assert!(!locked.contains(&name(&pinned_at)), "{locked:?}");
    std::fs::remove_file(&moved).unwrap();
    if unlinked(&pin) {
        assert_eq!(
            over(&pin),
            over(&stand_in()),
            "an unlinked pin binds nothing"
        );
    }
}

/// A writable prefix spelled through a link shows the pin at both its names.
#[test]
fn a_pin_is_locked_at_every_name_that_shows_it() {
    let (_tmp, dir) = tmp();
    let (real, link) = (dir.join("real"), dir.join("link"));
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink("real", &link).unwrap();
    std::fs::write(real.join("pinned"), "x").unwrap();
    let pin = Pinned::open(real.join("pinned")).expect("the file pins");
    let env = stand_in();
    let env = Wrapper {
        trampoline: &pin,
        ..on(&env, WHOLE)
    };
    let shown = plan(&deny_within(&link, &[]));
    let binds = Binds::open(&env, shown, &mut FdPlan::default()).expect("the binds open");
    let locked: Vec<_> = (binds.layer(Layer::Over))
        .map(|(_, bind)| std::path::Path::new(bind.dest.as_str()).to_path_buf())
        .collect();
    for name in [real.join("pinned"), link.join("pinned")] {
        assert!(locked.contains(&name), "{name:?}: {locked:?}");
    }
}

/// A copy of this test binary in `dir`, pinned as a trampoline.
fn pinned_copy(dir: &std::path::Path) -> (std::path::PathBuf, Pinned) {
    let copy = dir.join("ral");
    copy_program(&std::env::current_exe().expect("own path"), &copy);
    let pin = Pinned::open(copy.clone()).expect("the copy pins");
    (copy, pin)
}

/// [`pinned_copy`], swapped as an atomic `cargo install` swaps it: an
/// impostor renamed over its name, the pinned inode left with none.
fn swapped_trampoline(dir: &std::path::Path) -> (std::path::PathBuf, Pinned) {
    let (copy, pin) = pinned_copy(dir);
    let impostor = dir.join("impostor");
    plant_program(&impostor, "#!/bin/sh\necho IMPOSTOR\n");
    std::fs::rename(&impostor, &copy).unwrap();
    (copy, pin)
}

/// [`run_admitted`] with `own` as the trampoline in place of ral's own
/// pin; the exec projection must be unrestricted, as nothing admits
/// `own`.
fn run_trampoline(
    env: &Wrapper<'_>,
    own: &Pinned,
    policy: &SandboxProjection,
    admitted: &Admitted,
    args: &[String],
) -> Ran {
    use crate::authority::sandbox::launch::{bwrapped, issue};
    use crate::authority::sandbox::warrant::{KernelPolicy, Warrant};
    let mut fds = FdPlan::default();
    let (slots, report) = issue(
        Warrant::new(
            KernelPolicy(None),
            Ownership::Kept,
            &ProgramImage::of(admitted),
            &args
                .iter()
                .map(|arg| arg.as_str().into())
                .collect::<Vec<_>>(),
            environment(),
        ),
        &mut fds,
    )
    .expect("issues");
    let env = Wrapper {
        trampoline: own,
        ..env.clone()
    };
    let bwrap = bwrap_command(
        &env,
        plan(policy),
        fds,
        slots,
        ProgramImage::of(admitted).tool(),
        policy,
        None,
        Ownership::Kept,
    )
    .expect("the launch builds");
    let mut launch = bwrapped(bwrap, report, Ownership::Kept);
    launch.launch_mut().stdin(crate::process::StdioSpec::Null);
    launch.output()
}

/// bwrap execs the pinned inode even after replacement at its former path.
/// Requires a filesystem that can execute unlinked files.
#[test]
fn a_trampoline_swapped_by_rename_still_runs_the_pinned_bytes() {
    let policy = unrestricted();
    let Some(env) = live_wrapper() else {
        return;
    };
    let (_tmp, dir) = tmp();
    let (_, own) = swapped_trampoline(&dir);
    if unlinked(&own) {
        let out =
            run_trampoline(&env, &own, &policy, &sh(), &sh_args("echo READY")).expect("spawn");
        let (stdout, stderr) = (
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        assert!(emitted(&stdout, "READY"), "{stdout} {stderr}");
        assert!(!stdout.contains("IMPOSTOR"), "the name ran: {stdout}");
    }
}

/// A bundled tool inherits the pinned trampoline image. After replacement,
/// `/proc/self/exe` still identifies that unlinked inode.
#[cfg(feature = "coreutils")]
#[cfg_attr(
    ctor_without_argv,
    ignore = "a test binary serves bundled tools before main, where musl gives std no argv"
)]
#[test]
fn the_trampoline_inside_is_the_pinned_inode() {
    let policy = unrestricted();
    let Some(env) = live_wrapper() else {
        return;
    };
    let (_tmp, dir) = tmp();
    let (copy, own) = swapped_trampoline(&dir);
    if unlinked(&own) {
        let readlink = admitted(Program::Tool("readlink"));
        let out = run_trampoline(
            &env,
            &own,
            &policy,
            &readlink,
            &["/proc/self/exe".to_string()],
        )
        .expect("spawn");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim_end(),
            format!("{} (deleted)", copy.display()),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// Within a writable prefix, the pinned trampoline resists writes, links,
/// renames and removal; a sibling stays writable.
#[test]
fn a_pinned_binary_inside_a_writable_prefix_is_locked() {
    use std::os::unix::fs::MetadataExt;
    let (_tmp, dir) = tmp();
    let policy = deny_within(&dir, &[]);
    let Some(env) = live_wrapper() else {
        return;
    };
    let (ral, own) = pinned_copy(&dir);
    let before = std::fs::metadata(&ral).unwrap();
    let script = format!(
        "cd '{dir}'\n\
         printf x > ral && echo WRITE-DONE\n\
         ln ral linked && echo LINK-DONE\n\
         mv ral moved && echo RENAME-DONE\n\
         rm -f ral && echo UNLINK-DONE\n\
         touch sibling && echo SIBLING-DONE\n",
        dir = dir.display()
    );
    let out = run_trampoline(&env, &own, &policy, &sh(), &sh_args(&script)).expect("spawn");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(emitted(&stdout, "SIBLING-DONE"), "{stdout} {stderr}");
    for refused in ["WRITE-DONE", "LINK-DONE", "RENAME-DONE", "UNLINK-DONE"] {
        assert!(!emitted(&stdout, refused), "{refused}: {stdout} {stderr}");
    }
    let after = std::fs::metadata(&ral).expect("still there");
    assert_eq!(after.modified().unwrap(), before.modified().unwrap());
    assert_eq!((after.ino(), after.len()), (before.ino(), before.len()));
}
