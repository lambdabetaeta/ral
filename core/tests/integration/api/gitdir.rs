// The fixtures are Unix path shapes, and a cwd outside a repository is `/`.
#![cfg(unix)]

//! A `gitdir` grant path accepts a `.git` pointer only if the git directory
//! claims the working tree back, by the place it names.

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

const LINKED: &str = "main/.git/worktrees/w";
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
    // A linked worktree is claimed by its `gitdir` file, absolute or relative.
    takes(&[TO_LINKED, (BACK, "{r}/wt/.git\n")], "wt", LINKED);
    takes(
        &[TO_LINKED_RELATIVE, (BACK, "../../../../wt/.git\n")],
        "wt",
        LINKED,
    );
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
        let (_tmp, root) = tree(files);
        resolve_gitdir(&root.join("wt")).expect_err(files[0].1);
    }
}

/// The claim is by position: a link to the tree names it, and a hard link of
/// its `.git` file names another place.
#[test]
fn a_claim_is_by_position_not_by_object() {
    let (_tmp, root) = tree(&[TO_LINKED, (BACK, "{r}/alias/.git\n")]);
    std::os::unix::fs::symlink(root.join("wt"), root.join("alias")).unwrap();
    assert_eq!(
        resolve_gitdir(&root.join("wt")).unwrap(),
        root.join(LINKED).display().to_string()
    );

    let (_tmp, root) = tree(&[TO_LINKED, (BACK, "{r}/other/.git\n"), ("other/x", "")]);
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
