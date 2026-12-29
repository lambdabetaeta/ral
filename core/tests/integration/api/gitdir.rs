// The fixtures are Unix path shapes, and a cwd outside a repository is `/`.
#![cfg(unix)]

//! A `gitdir` grant path accepts a `.git` pointer only if the git directory
//! claims the working tree back, by the place it names and no link; a linked
//! worktree's leads on to the repository's.

use ral_core::authority::grant::freeze::{GrantResolver, PathBase};
use ral_core::environ::EnvVars;
use ral_core::error::Error;
use ral_core::own::{OwnDir, TestDir};
use ral_core::path::CwdPath;
use std::path::{Path, PathBuf};

fn resolve_gitdir(cwd: &Path) -> Result<String, Error> {
    let cwd = CwdPath::new(cwd.to_path_buf()).expect("a tempdir is absolute");
    GrantResolver::at(EnvVars::new(), cwd)
        .resolve_path(&PathBase::Gitdir.path("."))
        .map(|path| path.expect("gitdir must resolve to a path").into_string())
}

/// A fresh tree, removed on drop, and its canonical path.
fn root() -> (TestDir, PathBuf) {
    let tmp = OwnDir::for_test("gitdir").unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    (tmp, root)
}

/// [`root`] holding `files`, `{r}` in a text naming it.
fn tree(files: &[(&str, &str)]) -> (TestDir, PathBuf) {
    let (tmp, root) = root();
    for (path, text) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text.replace("{r}", root.to_str().unwrap())).unwrap();
    }
    (tmp, root)
}

const MAIN: &str = "main/.git";
/// [`MAIN`], as a git directory.
const REPOSITORY: [(&str, &str); 3] = [
    ("main/.git/HEAD", ""),
    ("main/.git/objects/x", ""),
    ("main/.git/refs/x", ""),
];
const TO_LINKED: (&str, &str) = ("wt/.git", "gitdir: {r}/main/.git/worktrees/w\n");
const TO_LINKED_RELATIVE: (&str, &str) = ("wt/.git", "gitdir: ../main/.git/worktrees/w\n");
const BACK: &str = "main/.git/worktrees/w/gitdir";

/// Assert that the directory `cwd` of a tree of `files` resolves to `want`.
#[track_caller]
fn takes(files: &[(&str, &str)], cwd: &str, want: &str) {
    let (_tmp, root) = tree(files);
    let found = resolve_gitdir(&root.join(cwd)).expect(cwd);
    assert_eq!(found, root.join(want).display().to_string(), "from {cwd}");
}

#[test]
fn a_repository_that_claims_the_tree_is_taken() {
    takes(&[(".git/HEAD", ""), ("src/x", "")], "src", ".git");
    // A linked worktree is claimed by its `gitdir` file, absolute or relative, and
    // `commondir` has no say.
    let astray = ("main/.git/worktrees/w/commondir", "{r}/secret\n");
    for claim in [
        [TO_LINKED, (BACK, "{r}/wt/.git\n"), astray],
        [TO_LINKED_RELATIVE, (BACK, "../../../../wt/.git\n"), astray],
    ] {
        takes(&[&REPOSITORY[..], &claim].concat(), "wt", MAIN);
    }
    // A split repository and a submodule are claimed by `core.worktree`.
    takes(
        &[
            ("wt/.git", "gitdir: {r}/gd\n"),
            ("gd/config", "[core]\n\tworktree = {r}/wt\n"),
        ],
        "wt",
        "gd",
    );
    for cwd in ["sub", "sub/a/b"] {
        takes(
            &[
                ("sub/a/b/x", ""),
                ("sub/.git", "gitdir: ../.git/modules/sub\n"),
                (
                    ".git/modules/sub/config",
                    "[core]\n\tworktree = ../../../sub\n",
                ),
            ],
            cwd,
            ".git/modules/sub",
        );
    }
    assert_eq!(
        resolve_gitdir(Path::new("/")).unwrap(),
        "/",
        "outside a repository"
    );
}

#[test]
fn a_pointer_that_nothing_claims_back_is_refused() {
    for files in [
        &[("wt/.git", "this is not a pointer\n")][..],
        &[TO_LINKED, ("other/.git", ""), (BACK, "{r}/other/.git\n")],
        &[
            TO_LINKED_RELATIVE,
            ("other/.git", ""),
            (BACK, "../../../../other/.git\n"),
        ],
    ] {
        let (_tmp, root) = tree(&[&REPOSITORY[..], files].concat());
        resolve_gitdir(&root.join("wt")).expect_err(files[0].1);
    }
}

/// A tree kept in a folder `worktrees` may pass itself, or another tree, off as the
/// git directory of a linked worktree, and is granted nothing by it.
#[test]
fn a_claim_from_outside_a_repository_is_refused() {
    let own = [
        ("p/worktrees/a/.git", "gitdir: .\n"),
        ("p/worktrees/a/gitdir", "{r}/p/worktrees/a/.git\n"),
    ];
    let other = [
        ("p/worktrees/a/.git", "gitdir: ../b\n"),
        ("p/worktrees/b/gitdir", "{r}/p/worktrees/a/.git\n"),
    ];
    let alike = [("p/HEAD", ""), ("p/objects/x", ""), ("p/refs/x", "")];
    let checkout = [&alike[..], &[("p/.git/HEAD", "")]].concat();
    for (claim, project) in [(own, &[][..]), (other, &alike[..2]), (other, &checkout)] {
        let (_tmp, root) = tree(&[&claim[..], project].concat());
        let refusal = resolve_gitdir(&root.join("p/worktrees/a")).expect_err(claim[0].1);
        let why = refusal.describe();
        assert!(why.contains("from within a repository"), "{why}");
    }
}

/// So may a link put for the worktree's git directory, or for the folder of them.
#[test]
fn a_claim_that_a_link_leads_to_is_refused() {
    let claim = [TO_LINKED, ("p/worktrees/w/gitdir", "{r}/wt/.git\n")];
    for (link, to) in [
        ("main/.git/worktrees", "p/worktrees"),
        ("main/.git/worktrees/w", "p/worktrees/w"),
    ] {
        let (_tmp, root) = tree(&[&REPOSITORY[..], &claim].concat());
        let link = root.join(link);
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(root.join(to), link).unwrap();
        let refusal = resolve_gitdir(&root.join("wt")).expect_err(to);
        assert!(refusal.describe().contains("from within a repository"));
    }
}

/// `git worktree` records a tree by a path without links, so one on it leads to no
/// other tree: neither to one that holds the link nor to one beside it.
#[test]
fn a_claim_by_way_of_a_link_is_refused() {
    let records = [
        ("main/.git/worktrees/w", (BACK, "{r}/work/sub/.git\n")),
        ("gd", ("gd/config", "[core]\n\tworktree = {r}/work/sub\n")),
    ];
    for (git, record) in records {
        for (to, cwd) in [(".", "work"), ("other", "work/other")] {
            for by_link in [false, true] {
                let files = [record, ("work/other/x", "")];
                let (_tmp, root) = tree(&[&REPOSITORY[..], &files].concat());
                let (cwd, git) = (root.join(cwd), root.join(git));
                let sub = root.join("work/sub");
                std::os::unix::fs::symlink(to, &sub).unwrap();
                if by_link {
                    std::os::unix::fs::symlink(&git, cwd.join(".git")).unwrap();
                } else {
                    let pointer = format!("gitdir: {}\n", git.display());
                    std::fs::write(cwd.join(".git"), pointer).unwrap();
                }
                let why = resolve_gitdir(&cwd).unwrap_err().describe();
                let told = format!("through the link '{}'", sub.display());
                assert!(why.contains(&told), "{why}");
            }
        }
    }
}

/// How the shell came to the tree has no part in the claim.
#[test]
fn a_tree_reached_by_a_link_is_claimed() {
    for claim in [
        [TO_LINKED, (BACK, "{r}/wt/.git\n")],
        [TO_LINKED_RELATIVE, (BACK, "../../../../wt/.git\n")],
    ] {
        let (_tmp, root) = tree(&[&REPOSITORY[..], &claim].concat());
        std::fs::create_dir(root.join("far")).unwrap();
        for (link, to, cwd) in [
            ("far/to", "..", "far/to/wt"),
            ("far/tree", "../wt", "far/tree"),
        ] {
            std::os::unix::fs::symlink(to, root.join(link)).unwrap();
            let found = resolve_gitdir(&root.join(cwd)).unwrap();
            assert_eq!(found, root.join(MAIN).display().to_string());
        }
    }
}

/// A hard link of a tree's `.git` file names another place.
#[test]
fn a_claim_is_by_position_not_by_object() {
    let claim = [TO_LINKED, (BACK, "{r}/other/.git\n"), ("other/x", "")];
    let (_tmp, root) = tree(&[&REPOSITORY[..], &claim].concat());
    std::fs::hard_link(root.join("wt/.git"), root.join("other/.git")).unwrap();
    resolve_gitdir(&root.join("wt")).expect_err("another place claims it");
}

/// A tree the walk states and cannot hold still has a position, and the
/// claim is by position: it stands.
#[cfg(target_os = "macos")]
#[test]
fn gitdir_takes_a_claim_whose_tree_the_walk_only_states() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        ral_core::errln!("skipped: root ignores the mode that makes the tree unholdable");
        return;
    }
    let (_tmp, root) = root();
    std::fs::create_dir_all(root.join("gd")).unwrap();
    std::fs::create_dir_all(root.join("wt")).unwrap();
    std::fs::write(
        root.join("gd/config"),
        format!("[core]\n\tworktree = {}/wt\n", root.display()),
    )
    .unwrap();
    std::fs::write(
        root.join("wt/.git"),
        format!("gitdir: {}/gd\n", root.display()),
    )
    .unwrap();
    let wt = root.join("wt");
    std::fs::set_permissions(&wt, PermissionsExt::from_mode(0o300)).unwrap();

    let found = resolve_gitdir(&wt);
    std::fs::set_permissions(&wt, PermissionsExt::from_mode(0o700)).unwrap();
    assert_eq!(found.unwrap(), root.join("gd").display().to_string());
}
