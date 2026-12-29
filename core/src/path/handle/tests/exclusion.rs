//! An exclusion holds the object it was fixed to: by identity through every
//! name the object takes, by the walk's own descriptor against the
//! identity's reuse, and by position where the object is gone.

use super::super::super::exclusion::{Excluded, Walked};
use super::super::super::trace::{RealPath, Trace};
use super::super::resolve::{LeafMode, walk_excluded, walk_lenient};
use super::unix::{Laid, laid, spelled};
use super::{Around, LINK_READ, named};
use crate::data::datum::Datum;
use crate::path::{Depth, MatchedBy, Subject};
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};

fn deny(path: &Path) -> Excluded {
    walk_excluded(&spelled(path)).unwrap()
}

fn trace(path: &Path, mode: LeafMode) -> Trace {
    walk_lenient(&spelled(path), mode).unwrap()
}

/// How `deny` holds an access to `path` within it, if it does.
fn by(deny: &Excluded, path: &Path) -> Option<MatchedBy> {
    let access = trace(path, LeafMode::Follow);
    deny.matches(Subject::Access(&access), Depth::Within)
}

/// Where the object `excluded` names is now, if the handle can say.
fn current(excluded: &Excluded) -> Option<PathBuf> {
    let current = excluded.evidence().next().unwrap().current();
    current.map(|at| at.as_path().to_path_buf())
}

/// A file `d/secret` denied, with `elsewhere` beside `d`.
fn secret() -> (Laid, Excluded) {
    let dir = laid(&["d/secret=s", "elsewhere/"]);
    let excluded = deny(&dir.join("d/secret"));
    (dir, excluded)
}

fn hard_link(dir: &Path, from: &str, to: &str) {
    std::fs::hard_link(dir.join(from), dir.join(to)).unwrap();
}

/// The least way is cited: a rename or a hard link is the object under
/// another name.
#[test]
fn a_deny_holds_its_file_under_every_name_it_takes() {
    let (dir, excluded) = secret();
    let by = |rel: &str| by(&excluded, &dir.join(rel));
    assert_eq!(by("d/secret"), Some(MatchedBy::Name));
    hard_link(&dir, "d/secret", "elsewhere/h");
    assert_eq!(by("elsewhere/h"), Some(MatchedBy::Identity));
    for (from, to) in [("d/secret", "d/other"), ("d/other", "elsewhere/x")] {
        dir.rename(from, to);
        assert_eq!(by(to), Some(MatchedBy::Identity), "{to}");
        assert_eq!(by("d/secret"), Some(MatchedBy::Name), "{to}");
    }
}

/// A deny on a directory holds what the directory holds and nothing that
/// left it, or was linked from it by a process that could write it.
#[test]
fn a_deny_on_a_directory_does_not_follow_what_left_it() {
    let (dir, _) = secret();
    let excluded = deny(&dir.join("d"));
    hard_link(&dir, "d/secret", "elsewhere/h");
    dir.rename("d/secret", "elsewhere/x");
    assert_eq!(by(&excluded, &dir.join("elsewhere/x")), None);
    assert_eq!(by(&excluded, &dir.join("elsewhere/h")), None);
}

/// The tail is compared under `collision_key`: a case-insensitive volume
/// answers `.ENV` with the file `.env` would be, a FAT one `.env.` too.  An exact deny holds the
/// absent name and nothing beneath it.
#[test]
fn a_deny_on_an_absent_name_holds_it_after_its_directory_moves() {
    let dir = laid(&["d/"]);
    let excluded = deny(&dir.join("d/.env"));
    assert_eq!(by(&excluded, &dir.join("d/.env")), Some(MatchedBy::Name));
    let folded = by(&excluded, &dir.join("d/.ENV"));
    assert_eq!(folded, Some(MatchedBy::FoldedName));

    dir.rename("d", "d2");
    let held = Some(MatchedBy::Identity);
    for (rel, within, exact) in [
        ("d2/.env", held, held),
        ("d2/.ENV", held, held),
        ("d2/.env/x", held, None),
        ("d2/.env.", held, held),
        ("d2/other", None, None),
    ] {
        let access = trace(&dir.join(rel), LeafMode::Follow);
        let matches = |depth| excluded.matches(Subject::Access(&access), depth);
        assert_eq!(matches(Depth::Within), within, "{rel} within");
        assert_eq!(matches(Depth::Exact), exact, "{rel} exactly");
    }
}

#[test]
fn a_deny_on_an_absent_name_holds_it_through_a_recreated_directory() {
    let dir = laid(&["d/a/"]);
    let excluded = deny(&dir.join("d/a/b"));
    std::fs::remove_dir(dir.join("d/a")).unwrap();
    dir.rename("d", "d2");
    std::fs::create_dir(dir.join("d2/a")).unwrap();
    let recreated = by(&excluded, &dir.join("d2/a/b"));
    assert_eq!(recreated, Some(MatchedBy::Identity));
}

/// A deny spelled through a name that is not there, folded away, is fixed to
/// the objects the direct spelling is: a file, or a link and its target.
#[test]
fn a_deny_through_a_name_folded_away_is_the_direct_one() {
    let dir = laid(&["tgt=", "dlink -> tgt"]);
    for (rel, followed) in [("tgt", "tgt"), ("dlink", "tgt")] {
        let excluded = deny(&dir.join("missing/..").join(rel));
        assert_eq!(excluded, deny(&dir.join(rel)), "{rel}");
        assert_eq!(excluded.followed().real().as_path(), dir.join(followed));
    }
}

/// A listing's record of an entry is the parent's trace plus its one step.
#[test]
fn a_listed_entry_is_held_by_its_identity() {
    let (dir, excluded) = secret();
    hard_link(&dir, "d/secret", "elsewhere/h");
    let listed = dir.entered("elsewhere");
    let entry = listed.read_dir().unwrap().next().expect("it is listed");
    let record = entry.listed().expect("it was seen");
    let held = excluded.matches(Subject::Listed(&record), Depth::Within);
    assert_eq!(held, Some(MatchedBy::Identity));
}

/// Two spellings of one directory through a bind mount: the mount's root has
/// the identity of the directory it shows, so the path under the mount is
/// the denied object's.  Run in a user and mount namespace of its own, where
/// `mount --bind` is allowed; the namespace re-runs this test with
/// `RAL_TEST_BIND` set.
#[cfg(target_os = "linux")]
#[test]
fn a_deny_holds_a_file_under_a_bind_mount_of_its_directory() {
    const ME: &str = "a_deny_holds_a_file_under_a_bind_mount_of_its_directory";
    if let Some(dir) = std::env::var_os("RAL_TEST_BIND") {
        let dir = PathBuf::from(dir);
        let excluded = deny(&dir.join("d/secret"));
        let bound = by(&excluded, &dir.join("bound/secret"));
        assert_eq!(bound, Some(MatchedBy::Identity));
        return;
    }
    let dir = laid(&["d/secret=s", "bound/"]);
    let script =
        "mount --bind \"$DIR/d\" \"$DIR/bound\" && \"$TEST\" --exact \"$NAME\" --nocapture";
    let status = std::process::Command::new("unshare")
        .args(["--user", "--map-root-user", "--mount"])
        .args(["--propagation", "private", "sh", "-c", script])
        .env("RAL_TEST_BIND", &*dir)
        .env("DIR", &*dir)
        .env("TEST", std::env::current_exe().unwrap())
        .env(
            "NAME",
            crate::test_helper::subprocess::exact_name(module_path!(), ME),
        )
        .status();
    match status.map(|s| s.code()) {
        Ok(Some(0)) => {}
        Ok(Some(101)) => panic!("the deny did not hold the file under the bind mount"),
        _ => eprintln!("skip: no user and mount namespace with `mount --bind` is available here"),
    }
}

/// A deny on a link holds the link and what it reached, each by its own
/// handle; once another link is at its name, a `NoFollow` probe of the name is
/// still held and a `Follow` access through it, now reaching `other`, is not.
#[test]
fn a_deny_on_a_link_holds_the_link_and_the_target_it_had() {
    let dir = laid(&["tgt=t", "other=o", "dlink -> tgt"]);
    let excluded = deny(&dir.join("dlink"));
    let probe = |rel: &str| {
        let probe = trace(&dir.join(rel), LeafMode::NoFollow);
        excluded.matches(Subject::Access(&probe), Depth::Within)
    };
    dir.rename("dlink", "moved-link");
    assert_eq!(probe("moved-link"), Some(MatchedBy::Identity));
    symlink("other", dir.join("dlink")).unwrap();
    assert_eq!(probe("dlink"), Some(MatchedBy::Name));
    assert_eq!(by(&excluded, &dir.join("dlink")), None);
    assert_eq!(by(&excluded, &dir.join("other")), None);

    assert_eq!(by(&excluded, &dir.join("tgt")), Some(MatchedBy::Name));
    dir.rename("tgt", "moved");
    assert_eq!(by(&excluded, &dir.join("moved")), Some(MatchedBy::Identity));
}

/// `dlink`, a link to `tgt`, replaced at its name between the walk's hold of
/// it and its read of the target: the deny is on what the held link named.
#[test]
fn a_link_replaced_around_the_read_holds_the_held_links_target() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Swap {
        Renamed,
        RenamedAndBack,
        Unlinked,
    }
    for swap in [Swap::Renamed, Swap::RenamedAndBack, Swap::Unlinked] {
        let dir = laid(&["tgt/", "other/", "dlink -> tgt"]);
        let (link, away) = (dir.join("dlink"), dir.join("away"));
        let step = move |around| match around {
            Around::Before => {
                match swap {
                    Swap::Unlinked => std::fs::remove_file(&link).unwrap(),
                    _ => std::fs::rename(&link, &away).unwrap(),
                }
                symlink("other", &link).unwrap();
            }
            Around::After if swap == Swap::RenamedAndBack => {
                std::fs::rename(&away, &link).unwrap();
            }
            Around::After => {}
        };
        LINK_READ.with(|hook| *hook.borrow_mut() = Some(Box::new(step)));
        let excluded = walk_excluded(&spelled(&dir.join("dlink")));
        LINK_READ.with(|hook| *hook.borrow_mut() = None);
        match excluded {
            Ok(excluded) => {
                assert_eq!(excluded.followed().real().as_path(), dir.join("tgt"));
                assert_eq!(by(&excluded, &dir.join("other")), None, "{swap:?}");
            }
            #[cfg(target_os = "macos")]
            Err(e) if swap == Swap::Unlinked => {
                assert_eq!(e.raw_os_error(), Some(libc::EINVAL));
            }
            Err(e) => panic!("{swap:?}: the held link could not be read: {e}"),
        }
    }
}

/// A file removed and made again at its name is another object, met by the
/// deny's position; the old object's identity is held, so no file made while
/// the deny stands is given it.
#[test]
fn the_held_identity_is_not_reused_while_the_deny_stands() {
    let (dir, excluded) = secret();
    let old = named(&excluded).last_id();
    std::fs::remove_file(dir.join("d/secret")).unwrap();
    let evidence = excluded.evidence().next().unwrap();
    let handle = evidence.handle_for_test().expect("the leaf is held");
    assert_eq!(handle.metadata().unwrap().nlink(), 0, "the inode is kept");
    for fresh in ["d/secret", "fresh", "fresher"] {
        std::fs::write(dir.join(fresh), "new").unwrap();
        let met = trace(&dir.join(fresh), LeafMode::Follow);
        assert_ne!(met.last_id(), old, "{fresh}");
    }
    assert_eq!(by(&excluded, &dir.join("d/secret")), Some(MatchedBy::Name));
}

#[test]
fn rehold_keeps_a_live_handle_after_rename_and_unlink() {
    let (dir, mut excluded) = secret();
    let recorded = named(&excluded).clone();
    dir.rename("d/secret", "elsewhere/x");
    excluded.rehold();
    assert_eq!(excluded.held_ids(), [Some(recorded.last_id())]);
    std::fs::remove_file(dir.join("elsewhere/x")).unwrap();
    excluded.rehold();
    assert_eq!(excluded.held_ids(), [Some(recorded.last_id())]);
    assert_eq!(named(&excluded), &recorded);
}

/// An absent name is held by its directory, kept or reacquired, though the
/// name is made since.
#[test]
fn rehold_of_an_absent_name_keeps_its_directory_after_the_name_is_made() {
    let dir = laid(&["d/"]);
    let mut kept = deny(&dir.join("d/.env"));
    let held = kept.held_ids();
    let mut decoded = Excluded::decode(&kept.clone().encode()).unwrap();
    std::fs::write(dir.join("d/.env"), "KEY=1").unwrap();
    for excluded in [&mut kept, &mut decoded] {
        excluded.rehold();
        assert_eq!(excluded.held_ids(), held);
        assert_eq!(by(excluded, &dir.join("d/.env")), Some(MatchedBy::Name));
    }
    dir.rename("d", "d2");
    let moved = by(&decoded, &dir.join("d2/.env"));
    assert_eq!(moved, Some(MatchedBy::Identity));
}

#[test]
fn reopening_exclusion_evidence_requires_its_recorded_identity() {
    let (dir, excluded) = secret();
    let encoded = excluded.clone().encode();
    let reheld = || {
        let mut back = Excluded::decode(&encoded).unwrap();
        assert_eq!(back.held_ids(), [None]);
        assert_eq!(current(&back), None);
        back.rehold();
        back.held_ids()
    };
    assert_eq!(reheld(), excluded.held_ids());
    dir.rename("d/secret", "elsewhere/x");
    assert_eq!(reheld(), [None], "nothing is at the position");
    std::fs::write(dir.join("d/secret"), "replacement").unwrap();
    assert_eq!(reheld(), [None], "another object is");
}

#[test]
fn rehold_refuses_a_spliced_ancestor_symlink() {
    let dir = laid(&["a/secret=s", "a/d/", "b/"]);
    let denied = ["a/secret", "a/d/.env"].map(|rel| deny(&dir.join(rel)).encode());
    dir.rename("a/secret", "b/secret");
    dir.rename("a/d", "b/d");
    std::fs::remove_dir(dir.join("a")).unwrap();
    symlink("b", dir.join("a")).unwrap();
    for encoded in denied {
        let mut back = Excluded::decode(&encoded).unwrap();
        back.rehold();
        assert_eq!(back.held_ids(), [None]);
    }
}

/// A held object's other hard links are not where it is. macOS may name an
/// object that has several by any of them.
#[test]
fn current_follows_a_held_file_until_its_name_is_unlinked() {
    let (dir, excluded) = secret();
    assert_eq!(current(&excluded), Some(dir.join("d/secret")));
    assert_eq!(excluded.positions(), [named(&excluded).real().clone()]);
    if !cfg!(target_os = "macos") {
        hard_link(&dir, "d/secret", "h");
    }
    for (from, to) in [("d/secret", "d/x"), ("d/x", "elsewhere/x")] {
        dir.rename(from, to);
        assert_eq!(current(&excluded), Some(dir.join(to)));
        let positions = excluded.positions();
        let positions: Vec<_> = positions.iter().map(RealPath::as_path).collect();
        assert_eq!(positions.len(), 2);
        assert!(positions.contains(&&*dir.join("d/secret")));
        assert!(positions.contains(&&*dir.join(to)));
    }
    std::fs::remove_file(dir.join("elsewhere/x")).unwrap();
    assert_eq!(current(&excluded), None);
}

#[test]
fn current_finds_no_hard_link_once_the_held_name_is_unlinked() {
    let (dir, excluded) = secret();
    hard_link(&dir, "d/secret", "elsewhere/h");
    std::fs::remove_file(dir.join("d/secret")).unwrap();
    assert_eq!(current(&excluded), None);
}

#[test]
fn current_follows_a_directory_and_preserves_an_absent_tail() {
    let dir = laid(&["d/"]);
    let denied = ["d", "d/.env"].map(|rel| deny(&dir.join(rel)));
    dir.rename("d", "e");
    let now = [dir.join("e"), dir.join("e/.env")].map(Some);
    assert_eq!(denied.each_ref().map(current), now);
}

#[cfg(target_os = "linux")]
#[test]
fn current_keeps_a_literal_deleted_suffix_and_rejects_a_deleted_objects_namesake() {
    let (dir, excluded) = secret();
    dir.rename("d/secret", "d/x (deleted)");
    assert_eq!(current(&excluded), Some(dir.join("d/x (deleted)")));
    dir.rename("d/x (deleted)", "d/y");
    std::fs::remove_file(dir.join("d/y")).unwrap();
    std::fs::write(dir.join("d/y (deleted)"), "namesake").unwrap();
    assert_eq!(current(&excluded), None);
}
