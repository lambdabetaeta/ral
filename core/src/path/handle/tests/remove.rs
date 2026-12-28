//! `remove_all` on every host: what it judges, what it skips, and what a
//! failure names.

use std::convert::Infallible;
use std::io;
use std::path::Path;

use super::super::{Located, Writing};
use super::writing;
use crate::authority::grant::value::{Grant, Side, listed};
use crate::authority::policy::{Baseline, GrantStack, Refused};
use crate::fact::PinnedBinary;
#[cfg(unix)]
use crate::own::OwnDir;
use crate::test_helper::{absolute, located};

fn held(path: &Path) -> Located<Writing> {
    writing(located(path))
}

/// A denied descendant, or a baseline-pinned binary beneath a writable
/// directory, refuses the removal and stays.
#[test]
fn remove_all_refuses_denied_and_pinned_descendants() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tmp.path().join("tree");
    let secret = tree.join("sub").join("secret");
    std::fs::create_dir_all(tree.join("sub")).unwrap();
    std::fs::write(&secret, b"kept").unwrap();

    let layer = crate::test_helper::layer(Grant {
        allow: Side {
            read: listed([absolute("/")]),
            write: listed([absolute("/")]),
            ..Side::default()
        },
        deny: Side {
            read: listed([absolute(
                located(&secret).real().as_path().to_str().unwrap(),
            )]),
            ..Side::default()
        },
    });
    let mut shell = crate::test_helper::core_shell();
    shell.with_layer(layer, |shell| {
        let target = shell.judge::<Writing>(located(&tree)).unwrap();
        assert!(
            (target.remove_all(|child| shell.judge::<Writing>(child))).is_err(),
            "a denied descendant refuses the removal"
        );
    });
    assert_eq!(std::fs::read(&secret).unwrap(), b"kept");

    let pinned = tmp.path().join("pinned");
    let tool = pinned.join("tool");
    std::fs::create_dir(&pinned).unwrap();
    std::fs::write(&tool, b"pinned").unwrap();
    let id = (located(&tool).trace().leaf_id()).expect("a file has an identity");
    let baseline = Baseline::of_host()
        .unwrap()
        .with_images(None, vec![(id, PinnedBinary::Ral)]);
    let open = GrantStack::root();
    let target = (open.judge::<Writing, _>(&baseline, located(&pinned))).unwrap();
    assert!(matches!(
        target.remove_all(|child| open.judge::<Writing, _>(&baseline, child)),
        Err(Refused::Guarded(PinnedBinary::Ral))
    ));
    assert_eq!(std::fs::read(&tool).unwrap(), b"pinned");
}

/// An entry gone before its turn is skipped: here a sibling another process
/// removed while the first entry was judged.
#[test]
fn remove_all_skips_an_entry_gone_before_its_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tmp.path().join("tree");
    std::fs::create_dir(&tree).unwrap();
    std::fs::write(tree.join("a"), b"").unwrap();
    std::fs::write(tree.join("b"), b"").unwrap();

    // Names are taken in order: `a` is judged before `b` is located.
    let Ok(removed) = held(&tree).remove_all(|child| {
        if child.real().as_path().ends_with("a") {
            std::fs::remove_file(tree.join("b")).unwrap();
        }
        Ok::<_, Infallible>(writing(child))
    });
    removed.unwrap();
    assert!(!tree.exists());
}

/// A failure names the entry it happened at, not the tree: here a directory
/// another process wrote into after it was listed.
#[test]
fn remove_all_names_the_entry_it_failed_at() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tmp.path().join("tree");
    let sub = tree.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("listed"), b"").unwrap();

    let Ok(removed) = held(&tree).remove_all(|child| {
        if child.real().as_path().ends_with("listed") {
            std::fs::write(sub.join("unlisted"), b"").unwrap();
        }
        Ok::<_, Infallible>(writing(child))
    });
    let (at, e) = removed.unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::DirectoryNotEmpty, "{e}");
    assert_eq!(at, *located(&sub).real());
    assert!(sub.join("unlisted").exists());
}

/// Go makes each directory of its module cache read-only, and a program may shut one entirely.
#[cfg(unix)]
#[test]
fn remove_all_enters_the_directories_that_keep_their_owner_out() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let tmp = OwnDir::for_test("remove").unwrap();
    let (tree, elsewhere) = (tmp.path().join("tree"), tmp.path().join("elsewhere"));
    let shut = |dir: &Path, mode| {
        std::fs::set_permissions(dir, PermissionsExt::from_mode(mode)).unwrap();
    };
    std::fs::create_dir(&elsewhere).unwrap();
    shut(&elsewhere, 0o555);
    // macOS holds no directory that its owner may not read, so it cannot open one to him.
    let unread: &[_] = if cfg!(target_os = "macos") {
        &[]
    } else {
        &[("unlisted", 0o300), ("shut", 0o000)]
    };
    for &(name, mode) in std::iter::once(&("read-only", 0o555)).chain(unread) {
        let dir = tree.join(name);
        std::fs::create_dir_all(dir.join("below")).unwrap();
        std::fs::write(dir.join("below/file"), b"").unwrap();
        symlink(&elsewhere, dir.join("link")).unwrap();
        shut(&dir.join("below"), mode);
        shut(&dir, mode);
    }
    shut(&tree, 0o555);

    let Ok(removed) = held(&tree).remove_all(|child| Ok::<_, Infallible>(writing(child)));
    removed.unwrap();
    assert!(!tree.exists());
    // No link is followed.
    let mode = std::fs::metadata(&elsewhere).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o555);
}

/// What cannot be removed keeps nothing else.
#[test]
fn remove_all_goes_on_past_a_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tmp.path().join("tree");
    let stuck = tree.join("a");
    std::fs::create_dir_all(&stuck).unwrap();
    std::fs::write(stuck.join("listed"), b"").unwrap();
    std::fs::write(tree.join("b"), b"").unwrap();

    let Ok(removed) = held(&tree).remove_all(|child| {
        if child.real().as_path().ends_with("listed") {
            std::fs::write(stuck.join("unlisted"), b"").unwrap();
        }
        Ok::<_, Infallible>(writing(child))
    });
    let (at, e) = removed.unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::DirectoryNotEmpty, "{e}");
    assert_eq!(at, *located(&stuck).real());
    assert!(!tree.join("b").exists());
}

#[cfg(unix)]
#[test]
fn remove_all_leaves_its_mode_to_a_directory_that_stays() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = OwnDir::for_test("remove").unwrap();
    let stuck = tmp.path().join("tree");
    std::fs::create_dir(&stuck).unwrap();
    std::fs::write(stuck.join("listed"), b"").unwrap();
    std::fs::set_permissions(&stuck, PermissionsExt::from_mode(0o555)).unwrap();

    let Ok(removed) = held(&stuck).remove_all(|child| {
        std::fs::write(stuck.join("unlisted"), b"").unwrap();
        Ok::<_, Infallible>(writing(child))
    });
    let _ = removed.unwrap_err();
    let mode = std::fs::metadata(&stuck).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o555);
}
