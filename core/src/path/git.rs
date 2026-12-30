//! Git directory discovery for `gitdir` grant paths and working-tree walks.
//!
//! A `.git` that is a file or a link is accepted only if the git directory
//! claims the working tree, by its place on the disk ([`repository`]). Files are
//! read through the caller's `read`.

use crate::path::lex::{anchor_on, fold_dots, parent_or_cwd};
use crate::path::site::Silent;
use crate::path::{CwdPath, Kind, LeafMode, LexicalPath, RealPath, Trace, file_name, walk};
use crate::site::site;
use std::io;
use std::path::{Path, PathBuf};

/// The first ancestor of `cwd`, itself included, holding a `.git` entry —
/// file or directory, so a worktree or submodule is a root of its own.
fn work_tree_root(cwd: &Path) -> Option<&Path> {
    site!(Silent::GitRoot, cwd => ancestors())
        .find(|dir| site!(Silent::GitRoot, dir.join(".git") => exists()))
}

/// The directories from the working tree's root down to `cwd`, root first.
/// Outside a working tree, `cwd` alone.
pub fn work_tree_chain(cwd: &Path) -> Vec<&Path> {
    let mut chain: Vec<&Path> = match work_tree_root(cwd) {
        Some(root) => site!(Silent::GitWorkTreeChain, cwd => ancestors())
            .take_while(|dir| *dir != root)
            .chain([root])
            .collect(),
        None => vec![cwd],
    };
    chain.reverse();
    chain
}

/// [`work_tree_chain`] for what is read as instructions: `cwd` alone where the root's `.git`
/// is not the effective user's, or cannot be examined; elsewhere than Unix, the chain as it is.
pub fn instruction_chain(cwd: &Path) -> Vec<&Path> {
    #[cfg(unix)]
    return chain_of(cwd, rustix::process::geteuid().as_raw());
    #[cfg(not(unix))]
    work_tree_chain(cwd)
}

#[cfg(unix)]
fn chain_of(cwd: &Path, user: u32) -> Vec<&Path> {
    use std::os::unix::fs::MetadataExt;
    let chain = work_tree_chain(cwd);
    let git = site!(Silent::GitRoot, chain[0].join(".git") => symlink_metadata());
    if git.is_ok_and(|git| git.uid() == user) {
        chain
    } else {
        vec![cwd]
    }
}

/// Why a `.git` entry cannot name a git directory.
pub(crate) enum Pointer {
    Unreadable(std::io::Error),
    NoGitdirLine,
    /// The target names no repository's claim on this working tree.
    Unclaimed(PathBuf),
    /// The target claims this working tree by a path through a link, the first given.
    ByLink(PathBuf, RealPath),
}

/// A `.git` entry at `dot_git` that names no usable git directory.
pub(crate) struct BadPointer {
    pub dot_git: PathBuf,
    pub why: Pointer,
}

/// The git directory of the repository `cwd` is in, each file read through `read`.
///
/// A `.git` directory as it stands, or the [`repository`] that a `.git` link or
/// pointer file leads to.  `None` when no `.git` lies at or above `cwd`,
/// which leaves the sigil's fallback to its caller.
///
/// # Errors
/// A `.git` file that names no git directory (unreadable, or no `gitdir:`
/// line), or a file or link that leads to no [`repository`].
pub(crate) fn discover_git_dir(
    cwd: &Path,
    mut read: impl FnMut(&LexicalPath) -> io::Result<String>,
) -> Result<Option<PathBuf>, BadPointer> {
    let Some(tree) = work_tree_root(cwd) else {
        return Ok(None);
    };
    let dot_git = tree.join(".git");
    // A link or a file is the tree's content, so what it names must claim the tree.
    if is_dir(&dot_git) {
        return Ok(Some(dot_git));
    }
    let found = match reached(&dot_git, LeafMode::Follow) {
        // What is claimed, and granted, is where the link leads.
        Some(linked) if linked.kind() == Some(Kind::Dir) => {
            Ok(linked.real().as_path().to_path_buf())
        }
        // Folded as a grant's spelling is, so that what is granted is what is claimed.
        _ => read_pointer(&dot_git, &mut read).map(|named| fold_dots(&named)),
    }
    .and_then(|target| repository(target, tree, &mut read));
    found.map(Some).map_err(|why| BadPointer { dot_git, why })
}

/// The shared repository directory holding `info/exclude`: the target of a
/// linked worktree's `commondir`, or `git_dir` itself.
fn common_dir(git_dir: &Path, mut read: impl FnMut(&LexicalPath) -> io::Result<String>) -> PathBuf {
    let named = read_at(&mut read, &git_dir.join("commondir")).ok();
    named
        .as_deref()
        .map(record)
        .filter(|named| !named.is_empty())
        .and_then(|named| against(git_dir, named))
        .unwrap_or_else(|| git_dir.to_path_buf())
}

/// The `info/exclude` file of the repository whose `.git` entry is `dot_git`,
/// a directory or a pointer file: `None` where a pointer names no directory.
pub(crate) fn info_exclude(
    dot_git: &Path,
    is_dir: bool,
    mut read: impl FnMut(&LexicalPath) -> io::Result<String>,
) -> Option<LexicalPath> {
    let shared = if is_dir {
        dot_git.to_path_buf()
    } else {
        common_dir(&read_pointer(dot_git, &mut read).ok()?, &mut read)
    };
    LexicalPath::absolute(&shared.join("info").join("exclude"))
}

/// What a file of one path says: as git does, less the line ends after it, so
/// a name may end in a space.
fn record(contents: &str) -> &str {
    contents.trim_end_matches(['\n', '\r'])
}

/// `read` of the absolute path `path`.
fn read_at(
    read: &mut impl FnMut(&LexicalPath) -> io::Result<String>,
    path: &Path,
) -> io::Result<String> {
    read(&LexicalPath::absolute(path).ok_or_else(|| not_absolute(path))?)
}

fn not_absolute(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        crate::fact::PathIoLeaf::AbsoluteRequired(crate::text::quote_native(path.as_os_str())),
    )
}

/// A worktree's `.git` is a file whose body is `gitdir: <path>`, relative to where
/// the file's own directory is when it is not absolute.
fn read_pointer(
    dot_git: &Path,
    read: &mut impl FnMut(&LexicalPath) -> io::Result<String>,
) -> Result<PathBuf, Pointer> {
    let contents = read_at(read, dot_git).map_err(Pointer::Unreadable)?;
    let pointer = (record(&contents).strip_prefix("gitdir: ")).ok_or(Pointer::NoGitdirLine)?;
    against(parent_or_cwd(dot_git), pointer)
        .ok_or_else(|| Pointer::Unreadable(not_absolute(dot_git)))
}

/// The git directory of the repository to which `gitdir` says that the working tree
/// `tree` belongs, by whichever of the two records git keeps is there: for a linked
/// worktree the [`shared_dir`], by a `gitdir` file holding the path of the `.git` file
/// in that tree; else `gitdir` itself, by `core.worktree` in `config`, as an absorbed
/// submodule has it.  A back-pointer that exists is the answer, whether it names this
/// tree or another one.
///
/// `git worktree` records a tree by a path that no link is on. One there may have been put by a
/// program that may write no more than a folder on the way.
///
/// # Errors
/// A record that is there and cannot be read, or may not be; no claim, or one by a link.
fn repository(
    gitdir: PathBuf,
    tree: &Path,
    read: &mut impl FnMut(&LexicalPath) -> io::Result<String>,
) -> Result<PathBuf, Pointer> {
    let named = |path: &str| against(&gitdir, path).map(|path| fold_dots(&path));
    let mut found = |name| match read_at(read, &gitdir.join(name)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        text => text.map(Some).map_err(Pointer::Unreadable),
    };
    let (claimed, repository) = if let Some(back) = found("gitdir")? {
        // Trees are compared, not `.git` entries, which may be links to one another.
        let back = named(record(&back)).filter(|back| file_name(back) == Some(".git".as_ref()));
        let claimed = back.map(|back| parent_or_cwd(&back).to_path_buf());
        (claimed, shared_dir(&gitdir))
    } else {
        let config = found("config")?;
        let claimed = config.and_then(|config| named(&core_worktree(&config)?));
        (claimed, Some(gitdir.clone()))
    };
    let (Some(claimed), Some(repository)) = (claimed, repository) else {
        return Err(Pointer::Unclaimed(gitdir));
    };
    match route(&claimed, tree).as_ref().map(Trace::passed) {
        None => Err(Pointer::Unclaimed(gitdir)),
        Some([]) => Ok(repository),
        Some([link, ..]) => Err(Pointer::ByLink(gitdir, link.clone())),
    }
}

/// The git directory `X` whose `X/worktrees/NAME` the directory `linked` is, with no
/// link beneath `X`. `linked/commondir` names it too, but is written by whoever may
/// write `linked`. A folder that merely keeps working trees in `worktrees` is none.
fn shared_dir(linked: &Path) -> Option<PathBuf> {
    let worktrees = parent_or_cwd(linked);
    let shared = parent_or_cwd(worktrees);
    let holds = |name| reached(&shared.join(name), LeafMode::Follow).is_some();
    (file_name(worktrees) == Some("worktrees".as_ref())
        && is_dir(worktrees)
        && is_dir(linked)
        && ["HEAD", "objects", "refs"].into_iter().all(holds)
        && !holds(".git"))
    .then(|| shared.to_path_buf())
}

/// `path`, written relative to where the directory `dir` is (a git pointer or
/// back-pointer), whatever links lead to it, as the host reads a name there
/// ([`anchor_on`]); `None` where `path` is relative and `dir` is no directory a name
/// joins under.
fn against(dir: &Path, path: &str) -> Option<PathBuf> {
    let held = reached(dir, LeafMode::Follow);
    let held = (held.as_ref()).map_or(dir, |at| at.real().as_path());
    anchor_on(
        CwdPath::new(held.to_path_buf()).ok().as_ref(),
        site!(Silent::GitPointer, Path::new(path)),
    )
}

/// The walk of `named` where it leads to the place of `tree`, equating firmlink twins.
/// Object IDs can be reused even while a descriptor is held (e.g. after a
/// macOS unmount), so places are compared.
fn route(named: &Path, tree: &Path) -> Option<Trace> {
    let named = reached(named, LeafMode::Follow)?;
    let tree = reached(tree, LeafMode::Follow)?;
    let (at, tree) = (named.real(), tree.real());
    (at.contains(tree) && tree.contains(at)).then_some(named)
}

/// The walk of `path`, to an entry that exists.
fn reached(path: &Path, leaf: LeafMode) -> Option<Trace> {
    let located = walk(&LexicalPath::absolute(path)?, leaf).ok()?;
    located.trace().kind()?;
    Some(located.trace().clone())
}

/// Whether a directory is at `path`, and no link to one.
fn is_dir(path: &Path) -> bool {
    reached(path, LeafMode::NoFollow).is_some_and(|at| at.kind() == Some(Kind::Dir))
}

/// Reads `worktree` in `[core]`, ignoring comments. A missing or unreadable
/// value does not claim the working tree.
fn core_worktree(text: &str) -> Option<String> {
    let (mut in_core, mut tree) = (false, None);
    for mut line in text.lines() {
        // A key may follow the heading on its line.
        if let Some((name, rest)) =
            (line.trim_start().strip_prefix('[')).and_then(|heading| heading.split_once(']'))
        {
            in_core = name.eq_ignore_ascii_case("core");
            line = rest;
        }
        if in_core
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("worktree")
        {
            tree = config_value(value);
        }
    }
    tree
}

/// A value of git's config, unquoted: a comment begins, and a blank at the end
/// is dropped, only outside quotes. Git's blanks are ASCII.
fn config_value(written: &str) -> Option<String> {
    let blank = |c| matches!(c, ' ' | '\t' | '\r');
    let (mut value, mut end, mut quoted) = (String::new(), 0, false);
    let mut chars = written.trim_start_matches(blank).chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '#' | ';' if !quoted => break,
            '\\' => value.push(match chars.next()? {
                'n' => '\n',
                't' => '\t',
                'b' => '\u{8}',
                c @ ('"' | '\\') => c,
                _ => return None,
            }),
            c => value.push(c),
        }
        if quoted || !blank(c) {
            end = value.len();
        }
    }
    value.truncate(end);
    (!quoted).then_some(value)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    /// A `worktree` key belongs to `[core]`: another section's, or a comment,
    /// claims no tree.
    #[test]
    fn core_worktree_reads_the_key_from_its_own_section() {
        for (text, tree) in [
            (
                "[core]\n\tbare = false\n\tworktree = ../../sub\n",
                Some("../../sub"),
            ),
            ("[core]\n[submodule \"s\"]\n\tworktree = /elsewhere\n", None),
            ("[core]\n\t# worktree = /a\n\t; worktree = /b\n", None),
            ("[core] ; c\n\tworktree = ../a b  # c\n", Some("../a b")),
            ("[core]\n\tworktree = \"../t#1 \" ; c\n", Some("../t#1 ")),
            ("[core]\n\tworktree = \"a\\\\b\\\"c\"\n", Some("a\\b\"c")),
            ("[core]\n\tworktree = \"open\n", None),
            ("[core]\n\tworktree = a\n\tworktree = b\\tc\n", Some("b\tc")),
            ("[core]\n\tworktree = a\u{a0}\n", Some("a\u{a0}")),
            ("[core]\n\tworktree = a\n[core] worktree = b\n", Some("b")),
        ] {
            assert_eq!(core_worktree(text).as_deref(), tree, "{text}");
        }
    }

    #[test]
    fn a_pointer_that_cannot_be_read_or_names_no_gitdir_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(".git"), "").unwrap();
        let why = |read: fn(&LexicalPath) -> io::Result<String>| {
            let refused = discover_git_dir(tmp.path(), read).err();
            refused.expect("a bad pointer must be refused").why
        };
        let denied = why(|_| Err(io::ErrorKind::PermissionDenied.into()));
        assert!(matches!(denied, Pointer::Unreadable(_)));
        let nameless = why(|_| Ok("not a pointer\n".into()));
        assert!(matches!(nameless, Pointer::NoGitdirLine));
    }

    #[test]
    fn a_target_that_claims_nothing_is_unclaimed_and_named() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(".git"), "gitdir: elsewhere\n").unwrap();
        let read = |p: &LexicalPath| std::fs::read_to_string(p.as_path());
        let Err(BadPointer {
            why: Pointer::Unclaimed(target),
            ..
        }) = discover_git_dir(tmp.path(), read)
        else {
            panic!("a target with no back-pointer must be unclaimed");
        };
        let held = crate::test_helper::real(tmp.path());
        assert_eq!(target, held.as_path().join("elsewhere"));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_counts_only_where_its_target_claims_the_tree() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let at = |p: &str| tmp.path().join(p);
        let other = "main/.git/worktrees/other";
        let repository = ["main/.git/HEAD", "main/.git/objects", "main/.git/refs"];
        let dirs = ["repo/.git", "plain", "own/store", other, "other"];
        for dir in dirs.into_iter().chain(repository) {
            std::fs::create_dir_all(at(dir)).unwrap();
        }
        let pointer = format!("gitdir: {}\n", at(other).display());
        std::fs::write(at("other/.git"), pointer).unwrap();
        let back = format!("{}\n", at("other/.git").display());
        std::fs::write(at(other).join("gitdir"), back).unwrap();
        let read = |p: &LexicalPath| std::fs::read_to_string(p.as_path());
        let found = |to: &str| {
            let tree = tempfile::tempdir_in(tmp.path()).unwrap().keep();
            symlink(at(to), tree.join(".git")).unwrap();
            discover_git_dir(&tree, read).map_err(|bad| bad.why)
        };
        for to in ["repo/.git", "plain", "other/.git"] {
            assert!(matches!(found(to), Err(Pointer::Unclaimed(_))), "{to}");
        }

        std::fs::write(at("own/store/config"), "[core]\n\tworktree = ../tree\n").unwrap();
        std::fs::create_dir(at("own/tree")).unwrap();
        symlink("../store", at("own/tree/.git")).unwrap();
        let Ok(Some(dir)) = discover_git_dir(&at("own/tree"), read) else {
            panic!("a link whose target claims the tree stands");
        };
        assert!(route(&dir, &at("own/store")).is_some());

        // By `..` out of a link, the pointer names one directory and a grant's spelling another.
        std::fs::create_dir_all(at("own/deep/er")).unwrap();
        symlink(at("own/deep/er"), at("link")).unwrap();
        std::fs::create_dir(at("out")).unwrap();
        std::fs::write(at("out/.git"), "gitdir: ../link/../../store\n").unwrap();
        let config = format!("[core]\n\tworktree = {}\n", at("out").display());
        std::fs::write(at("own/store/config"), config).unwrap();
        let refused = discover_git_dir(&at("out"), read).map_err(|bad| bad.why);
        assert!(matches!(refused, Err(Pointer::Unclaimed(_))));
    }

    #[cfg(unix)]
    #[test]
    fn instructions_above_need_the_users_own_git_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let below = tmp.path().join("below");
        std::fs::create_dir_all(&below).unwrap();
        std::fs::create_dir(tmp.path().join(".git")).unwrap();
        let user = rustix::process::geteuid().as_raw();
        assert_eq!(chain_of(&below, user), [tmp.path(), below.as_path()]);
        assert_eq!(chain_of(&below, user.wrapping_add(1)), [below.as_path()]);
    }

    #[test]
    fn common_dir_reads_the_named_directory_against_the_git_dir() {
        let root = std::env::temp_dir();
        let git_dir = root.join("r").join(".git").join("worktrees").join("w");
        let repo = git_dir.join("../..");
        let common = root.join("common");
        let abs = format!("{}\n", common.display());
        for (commondir, expect) in [
            (Some("../..\n"), &repo),
            (Some(abs.as_str()), &common),
            (Some("\n"), &git_dir),
            (None, &git_dir),
        ] {
            let read = |_: &LexicalPath| -> io::Result<String> {
                commondir
                    .map(str::to_string)
                    .ok_or_else(|| io::ErrorKind::NotFound.into())
            };
            assert_eq!(common_dir(&git_dir, read), *expect, "{commondir:?}");
        }
    }
}
