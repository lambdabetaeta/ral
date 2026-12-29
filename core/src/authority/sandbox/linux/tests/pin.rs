use super::*;
use crate::authority::sandbox::RenderedFs;
use crate::path::render_real;

/// A grant that reads and writes `G` and denies `G/p/secret`, which holds
/// the secret's bytes, with `G/q` off the deny's spine: `G` and its policy.
fn spine() -> (crate::own::TestDir, std::path::PathBuf, SandboxProjection) {
    let (outer, dir) = tmp();
    let g = dir.join("g");
    let secret = g.join("p/secret");
    std::fs::create_dir_all(&secret).unwrap();
    std::fs::create_dir(g.join("q")).unwrap();
    std::fs::write(secret.join("data"), "SECRET-BYTES").unwrap();
    let policy = restricted(&[&g], &[&g], &[&secret]);
    (outer, g, policy)
}

/// Pins block renaming or removing exclusion ancestors with `EBUSY`.
/// Entries stay writable, the exclusion stays masked, and siblings still move.
#[test]
fn a_denys_spine_cannot_be_moved_and_its_entries_stay_writable() {
    let (_tmp, g, policy) = spine();
    let Some(env) = live_wrapper() else {
        return;
    };
    let script = format!(
        "mv '{g}/p' '{g}/p2' 2>&1 | grep -qi busy && echo P-PINNED\n\
         rmdir '{g}' 2>&1 | grep -qi busy && echo G-UNREMOVABLE\n\
         mv '{g}' '{g}2' 2>&1 | grep -qi busy && echo G-PINNED\n\
         echo NEW-BYTES > '{g}/p/new' && echo WROTE\n\
         cat '{g}/p/secret/data' 2>/dev/null\n\
         mv '{g}/q' '{g}/q2' && echo SIBLING-MOVED\n",
        g = g.display(),
    );
    let (stdout, stderr) = confined(&env, &policy, &script);
    for marker in [
        "P-PINNED",
        "G-UNREMOVABLE",
        "G-PINNED",
        "WROTE",
        "SIBLING-MOVED",
    ] {
        assert!(
            emitted(&stdout, marker),
            "missing {marker}: {stdout}: {stderr}"
        );
    }
    assert!(!stdout.contains("SECRET-BYTES"), "{stdout}");
    assert!(g.join("p/secret/data").is_file() && !g.join("p2").exists());
    assert_eq!(
        std::fs::read_to_string(g.join("p/new")).unwrap(),
        "NEW-BYTES\n"
    );
    assert!(g.join("q2").is_dir() && !g.join("q").exists());
}

/// ral's own `mv` and `rm` run confined like any program, so the spine holds
/// them too.
#[cfg(feature = "coreutils")]
#[cfg_attr(
    ctor_without_argv,
    ignore = "a test binary serves bundled tools before main, where musl gives std no argv"
)]
#[test]
fn rals_own_mv_and_rm_cannot_move_a_denys_spine() {
    let (_tmp, g, policy) = spine();
    let Some(env) = live_wrapper() else {
        return;
    };
    let p = g.join("p").display().to_string();
    for (tool, args) in [
        ("mv", [p.clone(), format!("{p}2")]),
        ("rm", ["-r".to_string(), p]),
    ] {
        let out = run_admitted(&env, &policy, &admitted(Program::Tool(tool)), &args)
            .expect("spawn bwrap");
        assert!(!out.status.success(), "{tool}: {out:?}");
    }
    assert!(g.join("p/secret/data").is_file() && !g.join("p2").exists());
}

/// A folder closed by one command hides what is denied in it, so that a grant
/// resolved before starts nothing at the next launch.
#[test]
fn a_denial_in_a_folder_that_a_command_closed_refuses_the_next_launch() {
    use std::os::unix::fs::PermissionsExt;
    let Some(env) = live_wrapper() else {
        return;
    };
    let ((_a, reads), (_b, writes)) = (tmp(), tmp());
    let hidden = || deny_within(&reads, &[&reads.join("p/kept")]);
    let unwritable = || writing_but(&[], &[&writes], &[&writes.join("p/kept")]);
    for (dir, policy) in [
        (&reads, &hidden as &dyn Fn() -> SandboxProjection),
        (&writes, &unwritable),
    ] {
        let (folder, kept) = (dir.join("p"), dir.join("p/kept"));
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(&kept, "KEPT").unwrap();
        let policy = policy();
        confined(&env, &policy, &format!("chmod 000 '{}'", folder.display()));
        let script = format!(
            "chmod 700 '{0}'; cat '{0}/kept'; echo NEW > '{0}/kept'",
            folder.display()
        );
        let launch = launch_of(&env, &policy, &sh(), &sh_args(&script));
        let refusal = launch
            .map(crate::process::launch::WrappedLaunch::output)
            .expect_err("what is denied is unseen");
        let said = refusal.to_string();
        assert!(said.contains(&crate::path::shown(&folder)), "{said}");
        std::fs::set_permissions(&folder, PermissionsExt::from_mode(0o700)).unwrap();
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "KEPT");
    }
}

/// Another user's closed folder shows a program nothing, so that a denial in it,
/// however deep, stops no launch.
#[test]
fn a_denial_in_another_users_closed_folder_stops_no_launch() {
    if !std::fs::symlink_metadata("/root/a").is_err_and(|e| e.raw_os_error() == Some(libc::EACCES))
    {
        return;
    }
    let theirs = restricted(&[], &["/root".as_ref()], &[]).fs;
    for (op, at) in [(FsOp::Read, "/root/a"), (FsOp::Write, "/root/a/b/c")] {
        let mut rendered = theirs.rendered().unwrap();
        let RenderedFs::Restricted(lists) = &mut rendered else {
            panic!("the grant restricts files");
        };
        let names = render_real(crate::test_helper::trace(at).real()).unwrap();
        lists.deny.extend(names.into_iter().map(|name| (op, name)));
        assert!(MountPlan::of(&rendered).is_ok(), "{at}");
    }
}

/// No program can open a closed folder that is masked or read-only to it, so that
/// a denial within stops no launch.
#[test]
fn a_denial_in_a_closed_folder_that_is_denied_stops_no_launch() {
    use std::os::unix::fs::PermissionsExt;
    let Some(env) = live_wrapper() else {
        return;
    };
    let (_tmp, dir) = tmp();
    let (folder, kept) = (dir.join("p"), dir.join("p/q/kept"));
    std::fs::create_dir_all(folder.join("q")).unwrap();
    std::fs::write(&kept, "KEPT").unwrap();
    let script = format!(
        "chmod 700 '{0}'; cat '{1}'; echo NEW > '{1}'",
        folder.display(),
        kept.display()
    );
    let hidden = restricted(&[], &[&dir], &[&folder, &kept]);
    let unwritable = writing_but(&[], &[&dir], &[&folder, &kept]);
    for policy in [hidden, unwritable] {
        std::fs::set_permissions(&folder, PermissionsExt::from_mode(0o000)).unwrap();
        let (stdout, _) = confined(&env, &policy, &script);
        std::fs::set_permissions(&folder, PermissionsExt::from_mode(0o700)).unwrap();
        assert!(!stdout.contains("KEPT"), "{stdout}");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "KEPT");
    }
}
