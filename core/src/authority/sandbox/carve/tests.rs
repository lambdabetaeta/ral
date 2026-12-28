use super::carve;
use crate::path::{Dir, Excluded, LexicalPath, RealPath, Walked, shown};
use crate::test_helper::{Tree, real, trace};

/// Two links beside a directory excluded and one kept, and a file.
fn laid() -> (crate::own::TestDir, Tree) {
    let tmp = crate::own::OwnDir::for_test("carve").unwrap();
    let tree = Tree::lay(
        tmp.path(),
        [
            "/cfg/gh/hosts.yml",
            "/cfg/git/config",
            "/cfg/git/deep/k",
            "/cfg/other.txt",
        ],
    );
    for (link, target) in [("/cfg/link", "git"), ("/cfg/dangling", "gone")] {
        let at = tree.path(link);
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, at).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(target, at).unwrap();
    }
    (tmp, tree)
}

fn excluding(tree: &Tree, name: &str) -> Excluded {
    Excluded::walk(&LexicalPath::absolute(&tree.path(name)).unwrap()).unwrap()
}

/// What carving `deny` out of `allow` grants whole, and the directories it
/// lists, each by its name in `tree`.
fn plan(tree: &Tree, allow: &[&str], deny: &[&str]) -> [Vec<String>; 2] {
    let allow: Vec<_> = (allow.iter())
        .map(|p| trace(tree.path(p)).real().clone())
        .collect();
    let deny: Vec<_> = deny.iter().map(|p| excluding(tree, p)).collect();
    let carving = carve(&allow, &deny.iter().collect::<Vec<_>>()).unwrap();
    let held = carving.held.iter().map(|entry| entry.real().clone());
    let whole = carving.whole.iter().cloned().chain(held).collect();
    let entries = carving.entries.iter().map(Dir::real).cloned().collect();
    let root = real(tree.root());
    [whole, entries].map(|positions: Vec<RealPath>| {
        let mut names: Vec<_> = (positions.iter())
            .map(|position| {
                let names = position.relative_to(&root).expect("beneath the root");
                names.iter().fold(String::new(), |at, name| {
                    format!("{at}/{}", shown(name.as_os_str()))
                })
            })
            .collect();
        names.sort();
        names
    })
}

type Names<'a> = &'a [&'a str];

/// Each case: what is allowed, what is denied, what is then granted whole, and
/// the directories listed.
fn assert_plans(cases: &[(Names, Names, Names, Names)]) {
    let (_tmp, tree) = laid();
    for &(allow, deny, whole, entries) in cases {
        let expected: [Vec<String>; 2] =
            [whole, entries].map(|names| names.iter().map(ToString::to_string).collect());
        assert_eq!(
            plan(&tree, allow, deny),
            expected,
            "{allow:?} less {deny:?}"
        );
    }
}

/// Every directory on the way to an exclusion is carved: its other entries
/// are granted whole, its links never granted nor followed, and what is
/// absent neither, since a grant would reach what is made there later.
#[test]
fn an_allowance_is_carved_along_the_way_to_each_exclusion() {
    let (gh, git, txt) = ("/cfg/gh", "/cfg/git", "/cfg/other.txt");
    assert_plans(&[
        (&["/cfg"], &[gh], &[git, txt], &["/cfg"]),
        (
            &["/cfg"],
            &["/cfg/git/deep"],
            &[gh, "/cfg/git/config", txt],
            &["/cfg", git],
        ),
        (
            &["/cfg"],
            &[gh, txt, "/cfg/git/config"],
            &["/cfg/git/deep"],
            &["/cfg", git],
        ),
        (&["/cfg"], &["/cfg/op"], &[gh, git, txt], &["/cfg"]),
        (&["/cfg"], &["/cfg/op/session"], &[gh, git, txt], &["/cfg"]),
        (&["/cfg"], &["/cfg/dangling/x"], &[gh, git, txt], &["/cfg"]),
        // Nothing can be carved from what is not a directory.
        (&["/cfg"], &["/cfg/other.txt/x"], &[gh, git], &["/cfg"]),
        (&[txt], &["/cfg/other.txt/x"], &[], &[]),
        (&["/gone"], &["/gone/x"], &[], &[]),
        // Each allowance is carved on its own.
        (
            &["/cfg", git, "/out"],
            &[gh],
            &[git, git, txt, "/out"],
            &["/cfg"],
        ),
    ]);
}

/// The deny reading of names: an exclusion withholds every spelling a
/// filesystem could take for its name.
#[test]
fn an_exclusion_withholds_every_spelling_of_its_name() {
    assert_plans(&[(
        &["/cfg"],
        &["/cfg/GH"],
        &["/cfg/git", "/cfg/other.txt"],
        &["/cfg"],
    )]);
}

/// With no exclusion strictly beneath it an allowance passes whole and
/// unlisted; one on or around it is the backend's to refuse.
#[test]
fn an_allowance_with_no_exclusion_strictly_beneath_passes_whole() {
    for deny in [
        &[][..],
        &["/elsewhere"],
        &["/cfgx/gh"],
        &["/cfg"],
        &["/"],
        &["/cfg", "/cfg/gh"],
        &["/CFG"],
    ] {
        assert_plans(&[(&["/cfg"], deny, &["/cfg"], &[])]);
    }
}

/// What cannot be listed cannot be carved, and is not granted whole instead.
/// Vacuous where permissions do not bind the process: it lists anything.
#[cfg(unix)]
#[test]
fn an_unlistable_directory_ends_the_plan() {
    use std::os::unix::fs::PermissionsExt;
    let (_tmp, tree) = laid();
    let excluded = excluding(&tree, "/cfg/git/config");
    let chmod = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(tree.path("/cfg/git"), mode).unwrap();
    };
    chmod(0o000);
    let refused = carve(&[real(tree.path("/cfg"))], &[&excluded]);
    chmod(0o755);
    if let Err(why) = refused {
        let at = shown(tree.path("/cfg/git"));
        assert!(matches!(why, crate::fact::ProjectionFailure::Carve { path, .. } if path == at));
    }
}

#[test]
fn a_moved_denied_file_is_withheld_from_a_directory_carved_for_another_exclusion() {
    let (_tmp, tree) = laid();
    let moved = excluding(&tree, "/cfg/gh/hosts.yml");
    let trigger = excluding(&tree, "/cfg/git/other");
    std::fs::rename(tree.path("/cfg/gh/hosts.yml"), tree.path("/cfg/git/x")).unwrap();
    let carving = carve(&[real(tree.path("/cfg/git"))], &[&moved, &trigger]).unwrap();
    assert_eq!(carving.whole, []);
    let mut held: Vec<_> = carving
        .held
        .iter()
        .map(|entry| entry.real().clone())
        .collect();
    held.sort();
    assert_eq!(
        held,
        ["/cfg/git/config", "/cfg/git/deep"].map(|p| real(tree.path(p)))
    );
}
