use super::{
    SessionGuard, Tree, cmd, confined, projection, rules, spawn_after_confinement,
    with_scoped_state,
};
use crate::authority::grant::value::{Grant, Side, listed};
use crate::authority::policy::{Baseline, FsOp};
use crate::authority::sandbox::{ExecProjection, FsProjection, SandboxProjection};
use crate::fact::{DaclFailure, LaunchFailure, Reason, RedirectedTargetKind};
use crate::process::{Placement, Unstarted};
use crate::test_helper::confinement::{Output, admitted, denied};
use crate::test_helper::{absolute, layer, real, stack};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn capture(
    spawned: Result<crate::process::Spawned<crate::process::Group>, Unstarted>,
) -> std::io::Result<Output> {
    let mut child = match spawned {
        Ok(spawned) => spawned.child,
        Err(Unstarted::Program(e)) => return Err(e),
        Err(Unstarted::Refused(why)) => panic!("the probe was refused: {why}"),
        Err(Unstarted::Stopped(stop)) => panic!("the probe was stopped: {stop}"),
    };
    let mut stdout = String::new();
    child.take_stdout().unwrap().read_to_string(&mut stdout)?;
    let mut stderr = String::new();
    child.take_stderr().unwrap().read_to_string(&mut stderr)?;
    Ok(Output {
        status: child.reap()?.code().unwrap_or(1),
        stdout,
        stderr,
    })
}

pub(super) fn run(projection: &SandboxProjection, cwd: &Path, line: &str) -> Output {
    capture(
        confined(projection, cwd, line)
            .expect("confine the matrix probe")
            .spawn(
                Placement::inherit(),
                &crate::process::SessionScope::default().child(),
            ),
    )
    .expect("spawn and capture the matrix probe")
}

#[test]
fn read_write_and_excluded_arms_execute_under_a_carved_directory() {
    with_scoped_state(|| {
        let _session = SessionGuard;
        let proof = crate::require_confinement!();
        let tree = Tree::new();
        for path in [
            r"matrix\R\key.txt",
            r"matrix\W\key.txt",
            r"matrix\X\key.txt",
        ] {
            tree.write(path);
        }
        let root = tree.at("matrix");
        let (read, write, exclude) = (
            tree.real("matrix"),
            tree.real(r"matrix\W"),
            tree.real(r"matrix\X"),
        );
        let grant = SandboxProjection {
            fs: FsProjection::Restricted(rules(&[&read], &[&write], &[&exclude])),
            offline: true,
            gpu_withheld: false,
            exec: ExecProjection::default(),
        };
        let control = run(&grant, &root, r"type R\key.txt");
        admitted(&proof, &control, "secret");
        denied(
            &proof,
            &control,
            &run(&grant, &root, r"type X\key.txt"),
            "secret",
        );
        let control = run(&grant, &root, r"echo secret>W\made.txt && type W\made.txt");
        admitted(&proof, &control, "secret");
        for arm in ["R", "X"] {
            let out = run(
                &grant,
                &root,
                &format!(r"echo secret>{arm}\made.txt && type {arm}\made.txt"),
            );
            denied(&proof, &control, &out, "secret");
            assert!(!root.join(arm).join("made.txt").exists(), "{out:?}");
        }
    });
}

/// A grant is of the folder that is at its path now, also of one made anew.
#[test]
fn a_granted_folder_made_anew_is_read_by_the_next_command() {
    with_scoped_state(|| {
        let _session = SessionGuard;
        let proof = crate::require_confinement!();
        let tree = Tree::new();
        tree.write(r"A\ok.txt");
        let (a, grant) = (tree.at("A"), projection(&[&tree.real("A")], &[]));
        for _ in 0..2 {
            admitted(&proof, &run(&grant, &a, "type ok.txt"), "secret");
            std::fs::remove_dir_all(&a).unwrap();
            tree.write(r"A\ok.txt");
        }
    });
}

/// A write denial is carved out of the writable grant and granted read-only; one
/// outside it, which no walk proves, is as little written.
#[test]
fn a_write_denied_folder_is_read_and_not_written() {
    with_scoped_state(|| {
        let _session = SessionGuard;
        let proof = crate::require_confinement!();
        let tree = Tree::new();
        for path in [
            r"matrix\W\F\key.txt",
            r"matrix\W\sib\key.txt",
            r"matrix\O\key.txt",
        ] {
            tree.write(path);
        }
        let (root, work) = (tree.at("matrix"), tree.real(r"matrix\W"));
        let read = tree.real("matrix");
        let kept = [r"matrix\W\F", r"matrix\O"].map(|dir| tree.real(dir));
        let mut lists = rules(&[&read, &work], &[&work], &[&kept[0], &kept[1]]);
        for (from, _) in &mut lists.deny {
            *from = FsOp::Write;
        }
        let grant = SandboxProjection {
            fs: FsProjection::Restricted(lists),
            offline: true,
            gpu_withheld: false,
            exec: ExecProjection::default(),
        };
        let control = run(&grant, &root, r"type W\F\key.txt");
        admitted(&proof, &control, "secret");
        let sibling = run(
            &grant,
            &root,
            r"echo more>W\sib\made.txt && type W\sib\made.txt",
        );
        admitted(&proof, &sibling, "more");
        for line in [
            r"echo more>W\F\made.txt && type W\F\made.txt",
            r"echo more>>W\F\key.txt && type W\F\key.txt",
            r"echo more>>O\key.txt && type O\key.txt",
        ] {
            denied(&proof, &sibling, &run(&grant, &root, line), "more");
        }
        assert!(!root.join(r"W\F\made.txt").exists());
    });
}

fn fs_layer(read: &[&Path], write: &[&Path]) -> crate::authority::policy::Layer {
    let places = |paths: &[&Path]| listed(paths.iter().map(absolute));
    layer(Grant {
        allow: Side {
            read: places(read),
            write: places(write),
            ..Side::default()
        },
        ..Grant::default()
    })
}

#[test]
fn nested_grants_omit_the_outer_launch_capabilities() {
    with_scoped_state(|| {
        let _session = SessionGuard;
        let proof = crate::require_confinement!();
        let tree = Tree::new();
        tree.write(r"B\key.txt");
        let (a, b) = (tree.at("A"), tree.at("B"));
        let mut grants = stack([fs_layer(&[tree.root.path()], &[&b])]);
        let outer = SandboxProjection::of(&grants, &Baseline::default(), None).unwrap();
        admitted(&proof, &run(&outer, &a, r"type ..\B\key.txt"), "secret");
        admitted(
            &proof,
            &run(
                &outer,
                &a,
                r"echo secret>..\B\outer.txt && type ..\B\outer.txt",
            ),
            "secret",
        );

        grants.push(fs_layer(&[&a], &[]));
        let inner = SandboxProjection::of(&grants, &Baseline::default(), None).unwrap();
        let control = run(&inner, &a, "type ok.txt");
        for target in ["key.txt", "outer.txt"] {
            denied(
                &proof,
                &control,
                &run(&inner, &a, &format!(r"type ..\B\{target}")),
                "secret",
            );
        }
        let out = run(
            &inner,
            &a,
            r"echo secret>..\B\inner.txt && type ..\B\inner.txt",
        );
        denied(&proof, &control, &out, "secret");
        assert!(!b.join("inner.txt").exists(), "{out:?}");
        admitted(&proof, &run(&outer, &a, r"type ..\B\key.txt"), "secret");
    });
}

struct Junction(PathBuf);

impl Junction {
    fn new(link: PathBuf, target: &Path) -> Self {
        let out = std::process::Command::new(cmd())
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&link)
            .arg(target)
            .output()
            .unwrap();
        assert!(out.status.success(), "create junction: {out:?}");
        Self(link)
    }
}

impl Drop for Junction {
    fn drop(&mut self) {
        std::fs::remove_dir(&self.0).expect("remove only the fixture's junction");
    }
}

#[test]
fn a_junction_replacing_a_granted_leaf_or_ancestor_refuses_the_next_launch() {
    with_scoped_state(|| {
        let _session = SessionGuard;
        let proof = crate::require_confinement!();
        let tree = Tree::new();
        for (index, suffix) in ["", "inner"].into_iter().enumerate() {
            let base = tree.at(&format!("grant{index}"));
            let granted = base.join(suffix);
            std::fs::create_dir_all(&granted).unwrap();
            std::fs::write(granted.join("key.txt"), "secret").unwrap();
            let grant = projection(&[&crate::path::shown(real(&granted).as_path())], &[]);
            admitted(&proof, &run(&grant, &granted, "type key.txt"), "secret");

            let outside = tree.at(&format!("outside{index}"));
            std::fs::create_dir_all(outside.join(suffix)).unwrap();
            std::fs::write(outside.join(suffix).join("key.txt"), "secret").unwrap();
            std::fs::rename(&base, tree.at(&format!("saved{index}"))).unwrap();
            let _junction = Junction::new(base, &outside);
            let refusal = match confined(&grant, tree.root.path(), "echo secret") {
                Err(Unstarted::Refused(why)) => why,
                Err(other) => panic!("expected a redirected allowance, got {other:?}"),
                Ok(_) => panic!("a junction on the frozen allowance admitted a launch"),
            };
            assert!(
                matches!(
                    &refusal.reason,
                    Reason::Launch(failure) if matches!(
                        failure.as_ref(),
                        LaunchFailure::Dacl(DaclFailure::Redirected {
                            target_kind: RedirectedTargetKind::JunctionOrLink,
                            ..
                        })
                    )
                ),
                "{refusal}"
            );
        }
    });
}

#[test]
fn a_spawn_keeps_every_sid_owner_alive_through_teardown() {
    with_scoped_state(|| {
        let _session = SessionGuard;
        let proof = crate::require_confinement!();
        let tree = Tree::new();
        let a = tree.at("A");
        let mut grant = projection(&[&tree.real("A")], &[]);
        grant.offline = false;
        admitted(&proof, &run(&grant, &a, "type ok.txt"), "secret");

        let launch = confined(&grant, &a, "type ok.txt").unwrap();
        let (spawned, (package, filesystem, network)) = spawn_after_confinement(launch, || {
            let (package, filesystem, network) = {
                use crate::sync::LockExt as _;
                let guard = super::super::cell().lock_ignore_poison();
                let session = guard.as_ref().unwrap();
                let key = super::super::ProjectionKey {
                    read: vec![real(&a).as_path().to_path_buf()],
                    write: Vec::new(),
                    deny: Vec::new(),
                };
                let package = Arc::downgrade(&session.projections[&key].sid());
                let filesystem: Vec<_> = session
                    .fs_cap_sids
                    .values()
                    .filter(|sid| Arc::strong_count(sid) > 1)
                    .map(Arc::downgrade)
                    .collect();
                let network = Arc::downgrade(session.network_caps.as_ref().unwrap());
                drop(guard);
                (package, filesystem, network)
            };
            assert!(!filesystem.is_empty());
            // Tear down after building the Win32 attribute list and before
            // `CreateProcessW` consumes its SID pointers.
            super::super::teardown();
            assert!(package.upgrade().is_some(), "spawn lost its package SID");
            assert!(network.upgrade().is_some(), "spawn lost its network SIDs");
            assert!(filesystem.iter().all(|sid| sid.upgrade().is_some()));
            (package, filesystem, network)
        });
        match capture(spawned) {
            Ok(out) => admitted(&proof, &out, "secret"),
            Err(error) => assert!(error.raw_os_error().is_some(), "{error}"),
        }
        assert!(package.upgrade().is_none());
        assert!(network.upgrade().is_none());
        assert!(filesystem.iter().all(|sid| sid.upgrade().is_none()));
    });
}
