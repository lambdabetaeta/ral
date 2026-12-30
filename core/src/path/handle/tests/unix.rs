use super::super::super::error::{LOOP_MESSAGE, dangling, directory_refused, is_loop, loop_trace};
use super::super::super::names::EntryName;
use super::super::super::trace::{Kind, ObjectId, Step, Trace};
use super::super::resolve::{
    LeafMode, Links, MAX_HOPS, Mode, OnMissing, Vetted, finish, walk, walk_dir, walk_dir_made,
    walk_lenient, walk_with,
};
use super::super::unix::{claim_then_replace, mode_for_another_group};
use super::super::{Access, Dir, Leaf, Located, Streaming, Visibility, Writing, host};
use super::{remove_tree, writable, writing};
use crate::data::datum::Datum;
use crate::environ::EnvVars;
use crate::own::{OwnDir, TestDir};
use crate::path::{CwdPath, LexicalPath, Resolver};
use LeafMode::{Follow, NoFollow};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

pub(super) fn spelled(path: &Path) -> LexicalPath {
    let cwd = CwdPath::new(PathBuf::from("/")).expect("/ is a working directory");
    Resolver::at(&EnvVars::new(), &cwd).anchor(path)
}

/// `path` walked, and the directory `path` entered, as these tests hold
/// them: retagged as judged for writing, since the tests judge nothing.
pub(super) fn located_with(path: &Path, mode: LeafMode) -> io::Result<Located<Writing>> {
    walk(&spelled(path), mode).map(writing)
}

fn entered(path: &Path) -> io::Result<Dir<Writing>> {
    walk_dir(&spelled(path)).map(writable)
}

/// The identity of the object at `path`, which is a directory or a file.
pub(super) fn id(path: &Path) -> ObjectId {
    ObjectId::of(&File::open(path).expect("the object is there")).expect("it has an identity")
}

fn dir_id<A: super::super::Authority>(dir: &Dir<A>) -> ObjectId {
    ObjectId::of(&dir.node.directory.file).expect("it has an identity")
}

pub(super) fn root_user() -> bool {
    rustix::process::geteuid().is_root()
}

pub(super) fn name(raw: &str) -> EntryName {
    EntryName::parse(OsStr::new(raw)).expect("a name")
}

/// A private temp directory at its real path.
pub(super) struct Laid {
    _tmp: TestDir,
    dir: PathBuf,
}

/// A temp directory holding `entries`, their parents made: `d/` is a
/// directory, `l -> t` a link and `f=text` a file.
pub(super) fn laid(entries: &[&str]) -> Laid {
    let tmp = OwnDir::for_test("laid").unwrap();
    let dir = std::fs::canonicalize(tmp.path()).unwrap();
    let place = |rel: &str| {
        let at = dir.join(rel);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        at
    };
    for entry in entries {
        if let Some((link, target)) = entry.split_once(" -> ") {
            symlink(target, place(link)).unwrap();
        } else if let Some((file, text)) = entry.split_once('=') {
            std::fs::write(place(file), text).unwrap();
        } else {
            std::fs::create_dir_all(dir.join(entry)).unwrap();
        }
    }
    Laid { _tmp: tmp, dir }
}

impl std::ops::Deref for Laid {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.dir
    }
}

impl Laid {
    pub(super) fn entered(&self, rel: &str) -> Dir<Writing> {
        entered(&self.join(rel)).unwrap()
    }

    fn located(&self, rel: &str) -> Located<Writing> {
        located_with(&self.join(rel), Follow).unwrap()
    }

    fn named(&self, rel: &str) -> Located<Writing> {
        located_with(&self.join(rel), NoFollow).unwrap()
    }

    fn lenient(&self, rel: &str, mode: LeafMode) -> Trace {
        walk_lenient(&spelled(&self.join(rel)), mode).unwrap()
    }

    pub(super) fn rename(&self, from: &str, to: &str) {
        std::fs::rename(self.join(from), self.join(to)).unwrap();
    }

    fn text(&self, rel: &str) -> String {
        std::fs::read_to_string(self.join(rel)).unwrap()
    }

    fn mode(&self, rel: &str) -> u32 {
        std::fs::metadata(self.join(rel)).unwrap().mode() & 0o7777
    }

    fn set_mode(&self, rel: &str, mode: u32) {
        std::fs::set_permissions(self.join(rel), PermissionsExt::from_mode(mode)).unwrap();
    }

    /// How many entries the directory `rel` holds.
    fn count(&self, rel: &str) -> usize {
        std::fs::read_dir(self.join(rel)).unwrap().count()
    }

    fn mkfifo(&self, rel: &str) {
        let made = std::process::Command::new("mkfifo")
            .arg(self.join(rel))
            .status()
            .unwrap();
        assert!(made.success());
    }
}

/// Why `refused` was.
#[track_caller]
fn refusal<T>(refused: io::Result<T>) -> ErrorKind {
    refused.err().expect("a refusal").kind()
}

/// A walk ends where the kernel's would, a `..` in a link's target climbing
/// the directory reached and not the names, with the steps of the direct
/// spelling.  A dangling link is a create target at the name it leads to.
#[test]
fn a_walk_lands_where_the_kernel_would() {
    let dir = laid(&[
        "target=",
        "link -> target",
        "top/deep/file=",
        "alias -> top/deep",
        "slashed -> top/deep/",
        "up -> alias/../f",
        "outside/",
        "work/dangling -> ../outside/marker",
    ]);
    for (rel, mode, at, kind) in [
        ("target", NoFollow, "target", Some(Kind::File)),
        ("link", Follow, "target", Some(Kind::File)),
        ("link", NoFollow, "link", Some(Kind::Symlink)),
        ("top", NoFollow, "top", Some(Kind::Dir)),
        ("missing", Follow, "missing", None),
        ("missing", NoFollow, "missing", None),
        ("alias", Follow, "top/deep", Some(Kind::Dir)),
        ("alias/secret", Follow, "top/deep/secret", None),
        ("alias/..", Follow, "top", Some(Kind::Dir)),
        ("top/deep/..", Follow, "top", Some(Kind::Dir)),
        ("slashed", Follow, "top/deep", Some(Kind::Dir)),
        ("slashed/file", Follow, "top/deep/file", Some(Kind::File)),
        ("up", Follow, "top/f", None),
        ("work/dangling", Follow, "outside/marker", None),
        (
            "work/dangling",
            NoFollow,
            "work/dangling",
            Some(Kind::Symlink),
        ),
    ] {
        let located = located_with(&dir.join(rel), mode).unwrap();
        assert_eq!(located.real().as_path(), dir.join(at), "{rel}");
        assert_eq!(located.stat().map(|s| s.kind), kind, "{rel}");
        let direct = dir.named(at);
        assert_eq!(located.trace().steps(), direct.trace().steps(), "{rel}");
        assert_eq!(located.trace().tail(), direct.trace().tail(), "{rel}");
    }
    let absent = dir.located("missing");
    assert_eq!(absent.trace().tail(), [name("missing")]);
    assert_eq!(
        (absent.trace().kind(), absent.trace().leaf_id()),
        (None, None)
    );
}

#[test]
fn a_walk_that_reaches_nothing_or_no_directory_is_refused() {
    let dir = laid(&["f=", "to_f -> f", "slashed -> f/", "lost -> missing/../f"]);
    for (rel, why) in [
        ("f/", ErrorKind::NotADirectory),
        ("to_f/", ErrorKind::NotADirectory),
        ("to_f/.", ErrorKind::NotADirectory),
        ("slashed", ErrorKind::NotADirectory),
        ("missing/", ErrorKind::NotFound),
        ("lost", ErrorKind::NotFound),
    ] {
        assert_eq!(refusal(located_with(&dir.join(rel), Follow)), why, "{rel}");
    }
    assert_eq!(refusal(entered(&dir.join("f"))), ErrorKind::NotADirectory);
    assert_eq!(refusal(entered(&dir.join("missing/"))), ErrorKind::NotFound);
}

/// The walk asks of an ancestor what the kernel's resolver asks — search, not
/// read — so a `--x` directory, and a sandbox that admits ancestors as
/// metadata only, let it through; the listing refuses, at its reopen.
#[test]
fn a_search_only_directory_is_walked_and_not_listed() {
    let dir = laid(&["gate/inner/f="]);
    dir.set_mode("gate", 0o111);
    let beneath = located_with(&dir.join("gate/inner/f"), Follow);
    let listed = entered(&dir.join("gate")).map(|gate| gate.read_dir().err().map(|e| e.kind()));
    dir.set_mode("gate", 0o755);
    assert_eq!(beneath.unwrap().stat().unwrap().kind, Kind::File);
    let refused = (!root_user()).then_some(ErrorKind::PermissionDenied);
    assert_eq!(listed.unwrap(), refused);
}

#[test]
fn a_loop_carries_the_actual_link_not_the_unresolved_continuation() {
    let dir = laid(&["other/", "relative -> relative"]);
    symlink(dir.join("other/absolute"), dir.join("absolute")).unwrap();
    symlink(dir.join("other/absolute"), dir.join("other/absolute")).unwrap();
    for (name, actual) in [("relative", "relative"), ("absolute", "other/absolute")] {
        let path = spelled(&dir.join(name).join("unresolved/child"));
        for error in [
            walk(&path, Follow).err().expect("a loop fails"),
            walk_lenient(&path, Follow).unwrap_err(),
        ] {
            assert!(is_loop(&error));
            assert_eq!(error.to_string(), LOOP_MESSAGE);
            let trace = loop_trace(&error).expect("a spent budget retains its link");
            assert_eq!(trace.real().as_path(), dir.join(actual));
            assert_eq!(trace.kind(), Some(Kind::Symlink));
            assert_eq!(trace.tail(), []);
            assert_eq!(trace.last_id(), dir.named(actual).trace().last_id());
        }
    }
}

#[test]
fn the_splice_budget_is_max_hops() {
    let dir = laid(&["end=", "l0 -> end"]);
    for i in 1..=MAX_HOPS {
        symlink(format!("l{}", i - 1), dir.join(format!("l{i}"))).unwrap();
    }
    let last = dir.located(&format!("l{}", MAX_HOPS - 1));
    assert_eq!(last.real().as_path(), dir.join("end"));
    let past = located_with(&dir.join(format!("l{MAX_HOPS}")), Follow);
    assert!(is_loop(&past.err().unwrap()));
}

#[test]
fn a_walk_that_refuses_links_refuses_the_first_it_meets() {
    let dir = laid(&["real/", "link -> real"]);
    let refusing = |rel: &str| {
        finish(
            &dir.join(rel),
            Mode::Follow,
            OnMissing::Fail,
            Links::Refuse,
            |_: &Vetted<'_>| true,
        )
    };
    assert!(refusing("real").is_ok());
    for rel in ["link", "link/x"] {
        let refused = refusing(rel).err().unwrap();
        let link = loop_trace(&refused).expect("a refused link is named");
        assert_eq!(link.real().as_path(), dir.join("link"), "{rel}");
    }
}

/// The filesystem root is its own container.
#[test]
fn a_directory_spelling_is_the_directory_entered() {
    let dir = laid(&["d/", "alias -> d/"]);
    let parent = dir.parent().unwrap().to_path_buf();
    for (spelling, leaf, beneath) in [
        ("/".into(), "/".into(), "/".into()),
        (dir.join("d/"), dir.join("d"), dir.to_path_buf()),
        (dir.join("d/.."), dir.to_path_buf(), parent),
        (dir.join("alias"), dir.join("d"), dir.to_path_buf()),
    ] {
        let loc = located_with(&spelling, Follow).unwrap();
        assert_eq!(loc.real().as_path(), leaf, "{spelling:?}");
        let Leaf::Dir { node, stat } = &loc.leaf else {
            panic!("{spelling:?} holds its directory");
        };
        assert_eq!(stat.kind, Kind::Dir);
        let held = ObjectId::of(&node.directory.file).unwrap();
        assert_eq!(held, id(&leaf), "{spelling:?}");
        let above = ObjectId::of(loc.dir()).unwrap();
        assert_eq!(above, id(&beneath), "{spelling:?}");

        let held = entered(&spelling).unwrap();
        assert_eq!(held.trace(), loc.trace(), "{spelling:?}");
        assert_eq!(dir_id(&held), id(&leaf));
        assert_eq!(held.stat().kind, Kind::Dir);
    }
}

#[test]
fn a_trace_has_the_roots_identity_and_one_step_per_component() {
    let dir = laid(&["a/b/f="]);
    let located = dir.located("a/b/f");
    let trace = located.trace();
    assert_eq!(trace.root_id(), id(Path::new("/")));
    assert_eq!(trace.steps().len(), dir.components().count() - 1 + 3);
    let mut at = PathBuf::from("/");
    for step in trace.steps() {
        at.push(step.name().as_os_str());
        assert_eq!(step.id(), id(&at), "{at:?}");
        let leaf = at == dir.join("a/b/f");
        assert_eq!(step.kind(), if leaf { Kind::File } else { Kind::Dir });
    }
    assert_eq!(trace.tail(), []);
    assert_eq!(trace.kind(), Some(Kind::File));
    assert_eq!(trace.leaf_id(), Some(id(&at)));
}

/// What a walk passes besides its steps is in its trace, by position: each
/// link whose target it read, a chain's middle one too, and each directory
/// a `..` climbed out of.
#[test]
fn a_trace_keeps_what_the_walk_passed() {
    let dir = laid(&["sub/", "real/", "middle -> sub/../real", "d/up -> ../real"]);
    symlink(dir.join("middle"), dir.join("link")).unwrap();
    let passed = |trace: &Trace| -> Vec<PathBuf> {
        (trace.passed().iter())
            .map(|p| p.as_path().to_path_buf())
            .collect()
    };

    let chain = dir.located("link");
    let expected = ["link", "middle", "sub"].map(|rel| dir.join(rel));
    assert_eq!(chain.real().as_path(), dir.join("real"));
    assert_eq!(passed(chain.trace()), expected);
    let encoded = chain.trace().clone().encode();
    assert_eq!(Trace::decode(&encoded).unwrap(), *chain.trace());

    let above_root = located_with(Path::new("/.."), Follow).unwrap();
    assert_eq!(above_root.trace().passed(), []);

    let beneath = dir.entered("d").locate(&name("up"), Follow).unwrap();
    assert_eq!(beneath.real().as_path(), dir.join("real"));
    assert_eq!(passed(beneath.trace()), [dir.join("d/up"), dir.join("d")]);
}

/// A lenient walk keeps the names that are missing as its tail.  Where they
/// fold away it resumes from the directory it holds, as a walk of the direct
/// spelling, so a `..` past them climbs that directory.
#[test]
fn a_lenient_walk_keeps_a_missing_tail_and_resumes_where_it_folds_away() {
    let dir = laid(&[
        "x=",
        "to_x -> x",
        "d/",
        "to_d -> d",
        "w/l -> missing/../../secret",
    ]);
    for (rel, mode, at, tail, kind) in [
        ("one/two", Follow, "one/two", &["one", "two"][..], None),
        ("one/../two", Follow, "two", &["two"], None),
        ("w/l", Follow, "secret", &["secret"], None),
        ("missing/../x", Follow, "x", &[], Some(Kind::File)),
        ("missing/../to_x", Follow, "x", &[], Some(Kind::File)),
        (
            "missing/../to_x",
            NoFollow,
            "to_x",
            &[],
            Some(Kind::Symlink),
        ),
        ("to_d", Follow, "d", &[], Some(Kind::Dir)),
        ("to_d", NoFollow, "to_d", &[], Some(Kind::Symlink)),
        ("w/missing/..", Follow, "w", &[], Some(Kind::Dir)),
        ("w/missing/../..", Follow, "", &[], Some(Kind::Dir)),
    ] {
        let trace = dir.lenient(rel, mode);
        assert_eq!(trace.real().as_path(), dir.join(at), "{rel}");
        assert_eq!(
            trace.tail(),
            tail.iter().map(|n| name(n)).collect::<Vec<_>>()
        );
        assert_eq!(trace.kind(), kind, "{rel}");
        assert_eq!(trace.steps(), dir.lenient(at, NoFollow).steps(), "{rel}");
    }
    let root = walk_lenient(&spelled(Path::new("/")), Follow).unwrap();
    assert_eq!(root.leaf_id(), Some(id(Path::new("/"))));
    assert_eq!(root.kind(), Some(Kind::Dir));
    let folded = dir.join("w/missing/..");
    let entered = finish(
        &folded,
        Mode::Follow,
        OnMissing::Stop,
        Links::Splice,
        |_| true,
    );
    assert!(entered.unwrap().into_dir().is_ok());
}

#[test]
fn a_lenient_walk_through_an_unreadable_directory_ends_its_steps_there() {
    if root_user() {
        eprintln!("skip: root searches every directory, so none is unreadable");
        return;
    }
    let dir = laid(&["closed/inner/"]);
    dir.set_mode("closed", 0o000);
    let trace = walk_lenient(&spelled(&dir.join("closed/inner/f")), Follow);
    dir.set_mode("closed", 0o755);
    let trace = trace.unwrap();
    // O_SEARCH needs search permission; O_PATH only holds the inode.
    let (last, tail) = if cfg!(target_os = "macos") {
        let tail = vec![name("closed"), name("inner"), name("f")];
        (dir.file_name().unwrap(), tail)
    } else {
        (OsStr::new("closed"), vec![name("inner"), name("f")])
    };
    assert_eq!(trace.tail(), tail);
    assert_eq!(trace.steps().last().unwrap().name().as_os_str(), last);
    assert_eq!(trace.real().as_path(), dir.join("closed/inner/f"));
}

#[cfg(target_os = "linux")]
#[test]
fn an_identity_agrees_across_handle_and_name() {
    let dir = laid(&["f=body"]);
    let file = File::open(dir.join("f")).unwrap();
    let held = File::open(&*dir).unwrap();
    let named = rustix::fs::statat(&held, "f", rustix::fs::AtFlags::SYMLINK_NOFOLLOW).unwrap();
    let id = ObjectId::of(&file).unwrap();
    assert_eq!(id, ObjectId::from(&named));
    assert_eq!(id, host::stat_at(&held, OsStr::new("f")).unwrap().id);
    let (stat, meta) = (host::stat(&file).unwrap().stat, file.metadata().unwrap());
    assert_eq!((stat.len, stat.mode), (meta.len(), meta.mode() & 0o7777));
}

/// A walk through an untriggered autofs mount point enters it: the step asks
/// for a directory first, which triggers the automount, where a plain `O_PATH`
/// open would answer the empty directory the mount lies over.  Run in a mount
/// namespace of its own where `automount` is on `PATH` and the user may make
/// one; the namespace re-runs this test with `RAL_TEST_AUTOFS` set.
#[cfg(target_os = "linux")]
#[test]
fn the_linux_walk_enters_an_untriggered_autofs_mount_point() {
    use std::process::Command;
    const ME: &str = "the_linux_walk_enters_an_untriggered_autofs_mount_point";
    if let Some(mounts) = std::env::var_os("RAL_TEST_AUTOFS") {
        let walked = located_with(&Path::new(&mounts).join("k"), Follow).unwrap();
        assert_eq!(walked.stat().unwrap().kind, Kind::Dir);
        return;
    }
    let on_path = |tool: &str| {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|dir| dir.join(tool))
            .find(|candidate| candidate.is_file())
    };
    let (Some(automount), Some(_)) = (on_path("automount"), on_path("unshare")) else {
        eprintln!(
            "skip: `automount` and `unshare` are not both on PATH, and an untriggered autofs mount point needs the daemon"
        );
        return;
    };
    let dir = laid(&["mnt/", "auto.map=k -fstype=tmpfs :tmpfs\n"]);
    let mounts = dir.join("mnt");
    let master = format!("{} {}\n", mounts.display(), dir.join("auto.map").display());
    std::fs::write(dir.join("auto.master"), master).unwrap();
    let script = "\"$AUTOMOUNT\" -f -p \"$DIR/pid\" \"$DIR/auto.master\" & daemon=$!; \
                  trap 'kill $daemon' EXIT; \
                  for _ in 1 2 3 4 5 6 7 8 9 10; do mountpoint -q \"$DIR/mnt\" && break; sleep 0.2; done; \
                  \"$TEST\" --exact \"$NAME\" --nocapture";
    let status = Command::new("unshare")
        .args(["--mount", "--propagation", "private", "sh", "-c", script])
        .env("RAL_TEST_AUTOFS", &mounts)
        .env("AUTOMOUNT", automount)
        .env("DIR", &*dir)
        .env("TEST", std::env::current_exe().unwrap())
        .env(
            "NAME",
            crate::test_helper::subprocess::exact_name(module_path!(), ME),
        )
        .status();
    match status.map(|s| s.code()) {
        Ok(Some(0)) => {}
        Ok(Some(101)) => panic!("the walk did not enter the autofs mount point"),
        _ => eprintln!("skip: no mount namespace in which `automount` can run is available here"),
    }
}

/// A link is read through the handle the walk opened on it, whatever is at
/// its name by then.
#[test]
fn a_links_target_is_read_through_the_handle() {
    for unlink in [false, true] {
        let dir = laid(&["l -> first"]);
        let opened = dir.named("l");
        if unlink {
            std::fs::remove_file(dir.join("l")).unwrap();
        } else {
            dir.rename("l", "old");
        }
        symlink("second", dir.join("l")).unwrap();
        match opened.read_link() {
            Ok(target) => assert_eq!(target, Path::new("first")),
            // APFS on macOS 26 may refuse freadlink after unlink.
            #[cfg(target_os = "macos")]
            Err(e) if unlink => assert_eq!(e.raw_os_error(), Some(libc::EINVAL)),
            Err(e) => panic!("the held link could not be read: {e}"),
        }
        assert_eq!(dir.named("l").read_link().unwrap(), Path::new("second"));
    }
}

#[test]
fn only_a_link_has_a_target_and_only_a_file_has_data() {
    let dir = laid(&["f=", "d/", "l -> d"]);
    let target = |rel: &str| refusal(dir.named(rel).read_link());
    assert_eq!(target("f"), ErrorKind::InvalidInput);
    assert_eq!(target("gone"), ErrorKind::NotFound);
    let directory = dir.located("d");
    assert_eq!(refusal(directory.read()), ErrorKind::IsADirectory);
    let streamed = directory.open_streaming(Streaming::Append);
    assert_eq!(refusal(streamed), ErrorKind::IsADirectory);
    assert_eq!(refusal(dir.named("l").read()), ErrorKind::InvalidInput);
}

/// A link's target continues from the directories the walk holds, not from
/// where their names lead now.
#[test]
fn a_target_continues_from_the_held_directories() {
    let dir = laid(&[
        "a/b/original/",
        "a/b/l -> original",
        "a/c/",
        "a/b/up -> ../c",
    ]);
    let held = writable(dir.entered("a").open_dir(&name("b")).unwrap());
    dir.rename("a", "moved");
    for decoy in ["a/b/original", "a/c"] {
        std::fs::create_dir_all(dir.join(decoy)).unwrap();
    }
    for (link, at) in [("l", "b/original"), ("up", "c")] {
        let reached = writable(held.open_dir_via_link(&name(link)).unwrap());
        assert_eq!(dir_id(&reached), id(&dir.join("moved").join(at)), "{link}");
        assert_eq!(reached.real().as_path(), dir.join("a").join(at), "{link}");
        assert_eq!(reached.stat().kind, Kind::Dir, "{link}");
    }
}

/// A `..` in a child link's target climbs the directory's own ancestry,
/// whichever way the directory came to be held.
#[test]
fn a_child_link_climbs_the_directorys_own_ancestry() {
    let dir = laid(&["a/b/up -> ../c", "a/b/far -> ../../a/c", "a/c/"]);
    let located = dir.named("a/b").into_dir().ok().unwrap();
    let stepped = writable(dir.entered("a").open_dir(&name("b")).unwrap());
    for held in [dir.entered("a/b"), stepped, located] {
        for link in [name("up"), name("far")] {
            let opened = held.open_dir_via_link(&link).unwrap();
            assert_eq!(opened.real().as_path(), dir.join("a/c"));
            assert_eq!(dir_id(&opened), id(&dir.join("a/c")));
            let found = held.locate(&link, Follow).unwrap();
            assert_eq!(found.trace().steps(), opened.trace().steps());
            let kept = held.locate(&link, NoFollow).unwrap();
            assert_eq!(kept.trace().kind(), Some(Kind::Symlink));
        }
    }
}

/// A link a walk follows to a directory continues its `..` from where the
/// link landed, not from the names it was reached by: finding `a/c`, not `c`.
#[test]
fn a_followed_link_splices_dotdot_from_where_it_landed() {
    let dir = laid(&["a/b/next -> ../c", "a/c/", "c/"]);
    symlink(dir.join("a/b"), dir.join("link")).unwrap();
    let via = writable(dir.entered("").open_dir_via_link(&name("link")).unwrap());
    assert_eq!(via.real().as_path(), dir.join("a/b"));
    let opened = via.open_dir_via_link(&name("next")).unwrap();
    assert_eq!(opened.real().as_path(), dir.join("a/c"));
    assert_eq!(dir_id(&opened), id(&dir.join("a/c")));
    let located = via.locate(&name("next"), Follow).unwrap();
    assert_eq!(located.trace().steps(), opened.trace().steps());
}

#[test]
fn a_dotdot_past_the_root_stays() {
    let dir = laid(&[]);
    symlink("../".repeat(32) + "etc", dir.join("up")).unwrap();
    let up = dir.entered("").open_dir_via_link(&name("up")).unwrap();
    let etc = Path::new("/etc").canonicalize().unwrap();
    assert_eq!(up.real().as_path(), etc);
}

#[test]
fn open_dir_enters_a_directory_and_nothing_else() {
    let dir = laid(&["d/", "f=", "l -> d"]);
    let held = dir.entered("");
    let entered = held.open_dir(&name("d")).unwrap();
    assert_eq!(entered.real().as_path(), dir.join("d"));
    assert_eq!(dir_id(&entered), id(&dir.join("d")));
    for (entry, why) in [
        ("f", ErrorKind::NotADirectory),
        ("l", ErrorKind::NotADirectory),
        ("missing", ErrorKind::NotFound),
    ] {
        assert_eq!(refusal(held.open_dir(&name(entry))), why, "{entry}");
    }
}

/// The listing names the entries in order, a link as a link, and stats each
/// as it is reached: one removed after the first is yielded is seen to be gone.
#[test]
fn a_listing_is_sorted_and_stated_as_it_is_yielded() {
    let dir = laid(&["c=", "a=", "b=", "d/", "l -> a"]);
    let held = dir.entered("");
    let listed: Vec<_> = (held.read_dir().unwrap())
        .map(|e| (e.name().clone(), e.stat().unwrap().stat.kind))
        .collect();
    let want = [
        ("a", Kind::File),
        ("b", Kind::File),
        ("c", Kind::File),
        ("d", Kind::Dir),
        ("l", Kind::Symlink),
    ];
    assert_eq!(listed, want.map(|(n, kind)| (name(n), kind)));

    let mut entries = held.read_dir().unwrap();
    assert_eq!(*entries.next().unwrap().name(), name("a"));
    std::fs::remove_file(dir.join("b")).unwrap();
    let gone = entries.next().unwrap();
    assert_eq!(*gone.name(), name("b"));
    assert_eq!(gone.stat().err().unwrap().kind(), ErrorKind::NotFound);
    assert!(gone.listed().is_none(), "an unseen entry has no identity");
    assert_eq!(*entries.next().unwrap().name(), name("c"));
}

/// A write staged beside a leaf lands in the directory the walk held, whatever
/// that directory is called by the time it lands.
#[test]
fn a_staged_write_lands_under_the_held_directory() {
    let dir = laid(&["d/f=old"]);
    let mut staged = dir.located("d/f").stage(Visibility::Public).unwrap();
    assert_eq!(staged.target().real().as_path(), dir.join("d/f"));
    staged.file().write_all(b"new").unwrap();
    dir.rename("d", "moved");
    staged.replace().unwrap();
    assert_eq!(dir.text("moved/f"), "new");
    assert!(!dir.join("d").exists(), "the old name was not recreated");
    assert_eq!(dir.count("moved"), 1, "no sibling is left beside the leaf");
}

/// A write that has not landed leaves the leaf as it was and nothing beside it.
#[test]
fn a_staged_write_shows_only_once_it_lands() {
    let dir = laid(&["old=old", "taken=old"]);
    drop(dir.located("old").stage(Visibility::Public).unwrap());
    assert_eq!((dir.text("old").as_str(), dir.count("")), ("old", 2));

    let mut staged = dir.located("fresh").stage(Visibility::Public).unwrap();
    staged.file().write_all(b"made").unwrap();
    assert!(!dir.join("fresh").exists());
    staged.replace().unwrap();
    assert_eq!((dir.text("fresh").as_str(), dir.count("")), ("made", 3));

    let staged = dir.located("taken").stage(Visibility::Public).unwrap();
    std::fs::remove_file(dir.join("taken")).unwrap();
    std::fs::create_dir_all(dir.join("taken/inside")).unwrap();
    assert!(staged.replace().is_err(), "no file replaces a directory");
    assert!(dir.join("taken/inside").is_dir());
    assert_eq!(dir.count(""), 3);
}

/// The residual: a rename selects its source by name, so a sibling swapped at
/// its name before the rename is what lands.
#[cfg(target_os = "linux")]
#[test]
fn a_sibling_swapped_at_its_name_before_the_rename_is_what_lands() {
    let dir = laid(&["f=old"]);
    let staged = dir.located("f").stage(Visibility::Public).unwrap();
    let sibling = dir.join(staged.name.as_os_str());
    std::fs::remove_file(&sibling).unwrap();
    std::fs::write(&sibling, "substitute").unwrap();
    staged.replace().unwrap();
    assert_eq!(dir.text("f"), "substitute");
}

/// Nothing is made beside a leaf that is refused: a FIFO is streamed, not
/// replaced, and a file the user may not write is not replaced though its
/// directory would let the rename.
#[test]
fn a_leaf_that_is_no_writable_file_is_not_staged_over() {
    let dir = laid(&["d/", "read-only=old"]);
    dir.set_mode("read-only", 0o444);
    dir.mkfifo("pipe");
    for (rel, why) in [
        ("d", ErrorKind::IsADirectory),
        ("pipe", ErrorKind::InvalidInput),
        ("read-only", ErrorKind::PermissionDenied),
    ] {
        if rel == "read-only" && root_user() {
            eprintln!("skip: root writes every file");
            continue;
        }
        let err = dir.located(rel).stage(Visibility::Public).err().unwrap();
        assert_eq!(err.kind(), why, "{rel}");
        assert!(!directory_refused(&err), "{rel}");
        assert_eq!(dir.count(""), 3, "{rel}");
    }
}

#[test]
fn a_writable_file_in_an_unwritable_directory_is_refused_as_the_directorys() {
    if root_user() {
        eprintln!("skip: root writes every directory");
        return;
    }
    let dir = laid(&["d/f=old"]);
    dir.set_mode("d", 0o555);
    let staged = dir.located("d/f").stage(Visibility::Public);
    // Restored before any assertion, so a failure leaves the temp dir removable.
    dir.set_mode("d", 0o755);
    let err = staged.err().unwrap();
    assert_eq!(err.kind(), ErrorKind::PermissionDenied, "{err}");
    assert!(directory_refused(&err), "{err}");
    assert_eq!(err.to_string(), "its directory is not writable");
    assert_eq!((dir.text("d/f").as_str(), dir.count("d")), ("old", 1));
}

/// A leaf replaced by rename after the walk is read and updated through the
/// handle the walk held, not through the name it had.
#[cfg(target_os = "linux")]
#[test]
fn a_leaf_replaced_after_the_walk_is_the_held_one() {
    let dir = laid(&["f=walked"]);
    let (read, update) = (dir.located("f"), dir.located("f"));
    dir.rename("f", "elsewhere");
    std::fs::write(dir.join("f"), "replacement").unwrap();
    let mut body = String::new();
    read.read().unwrap().read_to_string(&mut body).unwrap();
    assert_eq!(body, "walked");
    let mut file = (update.open_data(Access::Update, Visibility::Public)).unwrap();
    file.write_all(b"W").unwrap();
    assert_eq!(dir.text("elsewhere"), "Walked");
    assert_eq!(dir.text("f"), "replacement");
}

/// A leaf absent at the walk is created exclusively, so a file or a link put
/// at its name since is refused and nothing is made through the link.
#[test]
fn a_leaf_absent_at_the_walk_is_created_exclusively() {
    let dir = laid(&[]);
    let raced = [dir.located("file"), dir.located("file")];
    let linked = dir.located("link");
    std::fs::write(dir.join("file"), "raced").unwrap();
    symlink("elsewhere", dir.join("link")).unwrap();
    let [streamed, opened] = raced;
    for refused in [
        streamed.open_streaming(Streaming::Append).map(drop),
        opened
            .open_data(Access::Write, Visibility::Secret)
            .map(drop),
        linked.open_streaming(Streaming::Append).map(drop),
    ] {
        assert_eq!(refusal(refused), ErrorKind::AlreadyExists);
    }
    assert_eq!(dir.text("file"), "raced");
    assert!(!dir.join("elsewhere").exists());

    let mut made = (dir.located("made").open_streaming(Streaming::Truncate)).unwrap();
    assert!(made.created());
    made.file().write_all(b"body").unwrap();
    let mut body = String::new();
    made.reader().unwrap().read_to_string(&mut body).unwrap();
    assert_eq!(body, "body");
    assert_eq!(made.trace().real().as_path(), dir.join("made"));
}

#[test]
fn a_streamed_truncate_runs_after_the_before_image_was_read() {
    let dir = laid(&["f=before"]);
    let mut streamed = (dir.located("f").open_streaming(Streaming::Truncate)).unwrap();
    assert!(!streamed.created());
    let mut before = String::new();
    let reader = streamed.reader().unwrap();
    reader.read_to_string(&mut before).unwrap();
    assert_eq!(before, "before");
    assert_eq!(dir.text("f"), "before");
    streamed.truncate().unwrap();
    assert_eq!(dir.text("f"), "");
}

/// A FIFO has no inode to truncate and no image to read: it streams.
#[test]
fn a_streamed_truncate_on_a_fifo_is_a_no_op_that_streams() {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = laid(&[]);
    dir.mkfifo("pipe");
    // A reader first: a write open on a FIFO with nobody to meet is refused.
    let mut sink = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed())
        .open(dir.join("pipe"))
        .unwrap();
    let mut streamed = (dir.located("pipe").open_streaming(Streaming::Truncate)).unwrap();
    assert!(streamed.reader().is_none());
    streamed.truncate().unwrap();
    streamed.file().write_all(b"through").unwrap();
    let mut body = [0; 7];
    sink.read_exact(&mut body).unwrap();
    assert_eq!(&body, b"through");
}

/// Entry creation uses the held directory even after it moves.
#[test]
fn an_absent_entry_is_made_in_the_directory_held() {
    let dir = laid(&["d/"]);
    let held = dir.entered("d");
    dir.rename("d", "moved");

    let target = writing(held.absent(name("sub")));
    assert_eq!(target.trace().tail(), [name("sub")]);
    assert!(target.stat().is_none());
    let made = target.create_dir(Visibility::Public).unwrap();
    assert!(dir.join("moved/sub").is_dir());
    assert!(!dir.join("d").exists());
    assert_eq!(made.real().as_path(), dir.join("d/sub"));
    assert_eq!(made.trace().tail(), []);

    let file = writing(held.absent(name("f")));
    drop(file.open_streaming(Streaming::Append).unwrap());
    assert!(dir.join("moved/f").is_file());

    let present = dir.located("moved/sub").create_dir(Visibility::Public);
    assert_eq!(refusal(present), ErrorKind::AlreadyExists);
}

/// Nobody but the owner may be able to replace the parent, nor any directory
/// above the parent held, wherever it was when it was walked.
#[test]
fn a_scoped_directory_is_refused_beneath_an_unsafe_ancestor() {
    let dir = laid(&["safe/", "unsafe/"]);
    dir.set_mode("safe", 0o700);
    dir.set_mode("unsafe", 0o777);
    let direct = dir.located("unsafe/scoped").create_scoped_dir();
    assert_eq!(refusal(direct), ErrorKind::PermissionDenied);
    assert_eq!(dir.count("unsafe"), 0);

    for (from, to) in [("safe", "unsafe"), ("unsafe", "safe")] {
        let [parent, moved] = [from, to].map(|at| format!("{at}/parent"));
        std::fs::create_dir(dir.join(&parent)).unwrap();
        dir.set_mode(&parent, 0o700);
        let target = dir.located(&format!("{parent}/scoped"));
        dir.rename(&parent, &moved);
        match target.create_scoped_dir() {
            Ok(_scoped) => {
                assert_eq!(to, "safe");
                assert!(dir.join(&moved).join("scoped").is_dir());
            }
            Err(error) => {
                assert_eq!(to, "unsafe");
                assert_eq!(error.kind(), ErrorKind::PermissionDenied);
            }
        }
        assert_eq!(dir.count(&moved), 0);
        std::fs::remove_dir(dir.join(moved)).unwrap();
    }
}

/// What a test does to the disk once `create_scoped_dir` has made its name.
fn after_scoped_mkdir(step: impl FnOnce() + 'static) {
    super::SCOPED_MKDIR.with(|hook| *hook.borrow_mut() = Some(Box::new(step)));
}

#[test]
fn a_scoped_directory_rejects_a_public_reopened_substitute() {
    let dir = laid(&[]);
    let (path, displaced) = (dir.join("scoped"), dir.join("displaced"));
    let (to, old) = (path.clone(), displaced.clone());
    after_scoped_mkdir(move || {
        std::fs::rename(&to, old).unwrap();
        std::fs::create_dir(&to).unwrap();
        std::fs::set_permissions(to, PermissionsExt::from_mode(0o755)).unwrap();
    });
    let refused = dir.located("scoped").create_scoped_dir();
    assert_eq!(refusal(refused), ErrorKind::PermissionDenied);
    assert!(!path.exists());
    assert!(displaced.is_dir());
}

#[test]
fn a_scoped_directory_is_private_and_judged_cleanup_removes_its_tree() {
    let dir = laid(&[]);
    let scoped = dir.located("scoped").create_scoped_dir().unwrap();
    let held = scoped.directory();
    assert_eq!(held.real().as_path(), dir.join("scoped"));
    assert_eq!(held.trace().tail(), []);
    let target = writing(scoped.cleanup_target());
    assert_eq!(target.stat().unwrap().kind, Kind::Dir);
    assert_eq!(dir.mode("scoped"), 0o700);
    std::fs::create_dir_all(dir.join("scoped/sub/deep")).unwrap();
    std::fs::write(dir.join("scoped/sub/deep/file"), "body").unwrap();

    remove_tree(target).unwrap();
    drop(scoped);
    assert_eq!(dir.count(""), 0);
}

#[test]
fn a_scoped_directory_drop_rolls_back_only_an_empty_directory() {
    let dir = laid(&[]);
    drop(dir.located("scoped").create_scoped_dir().unwrap());
    assert!(!dir.join("scoped").exists());

    let scoped = dir.located("scoped").create_scoped_dir().unwrap();
    std::fs::write(dir.join("scoped/kept"), "not authorized for removal").unwrap();
    drop(scoped);
    assert_eq!(dir.text("scoped/kept"), "not authorized for removal");
}

#[test]
fn scoped_cleanup_empties_the_held_tree_not_a_rewalked_name() {
    let dir = laid(&[]);
    let scoped = dir.located("scoped").create_scoped_dir().unwrap();
    std::fs::write(dir.join("scoped/remove"), "held tree").unwrap();
    dir.rename("scoped", "moved");
    std::fs::create_dir(dir.join("scoped")).unwrap();
    std::fs::write(dir.join("scoped/keep"), "replacement tree").unwrap();

    assert!(remove_tree(writing(scoped.cleanup_target())).is_err());
    drop(scoped);
    assert_eq!(dir.count("moved"), 0);
    assert_eq!(dir.text("scoped/keep"), "replacement tree");
}

#[test]
fn a_substituted_scoped_directory_needs_its_own_cleanup_judgment() {
    use crate::authority::grant::value::{Grant, Side, listed};
    use crate::test_helper::absolute;

    let dir = laid(&["excluded/kept=excluded tree"]);
    dir.set_mode("excluded", 0o700);
    let [victim, path, displaced] = ["excluded", "scoped", "displaced"].map(|rel| dir.join(rel));
    let layer = crate::test_helper::layer(Grant {
        allow: Side {
            read: listed([absolute("/")]),
            write: listed([absolute("/")]),
            ..Side::default()
        },
        deny: Side {
            read: listed([absolute(&victim)]),
            ..Side::default()
        },
    });
    crate::test_helper::core_shell().with_layer(layer, |shell| {
        let target = shell
            .judge::<Writing>(crate::test_helper::located(&path))
            .unwrap();
        after_scoped_mkdir(move || {
            std::fs::rename(&path, displaced).unwrap();
            std::fs::rename(victim, path).unwrap();
        });
        let scoped = target.create_scoped_dir().unwrap();
        assert!(shell.judge::<Writing>(scoped.cleanup_target()).is_err());
    });
    assert_eq!(dir.text("scoped/kept"), "excluded tree");
    assert_eq!(dir.count("displaced"), 0);
}

/// What a vet is offered: the root, each directory on entry, each link before
/// it is spliced, and the leaf.  A refusal of any refuses the walk.
#[test]
fn a_vet_judges_every_object_the_walk_relies_on() {
    let dir = laid(&["d/f=", "l -> d"]);
    let vetted = |refused: Option<&str>| {
        let mut seen = Vec::new();
        let located = walk_with(&spelled(&dir.join("l/f")), Follow, |v| {
            let id = ObjectId::of(v.child.unwrap()).unwrap();
            assert_eq!(id, host::stat_at(v.dir, v.name).unwrap().id);
            let name = v.name.to_str().unwrap();
            seen.push((name.to_owned(), v.step.map(Step::kind)));
            Some(name) != refused
        });
        (seen, located)
    };
    let (seen, located) = vetted(None);
    assert_eq!(located.unwrap().real().as_path(), dir.join("d/f"));
    let offered = |name: &str, kind| (name.to_owned(), kind);
    assert_eq!(seen[0], offered(".", None), "the root is offered first");
    assert!(seen.ends_with(&[
        offered("l", Some(Kind::Symlink)),
        offered("d", Some(Kind::Dir)),
        offered("f", Some(Kind::File)),
    ]));
    for name in [".", "l", "d", "f"] {
        let (_, located) = vetted(Some(name));
        assert_eq!(refusal(located), ErrorKind::PermissionDenied, "{name}");
    }
}

/// `Secret` and `Private` are owner-only whatever was there, and `Public`
/// keeps the mode of the leaf it replaces.
#[test]
fn a_staged_write_is_owner_only_unless_it_is_public() {
    let dir = laid(&["f=old"]);
    for (visibility, mode) in [
        (Visibility::Public, 0o640),
        (Visibility::Private, 0o600),
        (Visibility::Secret, 0o600),
    ] {
        dir.set_mode("f", 0o640);
        let mut staged = dir.located("f").stage(visibility).unwrap();
        let made = staged.file().metadata().unwrap().mode() & 0o7777;
        assert_eq!(made, mode, "{visibility:?}");
        staged.replace().unwrap();
        assert_eq!(dir.mode("f"), mode, "{visibility:?}");
    }
}

/// The file stays in its group, though its writer makes files in another.
#[test]
fn a_public_staged_write_keeps_the_group() {
    use rustix::process::{getegid, getgroups};
    let own = getegid();
    let Some(other) = getgroups().unwrap().into_iter().find(|gid| *gid != own) else {
        eprintln!("skip: this user is in one group alone");
        return;
    };
    let dir = laid(&["f=old"]);
    std::os::unix::fs::chown(dir.join("f"), None, Some(other.as_raw())).unwrap();
    dir.set_mode("f", 0o2660);
    let staged = dir.located("f").stage(Visibility::Public).unwrap();
    staged.replace().unwrap();
    let kept = std::fs::metadata(dir.join("f")).unwrap();
    assert_eq!((kept.gid(), kept.mode() & 0o7777), (other.as_raw(), 0o2660));
}

/// A named user has a right that the group has not, and the folder has an ACL to hand down.
#[cfg(target_os = "linux")]
#[test]
fn a_public_staged_write_has_the_acl_of_the_old_file_and_no_other() {
    use rustix::fs::{XattrFlags, setxattr};
    let dir = laid(&["named=old", "plain=old"]);
    dir.set_mode("plain", 0o640);
    let entry = |tag: u16, rights: u16, id: u32| {
        [
            &tag.to_le_bytes()[..],
            &rights.to_le_bytes(),
            &id.to_le_bytes(),
        ]
        .concat()
    };
    // The owner, user 1, the group, the mask and the others.
    let entries = [(1, 6, !0), (2, 6, 1), (4, 0, !0), (16, 6, !0), (32, 0, !0)];
    let mut acl = 2u32.to_le_bytes().to_vec();
    acl.extend(
        entries
            .into_iter()
            .flat_map(|(tag, rights, id)| entry(tag, rights, id)),
    );
    for (at, kind) in [("named", "access"), ("", "default")] {
        let name = format!("system.posix_acl_{kind}");
        match setxattr(dir.join(at), name, &acl, XattrFlags::empty()) {
            Err(rustix::io::Errno::NOTSUP) => {
                eprintln!("skip: the filesystem has no ACLs");
                return;
            }
            set => set.unwrap(),
        }
    }
    for (name, acl, mode) in [("named", Some(acl), 0o660), ("plain", None, 0o640)] {
        dir.located(name)
            .stage(Visibility::Public)
            .unwrap()
            .replace()
            .unwrap();
        let file = std::fs::File::open(dir.join(name)).unwrap();
        assert_eq!(host::access_acl(&file).unwrap(), acl, "{name}");
        assert_eq!(dir.mode(name), mode, "{name}");
    }
}

/// The root directory stands for a file of another user.
#[test]
fn a_file_that_cannot_keep_its_owner_is_refused_by_name() {
    if rustix::process::geteuid().is_root() {
        eprintln!("skip: root may give any owner");
        return;
    }
    let file = std::fs::File::create(laid(&[]).join("f")).unwrap();
    let theirs = std::fs::File::open("/").unwrap();
    let refused = host::copy_permissions(&theirs, &file).unwrap_err();
    let subject = crate::fact::IoSubject::Path("\"f\"".into());
    let error = crate::Error::io(crate::fact::IoOperation::Stage, subject, &refused);
    let said = error.to_string();
    assert!(said.contains("the same owner (uid 0)"), "{said}");
    assert!(error.reason.advice()[0].contains("`>~`"), "{error:?}");
}

/// Whatever the old mode, no one has more by it in the new group.
#[test]
fn a_mode_for_another_group_gives_no_one_more() {
    use rustix::fs::{Mode, RawMode};
    for old in 0..=0o7777 as RawMode {
        let new = mode_for_another_group(Mode::from_raw_mode(old)).as_raw_mode();
        let (group, others) = ((old >> 3) & 7, old & 7);
        // Either class may hold members of either old one.
        for class in [(new >> 3) & 7, new & 7] {
            assert_eq!(class, group & others, "{old:o}");
        }
        assert_eq!(new & 0o7700, old & 0o700, "{old:o}");
    }
}

/// A data open makes an absent leaf with the visibility it is given, and
/// touches a present one in no way: no truncation, and no change of mode.
#[test]
fn a_data_open_makes_an_absent_leaf_as_asked_and_leaves_a_present_one_alone() {
    let dir = laid(&["present=body"]);
    for visibility in [Visibility::Private, Visibility::Secret] {
        let made = format!("{visibility:?}");
        drop(
            dir.located(&made)
                .open_data(Access::Write, visibility)
                .unwrap(),
        );
        assert_eq!(dir.mode(&made), 0o600, "{made}");
    }
    dir.set_mode("present", 0o644);
    for access in [Access::Read, Access::Update, Access::Append, Access::Write] {
        let present = dir.located("present");
        drop(present.open_data(access, Visibility::Secret).unwrap());
    }
    assert_eq!(dir.text("present"), "body");
    assert_eq!(dir.mode("present"), 0o644);
}

#[test]
fn update_never_creates_a_leaf_observed_absent_even_if_a_file_later_appears() {
    let dir = laid(&[]);
    let [never, later] = [dir.located("f"), dir.located("f")];
    let update = |absent: Located<Writing>| absent.open_data(Access::Update, Visibility::Public);
    assert_eq!(refusal(update(never)), ErrorKind::NotFound);
    assert!(!dir.join("f").exists());
    std::fs::write(dir.join("f"), "replacement").unwrap();
    assert_eq!(refusal(update(later)), ErrorKind::NotFound);
    assert_eq!(dir.text("f"), "replacement");
}

#[test]
fn create_new_refuses_a_present_leaf_and_hands_back_the_handle_of_an_absent_one() {
    let dir = laid(&["l -> nowhere"]);
    let create = |rel: &str| (dir.named(rel)).create_new(Visibility::Public);
    create("new").unwrap().write_all(b"made").unwrap();
    for present in ["new", "l"] {
        assert_eq!(refusal(create(present)), ErrorKind::AlreadyExists);
    }
    assert_eq!(dir.text("new"), "made");
    assert!(!dir.join("nowhere").exists(), "made through the link");
}

/// The making walk makes each absent name of the spelling owner-only, where a
/// link on the way leads, and takes a present name as it is.
#[test]
fn the_making_walk_makes_each_absent_name_owner_only() {
    let dir = laid(&["present/", "alias -> present", "file="]);
    dir.set_mode("present", 0o755);
    let making = |rel: &str| walk_dir_made(&spelled(&dir.join(rel)));

    let made = making("alias/a/b").unwrap();
    assert_eq!(made.real().as_path(), dir.join("present/a/b"));
    let modes = ["present", "present/a", "present/a/b"].map(|rel| dir.mode(rel));
    assert_eq!(modes, [0o755, 0o700, 0o700]);
    let again = making("present/a/b").unwrap();
    assert_eq!(again.trace().last_id(), made.trace().last_id());

    for under in ["file", "file/sub"] {
        assert_eq!(refusal(making(under)), ErrorKind::NotADirectory, "{under}");
    }
}

/// A name a link's target spliced in is never made: a dangling link fails the
/// walk, as it fails `mkdir -p`, and nothing is made through it.
#[test]
fn the_making_walk_refuses_a_dangling_link() {
    let dir = laid(&[
        "real/",
        "far -> gone/inside",
        "near -> real/missing",
        "middle -> nowhere",
    ]);
    for (spelling, target) in [
        ("far", Some("gone/inside")),
        ("near", Some("real/missing")),
        ("middle/below", None),
    ] {
        let refused = walk_dir_made(&spelled(&dir.join(spelling)));
        let err = refused.err().unwrap();
        assert_eq!(err.kind(), ErrorKind::NotFound, "{spelling}");
        assert_eq!(dangling(&err), target.map(Path::new), "{spelling}");
    }
    for made in ["gone", "real/missing", "nowhere"] {
        assert!(!dir.join(made).exists(), "{made} was made through a link");
    }
}

/// `target` is `locate` that also answers a create target, and through a
/// dangling link it is the target's, with the link's target said.
#[test]
fn target_yields_a_create_target_through_a_dangling_link() {
    let dir = laid(&["real/f=", "dangling -> real/made", "live -> real/f"]);
    let held = dir.entered("");
    for (entry, mode, at, kind, linked_to) in [
        ("dangling", Follow, "real/made", None, Some("real/made")),
        ("live", Follow, "real/f", Some(Kind::File), Some("real/f")),
        ("live", NoFollow, "live", Some(Kind::Symlink), None),
        ("real", Follow, "real", Some(Kind::Dir), None),
        ("nothing", Follow, "nothing", None, None),
    ] {
        let target = held.target(&name(entry), mode).map(writing).unwrap();
        assert_eq!(target.real().as_path(), dir.join(at), "{entry}");
        assert_eq!(target.stat().map(|s| s.kind), kind, "{entry}");
        assert_eq!(target.linked_to(), linked_to.map(Path::new), "{entry}");
        let located = held.locate(&name(entry), mode);
        assert_eq!(located.is_ok(), kind.is_some(), "{entry}");
    }
    let through = held.target(&name("dangling"), Follow).map(writing).unwrap();
    let made = through.open_data(Access::Write, Visibility::Secret);
    made.unwrap().write_all(b"made").unwrap();
    assert_eq!(dir.text("dangling"), "made");
    assert_eq!(dir.mode("real/made"), 0o600);
}

/// A link into a folder that is not there is a `NotFound` that says where the
/// link led, whoever walked it; any other error, and a `NotFound` met before
/// a link at the last name, says nothing of one.
#[test]
fn dangling_reads_a_missing_target_folder() {
    let dir = laid(&["l -> missing/folder/f"]);
    let walked = |rel: &str| located_with(&dir.join(rel), Follow).err().unwrap();
    let by_target = dir.entered("").target(&name("l"), Follow).err().unwrap();
    for err in [by_target, walked("l")] {
        assert_eq!(err.kind(), ErrorKind::NotFound);
        assert_eq!(dangling(&err), Some(Path::new("missing/folder/f")));
        let plain = io::Error::from(rustix::io::Errno::NOENT);
        assert_eq!(err.to_string(), plain.to_string(), "the walk's own message");
    }
    let plain = walked("missing/f");
    assert_eq!(plain.kind(), ErrorKind::NotFound);
    assert_eq!(dangling(&plain), None);
}

/// Removal takes a tree with it, a link as the link: what a link leads to is
/// never entered or touched.
#[test]
fn remove_unlinks_links_in_a_tree_and_never_follows_them() {
    let dir = laid(&[
        "keep/file=kept",
        "keep/inner/deep=kept",
        "tree/f=",
        "tree/sub/deeper/h=",
        "tree/to_dir -> ../keep",
        "tree/sub/to_file -> ../../keep/file",
        "tree/dangling -> nowhere",
        "tree/sub/loop -> ../tree",
    ]);
    symlink(dir.join("keep"), dir.join("tree/sub/deeper/absolute")).unwrap();
    remove_tree(dir.named("tree")).unwrap();
    assert!(!dir.join("tree").exists());
    assert_eq!(dir.count("keep"), 2);
    assert_eq!(dir.text("keep/file"), "kept");
    assert_eq!(dir.text("keep/inner/deep"), "kept");
}

/// `remove` is single-entry: a file, link, or empty directory goes; a
/// non-empty directory, an absent name, or the root is refused.
#[test]
fn remove_takes_the_entry_and_refuses_what_is_not_one() {
    let dir = laid(&["f=body", "d/inside=body", "empty/", "to_d -> d"]);
    for gone in ["f", "to_d", "empty"] {
        dir.named(gone).remove().unwrap();
        assert!(std::fs::symlink_metadata(dir.join(gone)).is_err(), "{gone}");
    }
    let remove = |rel: &str| refusal(dir.named(rel).remove());
    assert_eq!(remove("d"), ErrorKind::DirectoryNotEmpty);
    assert_eq!(remove("absent"), ErrorKind::NotFound);
    assert_eq!(dir.text("d/inside"), "body");

    let root = located_with(Path::new("/"), NoFollow).unwrap();
    assert_eq!(refusal(root.present()), ErrorKind::InvalidInput);
    let removed = root.remove_all(|_| -> Result<_, ()> { panic!("the root was entered") });
    let (at, err) = removed.unwrap().unwrap_err();
    assert_eq!(at.as_path(), Path::new("/"));
    assert_eq!(err.kind(), ErrorKind::InvalidInput);
}

/// A removal and a rename are in the directory held, whatever is at its name.
#[test]
fn remove_and_rename_act_in_the_directory_held() {
    let dir = laid(&["d/f=held", "d/g="]);
    let (renamed, removed) = (dir.located("d/f"), dir.located("d/g"));
    dir.rename("d", "moved");
    std::fs::create_dir(dir.join("d")).unwrap();
    std::fs::write(dir.join("d/g"), "decoy").unwrap();

    renamed.rename(&name("h")).unwrap();
    removed.remove().unwrap();
    assert_eq!(
        (dir.text("moved/h").as_str(), dir.count("moved")),
        ("held", 1)
    );
    assert_eq!((dir.text("d/g").as_str(), dir.count("d")), ("decoy", 1));
}

/// A rename lands over what is at the new name, and takes a link as the link.
#[test]
fn rename_replaces() {
    let dir = laid(&[
        "f=new",
        "g=old",
        "elsewhere=untouched",
        "l -> elsewhere",
        "d/",
    ]);
    let rename = |from: &str, to: &str| dir.named(from).rename(&name(to));
    rename("f", "g").unwrap();
    assert!(!dir.join("f").exists());
    assert_eq!(dir.text("g"), "new");
    rename("l", "g").unwrap();
    let link = std::fs::read_link(dir.join("g")).unwrap();
    assert_eq!(link, Path::new("elsewhere"));
    assert_eq!(dir.text("elsewhere"), "untouched");
    rename("d", "e").unwrap();
    assert!(dir.join("e").is_dir() && !dir.join("d").exists());
    assert_eq!(refusal(rename("absent", "x")), ErrorKind::NotFound);
}

/// What a file system that cannot rename without replacing is asked instead.
#[test]
fn a_claimed_name_takes_a_staged_file_at_a_free_name_only() {
    let dir = laid(&["s=new", "taken=old"]);
    let (held, staged) = (
        File::open(&*dir).unwrap(),
        File::open(dir.join("s")).unwrap(),
    );
    let claim = |from: &str, to: &str| claim_then_replace(&held, &staged, &name(from), &name(to));
    assert_eq!(refusal(claim("s", "taken")), ErrorKind::AlreadyExists);
    assert_eq!(
        (dir.text("s"), dir.text("taken")),
        ("new".into(), "old".into())
    );
    assert_eq!(refusal(claim("gone", "free")), ErrorKind::NotFound);
    assert!(!dir.join("free").exists());
    claim("s", "free").unwrap();
    assert_eq!((dir.text("free").as_str(), dir.count(".")), ("new", 2));
}
