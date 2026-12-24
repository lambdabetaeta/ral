use super::super::ensure_frozen_grant;
use super::super::tests::{junction, labelled, mklink, pin, with_scoped_state_dir};
use super::*;
use crate::process::cancel::SessionScope;
use crate::test_helper::{real, trace};
use std::path::PathBuf;

const CAP_SID: &str = "S-1-15-3-1024-1-2-3-4-5-6-7-8";

fn is_redirected(r: &Result<Option<FrozenPin>, DaclError>) -> bool {
    matches!(r, Err(DaclError::Failed(DaclFailure::Redirected { .. })))
}

/// `path`, a drive path in either spelling, as its drive's administrative
/// share names it: `\\localhost\C$\…`.
fn through_share(path: &Path) -> PathBuf {
    let text = path.to_str().unwrap();
    let local = text.strip_prefix(r"\\?\").unwrap_or(text);
    let (drive, rest) = local.split_once(':').expect("a drive path");
    PathBuf::from(format!(r"\\localhost\{drive}${rest}"))
}

#[test]
fn a_share_is_refused() {
    let td = tempfile::tempdir().unwrap();
    let shared = through_share(real(td.path()).as_path());
    let refused = pin(&shared, GrantKind::ReadOnly);
    assert!(
        matches!(refused, Err(DaclError::Failed(DaclFailure::NotLocal(_)))),
        "{:?}",
        refused.err()
    );
}

#[test]
fn an_absent_path_is_not_an_error() {
    let td = tempfile::tempdir().unwrap();
    let absent = real(td.path()).as_path().join("absent").join("deeper");
    assert!(pin(&absent, GrantKind::ReadOnly).unwrap().is_none());
}

#[test]
fn a_junction_on_the_leaf_is_refused() {
    let td = tempfile::tempdir().unwrap();
    let root = real(td.path());
    let [outside, link] = ["outside", "link"].map(|name| root.as_path().join(name));
    fs::create_dir(&outside).unwrap();
    let position = trace(&link);
    junction(&link, &outside);
    assert!(is_redirected(&FrozenPin::open(
        position.real(),
        GrantKind::ReadOnly
    )));
}

#[test]
fn a_junction_on_an_ancestor_is_refused() {
    let td = tempfile::tempdir().unwrap();
    let root = real(td.path());
    let [outside, link] = ["outside", "link"].map(|name| root.as_path().join(name));
    fs::create_dir_all(outside.join("inner")).unwrap();
    let position = trace(link.join("inner"));
    junction(&link, &outside);
    assert!(is_redirected(&FrozenPin::open(
        position.real(),
        GrantKind::ReadWrite
    )));
}

/// How many times the race below turns `a` into a junction and back.
const FLIPS: usize = 100;

/// Turn `a` from an empty directory into a junction to `outside` and back.
/// The walk racing it holds `a` open at moments, so Windows may refuse any
/// step, `a` pending deletion or its name still taken; a refused step leaves
/// `a` as it is, for the next flip to start from.
fn flip(a: &Path, outside: &Path) {
    if fs::remove_dir(a).is_ok() && mklink(a, outside).status.success() {
        let _ = fs::remove_dir(a);
    }
    let _ = fs::create_dir(a);
}

#[test]
fn a_directory_converted_to_a_junction_while_its_path_is_opened_is_never_descended() {
    // `a` flips between an empty directory and a junction to `outside`, which
    // holds `b`; only a walk that followed the junction could reach `b`.  A
    // walk that meets `a` mid-flip may also fail closed, on a name pending
    // deletion: what it must never do is hold `b`.
    let td = tempfile::tempdir().unwrap();
    let root = real(td.path());
    let [a, outside] = ["a", "outside"].map(|name| root.as_path().join(name));
    fs::create_dir_all(outside.join("b")).unwrap();
    fs::create_dir(&a).unwrap();
    let below = trace(a.join("b"));
    std::thread::scope(|s| {
        // Bounded on its own, and the walks end when it does: a panic on
        // either side leaves nothing for the scope to wait on forever.
        let flipper = s.spawn(|| {
            for _ in 0..FLIPS {
                flip(&a, &outside);
            }
        });
        // Attempt a walk even if the flipper has already finished.
        loop {
            let pinned = FrozenPin::open(below.real(), GrantKind::ReadOnly);
            assert!(
                !matches!(pinned, Ok(Some(_))),
                "descended through a converted component"
            );
            if flipper.is_finished() {
                break;
            }
        }
    });
}

#[test]
fn a_read_write_grant_stamps_dacl_and_label_through_the_held_handle() {
    with_scoped_state_dir(|| {
        let td = tempfile::tempdir().unwrap();
        let root = real(td.path());
        let sub = root.as_path().join("sub");
        fs::create_dir(&sub).unwrap();
        let pin = pin(root.as_path(), GrantKind::ReadWrite).unwrap().unwrap();
        ensure_frozen_grant(
            &pin,
            CAP_SID,
            GrantKind::ReadWrite,
            &SessionScope::default().child(),
        )
        .unwrap();
        assert!(labelled(&sub));
        assert!(
            super::super::explicit_ace_for_sid(pin.target(), CAP_SID, |_, mask, _| {
                mask & super::super::RW_MASK == super::super::RW_MASK
            })
            .unwrap()
        );
    });
}

/// The refusal says what the path meets, and keeps where it leads to itself.
#[test]
fn a_redirect_is_told_by_its_kind_and_advised_on() {
    let volume = [r"\\?\Volume{1234}\", r"\??\volume{1234}\"];
    let link = [r"\\?\D:\x", r"\\?\VolumeX", r"D:\Volume{1}"];
    for target in volume {
        let kind = target_kind(Some(Path::new(target)));
        assert_eq!(kind, RedirectedTargetKind::MountedVolume);
    }
    for target in link {
        let kind = target_kind(Some(Path::new(target)));
        assert_eq!(kind, RedirectedTargetKind::JunctionOrLink);
    }
    let at = || r"C:\mnt\data".to_owned();
    for (target_kind, says) in [
        (
            RedirectedTargetKind::JunctionOrLink,
            "an allowance names what it named when granted",
        ),
        (RedirectedTargetKind::MountedVolume, "drive letter"),
    ] {
        let (granted, at) = (at(), at());
        let failure = DaclFailure::Redirected {
            granted,
            at,
            target_kind,
        };
        assert!(!failure.to_string().contains(says));
        let failure = crate::fact::LaunchFailure::Dacl(failure);
        assert!(failure.advice().iter().any(|hint| hint.contains(says)));
        let reason = crate::fact::Reason::Launch(Box::new(failure));
        assert!(crate::error::Error::new(reason).plain().contains(says));
    }
}
