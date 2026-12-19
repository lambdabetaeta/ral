use super::{Carving, carve};
use crate::path::{Excluded, RealPath, Walked, shown};
use crate::test_helper::{real, trace};
use std::path::{Path, PathBuf};

/// A fixture tree: trailing `/` creates a directory, `@` a dangling link.
struct Tree {
    _dir: tempfile::TempDir,
    root: RealPath,
}

impl Tree {
    fn new(paths: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let tree = Self {
            root: real(dir.path()),
            _dir: dir,
        };
        for spelled in paths {
            let at = tree.path(spelled.trim_end_matches(['/', '@']));
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            match spelled.chars().last() {
                Some('/') => std::fs::create_dir_all(&at).unwrap(),
                Some('@') => link(&at),
                _ => std::fs::write(&at, b"").unwrap(),
            }
        }
        tree
    }

    /// Where `spelled` lies on disk under the root.
    fn path(&self, spelled: &str) -> PathBuf {
        let names = spelled.split('/').filter(|name| !name.is_empty());
        names.fold(self.root.as_path().to_path_buf(), |at, name| at.join(name))
    }

    fn real(&self, name: &str) -> RealPath {
        real(self.path(name))
    }

    /// The rendered path relative to the fixture root.
    fn spelled(&self, real: &RealPath) -> String {
        let names = real.relative_to(&self.root).expect("beneath the root");
        names.iter().fold(String::new(), |out, name| {
            format!("{out}/{}", shown(name.as_os_str()))
        })
    }
}

/// A link that leads nowhere in particular.
fn link(at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink("elsewhere", at).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file("elsewhere", at).unwrap();
}

fn plan(tree: &Tree, allow: &[RealPath], deny: &[&str]) -> (Vec<String>, Vec<String>) {
    let exclusions: Vec<_> = deny
        .iter()
        .map(|p| Excluded::walk(&crate::path::LexicalPath::absolute(&tree.path(p)).unwrap()))
        .collect::<Result<_, _>>()
        .unwrap();
    let exclusions: Vec<_> = exclusions.iter().collect();
    let Carving {
        mut whole,
        held,
        entries,
    } = carve(allow, &exclusions).unwrap();
    whole.extend(held.iter().map(|entry| entry.real().clone()));
    let entries = entries.iter().map(|dir| dir.real().clone()).collect();
    let spelled = |paths: Vec<RealPath>| {
        let mut out: Vec<String> = paths.iter().map(|p| tree.spelled(p)).collect();
        out.sort();
        out
    };
    (spelled(whole), spelled(entries))
}

fn strings(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|p| (*p).to_owned()).collect()
}

fn cfg() -> Tree {
    Tree::new(&[
        "/r/cfg/",
        "/r/cfg/gh/",
        "/r/cfg/gh/hosts.yml",
        "/r/cfg/git/",
        "/r/cfg/git/config",
        "/r/cfg/other.txt",
    ])
}

#[test]
fn an_allowance_with_no_exclusion_beneath_is_granted_whole_unlisted() {
    let tree = cfg();
    for deny in [&[][..], &["/r/elsewhere"], &["/r/cfgx/gh"]] {
        let (whole, entries) = plan(&tree, &[tree.real("/r/cfg")], deny);
        assert_eq!(whole, strings(&["/r/cfg"]), "{deny:?}");
        assert!(entries.is_empty(), "{deny:?}");
    }
}

#[test]
fn an_excluded_entry_is_withheld_and_its_siblings_granted() {
    let tree = cfg();
    let (whole, entries) = plan(&tree, &[tree.real("/r/cfg")], &["/r/cfg/gh"]);
    assert_eq!(whole, strings(&["/r/cfg/git", "/r/cfg/other.txt"]));
    assert_eq!(entries, strings(&["/r/cfg"]));
}

#[test]
fn a_deeper_exclusion_carves_every_directory_on_its_way() {
    let tree = Tree::new(&[
        "/a/", "/a/b/", "/a/b/c/", "/a/b/c/k", "/a/b/d", "/a/e/", "/a/e/f",
    ]);
    let (whole, entries) = plan(&tree, &[tree.real("/a")], &["/a/b/c"]);
    assert_eq!(whole, strings(&["/a/b/d", "/a/e"]));
    assert_eq!(entries, strings(&["/a", "/a/b"]));
}

#[test]
fn several_exclusions_carve_together() {
    let tree = Tree::new(&[
        "/a/", "/a/x", "/a/y", "/a/z", "/a/b/", "/a/b/c", "/a/b/d", "/a/e/", "/a/e/f",
    ]);
    let (whole, entries) = plan(&tree, &[tree.real("/a")], &["/a/x", "/a/y", "/a/b/c"]);
    assert_eq!(whole, strings(&["/a/b/d", "/a/e", "/a/z"]));
    assert_eq!(entries, strings(&["/a", "/a/b"]));
}

/// A file created after carving does not inherit an allowance on its parent.
#[test]
fn an_absent_exclusion_grants_every_entry_and_carves_the_directory() {
    let tree = cfg();
    let (whole, entries) = plan(&tree, &[tree.real("/r/cfg")], &["/r/cfg/op"]);
    assert_eq!(
        whole,
        strings(&["/r/cfg/gh", "/r/cfg/git", "/r/cfg/other.txt"])
    );
    assert_eq!(entries, strings(&["/r/cfg"]));
}

/// An absent directory on the way to the exclusion is not granted: there is
/// nothing there, and a grant would reach what is made there later.
#[test]
fn an_absent_directory_on_the_way_is_not_granted() {
    let tree = cfg();
    let (whole, entries) = plan(&tree, &[tree.real("/r/cfg")], &["/r/cfg/op/session"]);
    assert_eq!(
        whole,
        strings(&["/r/cfg/gh", "/r/cfg/git", "/r/cfg/other.txt"])
    );
    assert_eq!(entries, strings(&["/r/cfg"]));
}

/// The deny reading of names: an exclusion withholds every spelling a
/// filesystem could take for its name.
#[test]
fn an_exclusion_withholds_every_spelling_of_its_name() {
    let tree = cfg();
    let (whole, _) = plan(&tree, &[tree.real("/r/cfg")], &["/r/cfg/GH"]);
    assert_eq!(whole, strings(&["/r/cfg/git", "/r/cfg/other.txt"]));
}

#[test]
fn a_link_is_never_granted_nor_followed() {
    let tree = Tree::new(&[
        "/r/cfg/",
        "/r/cfg/gh/",
        "/r/cfg/l@",
        "/r/cfg/m@",
        "/r/cfg/k",
    ]);
    let (whole, entries) = plan(&tree, &[tree.real("/r/cfg")], &["/r/cfg/gh", "/r/cfg/m/x"]);
    assert_eq!(whole, strings(&["/r/cfg/k"]));
    assert_eq!(entries, strings(&["/r/cfg"]));
}

/// Nothing can be carved from what is not a directory, so it is withheld.
#[test]
fn a_non_directory_with_an_exclusion_beneath_is_withheld() {
    let tree = cfg();
    let (whole, entries) = plan(&tree, &[tree.real("/r/cfg")], &["/r/cfg/other.txt/x"]);
    assert_eq!(whole, strings(&["/r/cfg/gh", "/r/cfg/git"]));
    assert_eq!(entries, strings(&["/r/cfg"]));
    let (whole, entries) = plan(
        &tree,
        &[tree.real("/r/cfg/other.txt")],
        &["/r/cfg/other.txt/x"],
    );
    assert!(whole.is_empty() && entries.is_empty());
}

#[test]
fn an_absent_allowance_grants_nothing() {
    let tree = cfg();
    let gone = trace(tree.path("/r/gone"));
    let (whole, entries) = plan(&tree, std::slice::from_ref(gone.real()), &["/r/gone/x"]);
    assert!(whole.is_empty() && entries.is_empty());
}

/// An exclusion on an allowance or around it is no carving's to answer: the
/// allowance passes whole, unlisted, for the backend to refuse — even with
/// another exclusion beneath it.
#[test]
fn an_exclusion_on_or_around_an_allowance_passes_it_whole() {
    let tree = cfg();
    for deny in [
        &["/r/cfg"][..],
        &["/r"],
        &["/r/cfg", "/r/cfg/gh"],
        &["/R/CFG"],
    ] {
        let (whole, entries) = plan(&tree, &[tree.real("/r/cfg")], deny);
        assert_eq!(whole, strings(&["/r/cfg"]), "{deny:?}");
        assert!(entries.is_empty(), "{deny:?}");
    }
}

#[test]
fn each_allowance_is_carved_on_its_own() {
    let tree = cfg();
    let (whole, entries) = plan(
        &tree,
        &[
            tree.real("/r/cfg"),
            tree.real("/r/cfg/git"),
            trace(tree.path("/r/other")).real().clone(),
        ],
        &["/r/cfg/gh"],
    );
    assert_eq!(
        whole,
        strings(&["/r/cfg/git", "/r/cfg/git", "/r/cfg/other.txt", "/r/other"])
    );
    assert_eq!(entries, strings(&["/r/cfg"]));
}

/// What cannot be listed cannot be carved, and is not granted whole instead.
/// Skipped where permissions do not bind the process: it lists anything.
#[cfg(unix)]
#[test]
fn an_unlistable_directory_ends_the_plan() {
    use std::os::unix::fs::PermissionsExt;
    let tree = Tree::new(&["/a/", "/a/b/", "/a/b/c", "/a/d"]);
    let locked = tree.path("/a/b");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let excluded =
        Excluded::walk(&crate::path::LexicalPath::absolute(&tree.path("/a/b/c")).unwrap()).unwrap();
    let refused = carve(&[tree.real("/a")], &[&excluded]);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    if let Err(why) = refused {
        let at = shown(tree.real("/a/b").as_path());
        assert!(matches!(why, crate::fact::ProjectionFailure::Carve { path, .. } if path == at));
    }
}

#[test]
fn a_moved_denied_file_is_withheld_from_a_directory_carved_for_another_exclusion() {
    let tree = Tree::new(&["/work/ok", "/elsewhere/secret"]);
    let exclusion = Excluded::walk(
        &crate::path::LexicalPath::absolute(&tree.path("/elsewhere/secret")).unwrap(),
    )
    .unwrap();
    let trigger =
        Excluded::walk(&crate::path::LexicalPath::absolute(&tree.path("/work/other")).unwrap())
            .unwrap();
    std::fs::rename(tree.path("/elsewhere/secret"), tree.path("/work/x")).unwrap();
    let carving = carve(&[tree.real("/work")], &[&exclusion, &trigger]).unwrap();
    assert!(
        carving.whole.is_empty(),
        "only examined entries are granted"
    );
    assert_eq!(
        carving
            .held
            .iter()
            .map(|entry| tree.spelled(entry.real()))
            .collect::<Vec<_>>(),
        ["/work/ok"]
    );
}
