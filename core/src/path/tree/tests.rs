//! Tree walking, ignore rules, and grant filtering.

use super::*;
use crate::authority::grant::value::{Grant, Side, listed};
use crate::authority::policy::{Baseline, GrantStack};
use crate::path::shown;
use crate::process::{CancelCause, SessionScope};
use crate::test_helper::{absolute, layer, stack};
use std::path::PathBuf;

/// A tempdir and its real path, which is what the walk names.
pub(super) fn tmp() -> (crate::own::TestDir, PathBuf) {
    let dir = crate::own::OwnDir::for_test("tree").unwrap();
    let real = crate::test_helper::real(dir.path());
    let root = real.as_path().to_path_buf();
    (dir, root)
}

/// Files and directories laid under `root`: a directory where the name ends
/// in `/`, else a file holding the text.
pub(super) fn lay(root: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let at = root.join(name);
        if name.ends_with('/') {
            std::fs::create_dir_all(&at).unwrap();
        } else {
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(&at, text).unwrap();
        }
    }
}

fn link(target: &Path, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(target, at).unwrap();
}

pub(super) fn lexical(path: &Path) -> LexicalPath {
    LexicalPath::absolute(path).expect("a test path is absolute")
}

pub(super) fn open() -> ReadRegion {
    GrantStack::root().read_region(&Baseline::default())
}

/// A grant that reads under `allow` but for `deny`.
fn reading(allow: &Path, deny: &[&Path]) -> ReadRegion {
    let grant = Grant {
        allow: Side {
            read: listed([absolute(allow)]),
            ..Side::default()
        },
        deny: Side {
            read: listed(deny.iter().map(absolute)),
            ..Side::default()
        },
    };
    stack([layer(grant)]).read_region(&Baseline::default())
}

pub(super) fn scope() -> Scope {
    Scope::clone(&SessionScope::default())
}

fn run<F: Filter>(walk: Walk<F>, region: ReadRegion) -> Vec<WalkEntry> {
    let entries = walk.entries(region, scope());
    entries
        .map(|entry| entry.expect("no scope is cancelled"))
        .collect()
}

/// The keys of `entries`, root excluded, in walk order.
fn named(entries: &[WalkEntry]) -> Vec<String> {
    (entries.iter().filter(|entry| entry.depth() > 0))
        .map(|entry| entry.key().expect("a fixture name is UTF-8"))
        .collect()
}

/// What `walk` yields beneath its root under no grant, sorted.
fn seen(walk: Walk) -> Vec<String> {
    let mut names = named(&run(walk, open()));
    names.sort();
    names
}

/// What the ignore rules leave of `root`, under no grant, sorted.
fn kept(root: &Path) -> Vec<String> {
    seen(Walk::respecting_ignores(&lexical(root)))
}

/// `root` entered, as `entries` judges it.
fn judged(entries: &Entries, root: &Path) -> Dir<Reading> {
    let dir = entries.region.judge(walk_dir(&lexical(root)).unwrap());
    dir.unwrap_or_else(|_| panic!("the root is readable"))
}

/// What `walk` finds while `closed`, a directory, refuses entry; `None` for
/// root, which enters every directory.
#[cfg(unix)]
fn run_closed<F: Filter>(walk: Walk<F>, closed: &Path) -> Option<Vec<WalkEntry>> {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        eprintln!("skip: root enters every directory");
        return None;
    }
    std::fs::set_permissions(closed, PermissionsExt::from_mode(0o000)).unwrap();
    let entries = run(walk, open());
    std::fs::set_permissions(closed, PermissionsExt::from_mode(0o700)).unwrap();
    Some(entries)
}

fn found<'a>(entries: &'a [WalkEntry], name: &str) -> &'a EntryStatus {
    let entry = entries
        .iter()
        .find(|entry| entry.key().as_deref() == Some(name));
    &entry
        .unwrap_or_else(|| panic!("{name} was not yielded"))
        .found
}

#[test]
fn entries_come_root_first_then_depth_first_in_name_order() {
    let (_tmp, root) = tmp();
    lay(&root, &[("b/z", ""), ("b/y", ""), ("a", "")]);
    let entries = run(Walk::all(&lexical(&root)), open());
    assert_eq!(
        entries.iter().map(WalkEntry::depth).collect::<Vec<_>>(),
        [0, 1, 1, 2, 2]
    );
    let mut names = vec![String::new()];
    names.extend(named(&entries));
    assert_eq!(names, ["", "a", "b", "b/y", "b/z"]);
    assert!(entries[1].is_file() && !entries[2].is_file());
}

#[test]
fn a_dangling_root_link_is_the_only_entry_and_a_link() {
    let (_tmp, root) = tmp();
    let at = root.join("dangling");
    for target in [root.join("nowhere"), root.join("gone").join("x")] {
        link(&target, &at);
        for walk in [
            Walk::all(&lexical(&at)),
            Walk::all(&lexical(&at)).follow_links(),
        ] {
            let entries = run(walk, open());
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].shown, lexical(&at));
            assert!(matches!(
                &entries[0].found,
                EntryStatus::Seen(stat) if stat.kind == Kind::Symlink
            ));
        }
        #[cfg(unix)]
        std::fs::remove_file(&at).unwrap();
        #[cfg(windows)]
        std::fs::remove_dir(&at).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn a_looping_root_link_is_an_entry_and_nothing_is_reached_through_it() {
    let (_tmp, root) = tmp();
    let at = root.join("cycle");
    link(&at, &at);
    for follows in [false, true] {
        let walk = |root: &Path| {
            let walk = Walk::all(&lexical(root));
            run(if follows { walk.follow_links() } else { walk }, open())
        };
        let entries = walk(&at);
        assert!(matches!(
            &entries[..],
            [WalkEntry { found: EntryStatus::Seen(stat), .. }] if stat.kind == Kind::Symlink
        ));
        assert!(walk(&at.join("x"))[0].found.unread().is_some());
    }
}

#[cfg(unix)]
#[test]
fn a_root_link_through_a_file_is_an_entry_and_a_link() {
    let (_tmp, root) = tmp();
    std::fs::write(root.join("file"), "").unwrap();
    let at = root.join("s");
    link(&root.join("file").join("sub"), &at);
    let entries = run(Walk::all(&lexical(&at)), open());
    assert!(matches!(
        &entries[..],
        [WalkEntry { found: EntryStatus::Seen(stat), .. }] if stat.kind == Kind::Symlink
    ));
}

#[test]
fn a_directory_the_region_refuses_is_not_entered() {
    let (_tmp, root) = tmp();
    lay(&root, &[("open/a", ""), ("secret/b", "")]);
    link(&root.join("secret"), &root.join("open/via"));
    let secret = root.join("secret");
    let walk = Walk::all(&lexical(&root)).follow_links();
    let entries = run(walk, reading(&root, &[&secret]));
    let mut names = named(&entries);
    names.sort();
    assert_eq!(names, ["open", "open/a", "open/via"]);
    assert!(
        matches!(found(&entries, "open/via"), EntryStatus::Seen(stat) if stat.kind == Kind::Symlink)
    );
}

/// Links to a folder, a file, nothing and past a folder ral cannot enter, all
/// withheld, look alike.
#[cfg(unix)]
#[test]
fn a_glob_tells_nothing_of_a_link_target_that_the_grant_withholds() {
    use std::os::unix::fs::PermissionsExt;
    let (_tmp, root) = tmp();
    lay(
        &root,
        &[
            ("open/", ""),
            ("secret/d/x", ""),
            ("secret/f", ""),
            ("secret/shut/", ""),
        ],
    );
    let secret = root.join("secret");
    let shut = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(secret.join("shut"), mode).unwrap();
    };
    shut(0);
    for (name, target) in [("d", "d"), ("f", "f"), ("gone", "gone"), ("shut", "shut/x")] {
        link(&secret.join(target), &root.join("open").join(name));
    }
    let hits = |pattern: &str| {
        let glob = Glob::parse(pattern).unwrap();
        let walk = glob.walk(&lexical(&root.join("open")));
        let entries = run(walk, reading(&root, &[&secret]));
        assert!(
            entries.iter().all(|e| e.found.unread().is_none()),
            "{pattern}"
        );
        named(&entries)
    };
    let seen = ["*", "*/", "*/*", "*/**"].map(hits);
    // The literal head is a path, refused as any is.
    for name in ["d", "f", "gone", "shut"] {
        let glob = Glob::parse("x/*").unwrap();
        let entries = run(
            glob.walk(&lexical(&root.join("open").join(name))),
            reading(&root, &[&secret]),
        );
        assert!(
            matches!(&entries[..], [WalkEntry { found: EntryStatus::Unseen(e), .. }]
                if e.kind() == io::ErrorKind::PermissionDenied),
            "{name}: {entries:?}"
        );
    }
    shut(0o700);
    assert_eq!(
        seen,
        [vec!["d", "f", "gone", "shut"], vec![], vec![], vec![]]
    );
}

#[test]
fn a_link_followed_elsewhere_splices_dotdot_from_where_it_landed() {
    let (_tmp, root) = tmp();
    lay(
        &root,
        &[("a/b/", ""), ("a/c/t.txt", ""), ("c/wrong.txt", "")],
    );
    link(&root.join("a/b"), &root.join("link"));
    link(Path::new("../c"), &root.join("a/b/next"));
    let names = seen(Walk::all(&lexical(&root)).follow_links());
    assert!(names.contains(&"link/next/t.txt".to_string()), "{names:?}");
    assert!(names.contains(&"a/b/next/t.txt".to_string()), "{names:?}");
    assert!(
        !names.iter().any(|name| name.starts_with("link/next/wrong")),
        "{names:?}"
    );
}

#[test]
fn following_links_stops_at_a_directory_already_on_the_way_down() {
    let (_tmp, root) = tmp();
    lay(&root, &[("d/f", ""), ("other/o.txt", "")]);
    link(&root, &root.join("d/up"));
    link(&root.join("other"), &root.join("d/onward"));
    let entries = run(Walk::all(&lexical(&root)).follow_links(), open());
    assert!(matches!(
        found(&entries, "d/up"),
        EntryStatus::Unentered {
            why: Unentered::Pruned,
            ..
        }
    ));
    let names = named(&entries);
    assert!(names.contains(&"d/onward/o.txt".to_string()), "{names:?}");
    assert!(
        !names.iter().any(|name| name.starts_with("d/up/")),
        "{names:?}"
    );
}

/// `/dev` is a mount of its own on every Unix this runs on.
#[cfg(unix)]
#[test]
fn staying_on_one_file_system_stops_at_a_mount() {
    let slash = lexical(Path::new("/"));
    let walk = Walk::all(&slash)
        .same_file_system()
        .filter(|name: &EntryName| name.as_os_str() == "dev");
    let entries = run(walk, open());
    assert!(matches!(
        found(&entries, "dev"),
        EntryStatus::Unentered {
            why: Unentered::Pruned,
            ..
        }
    ));
    assert_eq!(entries.len(), 2);
}

#[test]
fn the_depth_limit_prunes_what_it_does_not_enter() {
    let (_tmp, root) = tmp();
    lay(&root, &[("a/b/c.txt", "")]);
    let entries = run(Walk::all(&lexical(&root)).max_depth(Some(2)), open());
    assert_eq!(named(&entries), ["a", "a/b"]);
    assert!(matches!(found(&entries, "a"), EntryStatus::Seen(_)));
    assert!(matches!(
        found(&entries, "a/b"),
        EntryStatus::Unentered {
            why: Unentered::Pruned,
            ..
        }
    ));
}

#[test]
fn a_root_that_is_a_link_is_entered_through_it_and_a_file_is_the_only_entry() {
    let (_tmp, root) = tmp();
    lay(&root, &[("real/a", "")]);
    let file = Walk::respecting_ignores(&lexical(&root.join("real/a")));
    let entries = run(file, open());
    assert!(entries.len() == 1 && entries[0].is_file());

    let at = root.join("link");
    link(&root.join("real"), &at);
    let entries = run(Walk::respecting_ignores(&lexical(&at)), open());
    assert_eq!(named(&entries), ["a"]);
    assert_eq!(entries[0].shown, lexical(&at));
    assert_eq!(entries[1].shown, lexical(&at.join("a")));
}

/// A root asked for by name is searched, though hidden or ignored.
#[test]
fn a_root_is_searched_whatever_the_rules_say_of_it() {
    let (_tmp, root) = tmp();
    let repo = [
        (".hidden/x", ""),
        ("repo/.git/", ""),
        ("repo/.gitignore", "build/"),
        ("repo/build/out", ""),
    ];
    lay(&root, &repo);
    for (at, left) in [
        (".hidden", &["x"][..]),
        ("repo/build", &["out"]),
        ("repo", &[]),
    ] {
        assert_eq!(kept(&root.join(at)), left, "{at}");
    }
}

/// What the region refuses to read is not applied: a repository's
/// `.gitignore`, the `.git` that makes it one, an ancestor's `.ignore`.
#[test]
fn a_denied_rule_is_not_applied_and_the_walk_proceeds() {
    for (rules, denied) in [
        (
            [("work/.git/", ""), ("work/.gitignore", "skip")],
            "work/.gitignore",
        ),
        (
            [
                ("work/.git", "gitdir: /nowhere"),
                ("work/.gitignore", "skip"),
            ],
            "work/.git",
        ),
        ([(".ignore", "skip"), ("work/", "")], ".ignore"),
    ] {
        let (_tmp, root) = tmp();
        let work = root.join("work");
        lay(&root, &rules);
        lay(&work, &[("skip", ""), ("keep", "")]);
        assert_eq!(kept(&work), ["keep"], "{denied}");
        let walk = Walk::respecting_ignores(&lexical(&work));
        let entries = run(walk, reading(&root, &[&root.join(denied)]));
        assert_eq!(named(&entries), ["keep", "skip"], "{denied}");
    }
}

/// A repository's `info/exclude` is found through a `.git` pointer, and a
/// linked worktree's through its `commondir` besides.
#[test]
fn info_exclude_applies_through_a_dot_git_pointer_file() {
    for (git, commondir) in [("gitdir", None), ("main/.git/worktrees/w", Some("../.."))] {
        let (_tmp, root) = tmp();
        let git = root.join(git);
        let common = git.join(commondir.unwrap_or(""));
        lay(&git, &[("commondir", commondir.unwrap_or("."))]);
        lay(&common, &[("info/exclude", "skip\n")]);
        let pointer = format!("gitdir: {}\n", shown(&git));
        let work = [
            ("work/.git", &*pointer),
            ("work/skip", ""),
            ("work/keep", ""),
        ];
        lay(&root, &work);
        assert_eq!(kept(&root.join("work")), ["keep"], "{commondir:?}");
    }
}

/// The `..` of a pointer leaves the folder that a link before it leads to.
#[cfg(unix)]
#[test]
fn info_exclude_is_found_past_a_link_as_git_finds_it() {
    let (_tmp, root) = tmp();
    lay(
        &root,
        &[("far/deep/", ""), ("far/git /info/exclude", "skip\n")],
    );
    link(Path::new("far/deep"), &root.join("link"));
    let pointer = "gitdir: ../link/../git \n";
    let work = [("work/.git", pointer), ("work/skip", ""), ("work/keep", "")];
    lay(&root, &work);
    assert_eq!(kept(&root.join("work")), ["keep"]);
}

/// A rule file is read as `ignore` reads it: through a link, and as far as
/// its first line that is not UTF-8.
#[test]
fn a_rule_file_is_read_through_a_link_up_to_a_line_not_utf8() {
    let (_tmp, root) = tmp();
    lay(&root, &[("sub/skip", ""), ("sub/keep", "")]);
    std::fs::write(root.join("rules"), b"skip\n\xff\xfe\nkeep\n").unwrap();
    link(Path::new("../rules"), &root.join("sub/.ignore"));
    assert_eq!(kept(&root.join("sub")), ["keep"]);
}

/// Each tree under a rule of precedence or of reach: `.ignore` crosses
/// repositories, `.gitignore` applies within the nearest one, the deepest file
/// of a class decides, and `.ignore` beats `.gitignore`.
#[test]
fn the_ignore_rules_apply_by_reach_and_precedence() {
    const REPO: (&str, &str) = (".git/", "");
    for (rule, files, left) in [
        (
            "a .gitignore outside a repository is a file like any",
            &[(".gitignore", "*.log"), ("a.log", "")][..],
            &["a.log"][..],
        ),
        (
            "a .gitignore applies in a repository, past its byte-order mark",
            &[
                REPO,
                (".gitignore", "\u{feff}skip\r\n"),
                ("skip", ""),
                ("keep", ""),
            ],
            &["keep"],
        ),
        (
            ".ignore beats .gitignore in one directory",
            &[REPO, (".ignore", "!f"), (".gitignore", "f"), ("f", "")],
            &["f"],
        ),
        (
            "an ancestor's .ignore beats a deeper .gitignore",
            &[
                REPO,
                (".ignore", "secret"),
                ("sub/.gitignore", "!secret"),
                ("sub/secret", ""),
                ("sub/open", ""),
            ],
            &["sub", "sub/open"],
        ),
        (
            "a deeper file beats an ancestor's of its class",
            &[
                REPO,
                (".gitignore", "*.log"),
                ("sub/.gitignore", "!keep.log"),
                ("a.log", ""),
                ("sub/keep.log", ""),
                ("sub/b.log", ""),
            ],
            &["sub", "sub/keep.log"],
        ),
        (
            "a .gitignore stops at a nested repository, an .ignore does not",
            &[
                REPO,
                (".gitignore", "secret"),
                (".ignore", "hush"),
                ("nested/.git/", ""),
                ("nested/secret", ""),
                ("nested/hush", ""),
                ("secret", ""),
            ],
            &["nested", "nested/secret"],
        ),
        (
            "a whitelist admits a dotfile the hidden rule would skip",
            &[
                REPO,
                (".gitignore", "!.seen"),
                (".seen", ""),
                (".other", ""),
            ],
            &[".seen"],
        ),
    ] {
        let (_tmp, root) = tmp();
        lay(&root, files);
        assert_eq!(kept(&root), left, "{rule}");
    }
}

/// A device, a pipe or a file larger than memory, offered as a tree's rules, is
/// not read.
#[cfg(unix)]
#[test]
fn what_is_read_unasked_is_a_regular_file_of_some_size() {
    let (_tmp, root) = tmp();
    lay(&root, &[(".ignore", "x"), ("huge", "")]);
    let huge = std::fs::File::options().write(true).open(root.join("huge"));
    huge.unwrap().set_len(1 << 40).unwrap();
    let read = |path: &Path| read_text(&open(), &lexical(path)).map_err(|e| e.to_string());
    assert_eq!(read(&root.join(".ignore")).unwrap(), "x");
    for (refused, says) in [
        (Path::new("/dev/null"), "not a regular file"),
        (&root.join("huge"), "larger than 64 MiB"),
    ] {
        let why = read(refused).unwrap_err();
        assert!(why.contains(says), "{why}");
    }
}

/// The work tree keeps what the ignore rules leave, hidden or not, and no
/// `.git`, which no whitelist reopens.
#[cfg(windows)]
#[test]
fn an_entry_with_the_hidden_attribute_is_hidden() {
    let (_tmp, root) = tmp();
    lay(&root, &[("shy.txt", ""), ("plain.txt", "")]);
    let status = std::process::Command::new("attrib")
        .arg("+h")
        .arg(root.join("shy.txt"))
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(kept(&root), ["plain.txt"]);
}

/// A filter that would yield neither is still told of the directory the walk
/// could not enter and of the entry it could not see.
#[cfg(unix)]
#[test]
fn what_the_walk_could_not_read_is_yielded_whatever_the_filter_yields() {
    let (_tmp, root) = tmp();
    lay(&root, &[("closed/x", ""), ("open/x", "")]);
    let glob = Glob::parse("**/x").unwrap();
    let Some(entries) = run_closed(glob.walk(&lexical(&root)), &root.join("closed")) else {
        return;
    };
    assert_eq!(named(&entries), ["closed", "open/x"]);
    assert!(matches!(
        found(&entries, "closed"),
        EntryStatus::Unentered { why: Unentered::Refused(e), .. }
            if e.kind() == io::ErrorKind::PermissionDenied
    ));

    // A listed entry whose stat fails, which no mode on Linux arranges.
    let mut entries = glob.walk(&lexical(&root)).entries(open(), scope());
    assert!(matches!(entries.next(), Some(Ok(top)) if top.found.unread().is_none()));
    let unseen = (
        EntryName::parse(OsStr::new("y")).unwrap(),
        Err(io::ErrorKind::PermissionDenied.into()),
    );
    let entry = entries.step(unseen).unwrap();
    assert!(matches!(
        entry.map(|entry| entry.found),
        Some(EntryStatus::Unseen(e)) if e.kind() == io::ErrorKind::PermissionDenied
    ));
}

#[cfg(target_os = "macos")]
#[test]
fn a_root_the_walk_cannot_enter_is_unentered_with_the_walks_error() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        eprintln!("skip: root enters every directory");
        return;
    }
    let (_tmp, root) = tmp();
    lay(&root, &[("closed/inside", "")]);
    let closed = root.join("closed");
    for mode in [0o000, 0o400] {
        std::fs::set_permissions(&closed, PermissionsExt::from_mode(mode)).unwrap();
        let entries = run(Walk::all(&lexical(&closed)), open());
        std::fs::set_permissions(&closed, PermissionsExt::from_mode(0o700)).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].depth(), 0);
        assert!(matches!(
            &entries[0].found,
            EntryStatus::Unentered { stat: Stat { kind: Kind::Dir, .. }, why: Unentered::Refused(e) }
                if e.kind() == io::ErrorKind::PermissionDenied
        ));
    }
}

#[cfg(unix)]
#[test]
fn a_root_beneath_an_unenterable_directory_is_unseen() {
    let (_tmp, root) = tmp();
    lay(&root, &[("closed/inner/f", "")]);
    let closed = root.join("closed");
    let inner = Walk::all(&lexical(&closed.join("inner")));
    let Some(entries) = run_closed(inner, &closed) else {
        return;
    };
    assert_eq!(entries.len(), 1);
    assert!(matches!(
        &entries[0].found,
        EntryStatus::Unseen(e) if e.kind() == io::ErrorKind::PermissionDenied
    ));
}

#[test]
fn an_entry_removed_between_the_listing_and_its_stat_is_unseen() {
    let (_tmp, root) = tmp();
    lay(&root, &[("gone", ""), ("here", "")]);
    let entries = Walk::all(&lexical(&root)).entries(open(), scope());
    let dir = judged(&entries, &root);
    let listing = dir.read_dir().unwrap();
    std::fs::remove_file(root.join("gone")).unwrap();
    let (items, _) = entries.admit(listing).unwrap();
    let kinds: Vec<_> = (items.iter())
        .map(|(_, stat)| stat.as_ref().map_err(io::Error::kind).map(|_| ()))
        .collect();
    assert_eq!(kinds, [Err(io::ErrorKind::NotFound), Ok(())]);
}

#[test]
fn a_listing_states_the_live_length_before_its_writer_closes() {
    use std::io::Write;

    let (_tmp, root) = tmp();
    lay(&root, &[("record.jsonl", "")]);
    let mut writer = std::fs::OpenOptions::new()
        .append(true)
        .open(root.join("record.jsonl"))
        .unwrap();
    let entries = Walk::all(&lexical(&root)).entries(open(), scope());
    let dir = judged(&entries, &root);
    let listing = dir.read_dir().unwrap();
    writer.write_all(b"appended").unwrap();
    writer.flush().unwrap();

    let (items, _) = entries.admit(listing).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].1.as_ref().unwrap().stat.len, 8);
    assert_eq!(writer.metadata().unwrap().len(), 8);
}

#[test]
fn a_cancelled_scope_stops_the_walk_at_the_next_entry() {
    let (_tmp, root) = tmp();
    lay(&root, &[("a", ""), ("b", "")]);
    let node = SessionScope::default().child();
    let mut entries = Walk::all(&lexical(&root)).entries(open(), Scope::clone(&node));
    assert!(entries.next().expect("the root").is_ok());
    node.cancel(CancelCause::Interrupted);
    assert_eq!(
        entries.next().expect("the stop").unwrap_err(),
        Cancellation {
            cause: CancelCause::Interrupted,
            owner: node.id(),
        }
    );
    assert!(entries.next().is_none());
}

#[test]
fn a_cancelled_scope_stops_a_listing_between_its_entries() {
    let (_tmp, root) = tmp();
    lay(&root, &[("a", ""), ("b", "")]);
    let node = SessionScope::default().child();
    let entries = Walk::all(&lexical(&root)).entries(open(), Scope::clone(&node));
    let dir = judged(&entries, &root);
    let listing = dir.read_dir().unwrap();
    node.cancel(CancelCause::Interrupted);
    let Err(cancellation) = entries.admit(listing) else {
        panic!("a cancelled listing must stop");
    };
    assert_eq!(cancellation.cause, CancelCause::Interrupted);
    assert_eq!(cancellation.owner, node.id());
}

/// A link that leads to nothing is an entry like any, followed or not.
#[test]
fn a_dangling_link_is_an_entry_of_kind_symlink() {
    let (_tmp, root) = tmp();
    link(&root.join("nowhere"), &root.join("dangling"));
    let all = || Walk::all(&lexical(&root));
    for walk in [all(), all().follow_links()] {
        let entries = run(walk, open());
        let found = found(&entries, "dangling");
        assert!(matches!(found, EntryStatus::Seen(stat) if stat.kind == Kind::Symlink));
    }
}

/// A link the walk fails to follow for a reason other than what it leads to
/// — here a target name longer than any directory holds — is reported as not
/// entered, never taken for a link to a file and its subtree dropped.
#[cfg(unix)]
#[test]
fn a_link_the_walk_could_not_follow_is_reported() {
    let (_tmp, root) = tmp();
    link(Path::new(&"n".repeat(300)), &root.join("long"));
    let entries = run(Walk::all(&lexical(&root)).follow_links(), open());
    assert!(matches!(
        found(&entries, "long"),
        EntryStatus::Unentered { stat, why: Unentered::Refused(_) } if stat.kind == Kind::Symlink
    ));
}

/// A target that cannot be examined fails a glob only where the pattern must
/// know what the link names.
#[cfg(unix)]
#[test]
fn a_glob_examines_a_link_target_only_where_the_pattern_needs_it() {
    let (_tmp, root) = tmp();
    link(Path::new(&"n".repeat(300)), &root.join("long"));
    for (pattern, at, key, listed) in [
        ("*", "", "long", true),
        ("**", "", "long", true),
        ("**/*", "", "long", true),
        ("long", "long", "", true),
        ("*/", "", "long", false),
        ("*/x", "", "long", false),
        ("*/**", "", "long", false),
        ("long/", "long", "", false),
        ("long/*", "long", "", false),
    ] {
        let glob = Glob::parse(pattern).unwrap();
        let entries = run(glob.walk(&lexical(&root.join(at))), open());
        let found = found(&entries, key);
        assert_eq!(found.unread().is_none(), listed, "{pattern}");
        if listed {
            assert!(matches!(found, EntryStatus::Seen(stat) if stat.kind == Kind::Symlink));
        }
    }
}

#[test]
fn bytes_sums_files_recursively() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("sub")).unwrap();
    std::fs::write(root.join("a"), b"12345").unwrap();
    std::fs::write(root.join("sub/b"), b"123").unwrap();
    assert_eq!(bytes(root), 8);
    assert_eq!(bytes(&root.join("missing")), 0);
}
