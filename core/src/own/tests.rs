//! The three addresses, on a real filesystem.

use super::*;
use crate::fact::{OwnJsonCause, PathIoLeaf};
use crate::path::XdgKind;
use std::collections::BTreeMap;

/// A directory of the test's own, which the program keeps as it keeps its
/// state.
fn scratch(tag: &str) -> TestDir {
    OwnDir::for_test(tag).expect("a test directory is made")
}

type Map = BTreeMap<String, u32>;

/// What `pairs` hold, as the JSON value tests store.
fn value(pairs: &[(&str, u32)]) -> Map {
    pairs.iter().map(|&(k, v)| (k.to_owned(), v)).collect()
}

#[test]
fn same_directory_compares_independent_held_objects_not_names_or_allocations() {
    let root = scratch("same-directory");
    let first = root.make_dir("first").unwrap();
    let again = root.dir("first").unwrap();
    let other = root.make_dir("other").unwrap();
    assert!(!Arc::ptr_eq(&first.0, &again.0));
    assert!(first.same_directory(&again));
    assert!(!first.same_directory(&other));
}

#[test]
fn open_update_reads_writes_and_syncs_without_creating_truncating_or_appending() {
    use std::io::{Seek as _, SeekFrom};
    let dir = scratch("open-update");
    dir.append("record").unwrap().write_all(b"before").unwrap();
    let mut file = dir.open_update("record").unwrap();
    let mut text = String::new();
    file.read_to_string(&mut text).unwrap();
    assert_eq!(text, "before");
    file.seek(SeekFrom::Start(0)).unwrap();
    file.write_all(b"B").unwrap();
    file.sync_data().unwrap();
    assert_eq!(dir.read("record").unwrap(), b"Before");
    assert_eq!(
        dir.open_update("missing").unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert!(dir.stat("missing").is_none());
    dir.make_dir("directory").unwrap();
    assert!(dir.open_update("directory").is_err());
}

#[test]
fn only_one_competing_exclusive_directory_create_succeeds() {
    let dir = scratch("create-dir");
    let start = std::sync::Barrier::new(2);
    let create = || {
        start.wait();
        dir.create_dir("run").map_err(|e| e.kind())
    };
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(create);
        let b = scope.spawn(create);
        (a.join().unwrap(), b.join().unwrap())
    });
    let made = match (a, b) {
        (Ok(made), Err(io::ErrorKind::AlreadyExists))
        | (Err(io::ErrorKind::AlreadyExists), Ok(made)) => made,
        results => panic!("one create must win and one must collide: {results:?}"),
    };
    assert!(dir.dir("run").unwrap().same_directory(&made));
}

#[test]
fn try_stat_distinguishes_absence_from_an_invalid_name() {
    let dir = scratch("try-stat");
    assert!(dir.try_stat("absent").unwrap().is_none());
    dir.append("file").unwrap();
    assert_eq!(dir.try_stat("file").unwrap().unwrap().kind, Kind::File);
    assert_eq!(
        dir.try_stat("a/b").unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    // The host's refusal too; no chmod is one on every Unix through a held handle.
    #[cfg(unix)]
    assert_eq!(
        dir.try_stat(&"x".repeat(256)).unwrap_err().kind(),
        io::ErrorKind::InvalidFilename
    );
}

#[test]
fn publish_returns_the_installed_read_write_file_and_never_overwrites() {
    use std::io::{Seek as _, SeekFrom};

    let dir = scratch("publish");
    let mut file = dir.publish("record", b"one", Visibility::Private).unwrap();
    assert_eq!(file.stream_position().unwrap(), 3);
    file.seek(SeekFrom::Start(0)).unwrap();
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"one");
    file.write_all(b" two").unwrap();
    assert_eq!(
        dir.publish("record", b"other", Visibility::Private)
            .unwrap_err()
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(dir.read("record").unwrap(), b"one two");
    assert_eq!(dir.list().unwrap().len(), 1);
}

#[test]
fn publish_beside_takes_the_next_number_and_replaces_nothing() {
    let dir = scratch("publish-beside");
    let keep = |name, bytes: &[u8]| {
        let published = dir.publish_beside(name, bytes, Visibility::Private);
        published.unwrap().0
    };
    for (name, kept) in [
        ("a.tar.gz", ["a.tar.gz", "a.tar 2.gz", "a.tar 3.gz"]),
        ("poster", ["poster", "poster 2", "poster 3"]),
    ] {
        for (bytes, expected) in (0_u8..).zip(kept) {
            assert_eq!(keep(name, &[bytes]), expected);
        }
        for (bytes, at) in (0_u8..).zip(kept) {
            assert_eq!(dir.read(at).unwrap(), [bytes], "{at}");
        }
    }
    assert_eq!(dir.list().unwrap().len(), 6, "no staged sibling is left");
}

#[test]
fn download_saves_beside_what_is_there_in_a_folder_that_is_there() {
    let dir = scratch("download");
    assert_eq!(download(dir.path(), "a.txt", b"one").unwrap(), "a.txt");
    assert_eq!(download(dir.path(), "a.txt", b"two").unwrap(), "a 2.txt");
    assert_eq!(dir.read("a.txt").unwrap(), b"one");
    assert_eq!(dir.read("a 2.txt").unwrap(), b"two");
    let absent = download(&dir.path().join("absent"), "a.txt", b"one");
    assert_eq!(absent.unwrap_err().kind(), io::ErrorKind::NotFound);
    assert!(dir.stat("absent").is_none());
}

#[cfg(windows)]
#[test]
fn a_download_is_marked_as_come_from_elsewhere() {
    let dir = scratch("download-marked");
    let saved = download(dir.path(), "a.txt", b"one").unwrap();
    let stream = dir.path().join(format!("{saved}:Zone.Identifier"));
    let mark = std::fs::read_to_string(stream).unwrap();
    assert_eq!(mark, "[ZoneTransfer]\r\nZoneId=3\r\n");
}

#[test]
fn vacant_publish_refuses_a_name_taken_after_staging() {
    let dir = scratch("publish-contended");
    let name = dir.entry(OwnAct::Make, "record").unwrap();
    let mut staged = dir
        .find(OwnAct::Make, &name)
        .unwrap()
        .stage_vacant(Visibility::Private)
        .unwrap();
    staged.file().write_all(b"staged").unwrap();
    dir.append("record").unwrap().write_all(b"other").unwrap();
    assert_eq!(
        staged.install_vacant().unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(dir.read("record").unwrap(), b"other");
    assert_eq!(
        dir.list().unwrap().len(),
        1,
        "the refused sibling is discarded"
    );
}

#[test]
fn rename_vacant_retains_the_source_on_collision() {
    let dir = scratch("rename-vacant");
    dir.create_dir("run").unwrap().append("proof").unwrap();
    dir.create_dir("occupied").unwrap();
    for taken in ["occupied", "run"] {
        assert_eq!(
            dir.rename_vacant("run", taken).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
    }
    dir.rename_vacant("run", "retired").unwrap();
    assert!(dir.try_stat("run").unwrap().is_none());
    assert!(
        dir.dir("retired")
            .unwrap()
            .try_stat("proof")
            .unwrap()
            .is_some()
    );
    assert!(dir.dir("occupied").unwrap().list().unwrap().is_empty());
}

#[cfg(windows)]
#[test]
fn retiring_a_directory_respects_windows_delete_sharing() {
    let dir = scratch("retire-held");
    let old = dir.create_dir("run").unwrap();
    assert!(dir.rename_vacant("run", "retired").is_err());
    assert!(dir.try_stat("retired").unwrap().is_none());
    drop(old);
    dir.rename_vacant("run", "retired").unwrap();
}

#[cfg(unix)]
mod unix {
    use super::*;
    use crate::host::test_support::with_var;
    use crate::path;
    use std::os::unix::fs::{PermissionsExt, symlink};

    /// `p` as the text an environment variable holds.
    fn text(p: &Path) -> &str {
        path::utf8(p).expect("a test path is UTF-8")
    }

    /// The permission bits of `p`.
    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    /// `p`'s permission bits as they were, restored even when an assertion
    /// unwinds.
    struct Restricted<'a>(&'a Path, u32);

    impl<'a> Restricted<'a> {
        /// `p` held at `mode`; `None` for root, which no mode restricts.
        fn to(p: &'a Path, mode: u32) -> Option<Self> {
            if rustix::process::geteuid().is_root() {
                eprintln!("skip: no mode restricts root");
                return None;
            }
            let was = self::mode(p);
            std::fs::set_permissions(p, PermissionsExt::from_mode(mode)).unwrap();
            Some(Self(p, was))
        }
    }

    impl Drop for Restricted<'_> {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(self.0, PermissionsExt::from_mode(self.1));
        }
    }

    /// Whether `error` is the OS's `EACCES`, kept whole.
    fn is_eacces(error: &io::Error) -> bool {
        error.kind() == io::ErrorKind::PermissionDenied
            && error.raw_os_error() == Some(libc::EACCES)
    }

    /// Whether `error` is a sync refused at `at` with the OS's `EACCES`.
    fn sync_refused_at(error: &OwnError, at: &Path) -> bool {
        matches!(
            error,
            OwnError::Io { act: OwnAct::Sync, at: found, error, .. }
                if found == at && is_eacces(error)
        )
    }

    /// `body`, run while `base` is the host's config base.
    fn under_config<R>(base: &Path, body: impl FnOnce() -> R) -> R {
        with_var("XDG_CONFIG_HOME", Some(text(base)), body)
    }

    /// `body`, run while `base` is the host's state base.
    fn under_state<R>(base: &Path, body: impl FnOnce() -> R) -> R {
        with_var("XDG_STATE_HOME", Some(text(base)), body)
    }

    fn state(app: &'static str) -> OwnDir {
        OwnDir::xdg(app, XdgKind::State).unwrap()
    }

    fn synced(app: &'static str) -> Result<OwnDir, OwnError> {
        OwnDir::xdg_synced(app, XdgKind::State)
    }

    fn config(name: &'static str) -> UserFile {
        UserFile::xdg("app", XdgKind::Config, name).unwrap()
    }

    #[test]
    fn a_link_at_a_name_is_refused_wherever_the_program_keeps_a_file() {
        let dir = scratch("linked");
        std::fs::write(dir.path().join("target"), "{}").unwrap();
        symlink("target", dir.path().join("l")).unwrap();
        for refused in [
            dir.read("l").map(drop),
            dir.open("l").map(drop),
            dir.append("l").map(drop),
            dir.open_write("l").map(drop),
            dir.open_update("l").map(drop),
            dir.load::<u8>("l").map(drop),
            dir.store("l", &1u8, Visibility::Public),
        ] {
            assert!(matches!(refused, Err(OwnError::Linked(_))), "{refused:?}");
        }
        let published = dir.publish("l", b"replacement", Visibility::Private);
        assert_eq!(published.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(dir.stat("l").unwrap().kind, Kind::Symlink);
        assert_eq!(dir.read("target").unwrap(), b"{}");
    }

    #[test]
    fn a_link_to_a_directory_is_no_directory_of_the_programs_own() {
        let dir = scratch("linked-dir");
        dir.make_dir("real").unwrap();
        symlink("real", dir.path().join("l")).unwrap();
        for refused in [dir.dir("l"), dir.make_dir("l")] {
            assert!(matches!(refused, Err(OwnError::Linked(_))));
        }
    }

    #[test]
    fn remove_unlinks_a_link_and_never_follows_it() {
        let dir = scratch("remove");
        let outside = dir.make_dir("outside").unwrap();
        outside.append("keep").unwrap();
        let tree = dir.make_dir("tree").unwrap();
        tree.make_dir("a").unwrap().append("f").unwrap();
        symlink(outside.path(), tree.path().join("l")).unwrap();
        symlink(outside.path(), dir.path().join("top")).unwrap();

        for name in ["tree", "top", "never-there"] {
            dir.remove(name).unwrap();
            assert!(dir.stat(name).is_none(), "{name}");
        }
        assert!(outside.stat("keep").is_some());
    }

    /// A replace keeps the mode, and a secret is owner-only whatever was there.
    #[test]
    fn secret_is_owner_only_over_a_looser_file_and_public_keeps_the_mode() {
        let dir = scratch("modes");
        let file = dir.path().join("f");
        dir.append("f").unwrap();
        std::fs::set_permissions(&file, PermissionsExt::from_mode(0o640)).unwrap();
        for (visibility, kept) in [(Visibility::Public, 0o640), (Visibility::Secret, 0o600)] {
            dir.store("f", &value(&[("a", 1)]), visibility).unwrap();
            assert_eq!(mode(&file), kept, "{visibility:?}");
        }
        dir.store("s", &value(&[]), Visibility::Secret).unwrap();
        let (name, _file) = dir.create_fresh("", ".lock", Visibility::Private).unwrap();
        for fresh in ["s", &name] {
            assert_eq!(mode(&dir.path().join(fresh)), 0o600, "{fresh}");
        }
    }

    #[test]
    fn a_directory_is_made_owner_only_and_made_again_idempotently() {
        let dir = scratch("make-dir");
        let made = dir.make_dir("x").unwrap();
        assert_eq!(mode(made.path()), 0o700);
        assert_eq!(made.path(), dir.path().join("x"));
        let again = dir.make_dir("x").unwrap();
        assert_eq!(again.path(), made.path());
        assert_eq!(dir.stat("x").map(|s| s.kind), Some(Kind::Dir));
    }

    #[test]
    fn list_names_each_entry_in_order_with_its_kind() {
        let dir = scratch("list");
        dir.append("b").unwrap();
        dir.make_dir("a").unwrap();
        symlink("b", dir.path().join("c")).unwrap();
        let entries = dir.list().unwrap();
        let listed: Vec<_> = (entries.iter())
            .map(|e| (e.name.as_str(), e.stat.kind))
            .collect();
        let expected = [("a", Kind::Dir), ("b", Kind::File), ("c", Kind::Symlink)];
        assert_eq!(listed, expected);
    }

    /// A link is followed by where it lands: a run beneath the root is reached
    /// by its own names, through a link in the root or one above it, and one
    /// that leaves the root is refused.
    #[test]
    fn within_follows_a_link_by_where_it_lands_and_refuses_one_that_leaves_the_root() {
        let base = scratch("within-link");
        let root = base.make_dir("real").unwrap().make_dir("root").unwrap();
        let a = root.make_dir("a").unwrap();
        symlink(a.path(), root.path().join("l")).unwrap();
        symlink("..", root.path().join("out")).unwrap();
        symlink("real", base.path().join("alias")).unwrap();
        let aliased = base.path().join("alias/root");

        for (named, reached) in [
            (root.path().join("l"), &a),
            (aliased.join("a"), &a),
            (aliased, &root),
        ] {
            assert_eq!(root.within(&named).unwrap().path(), reached.path());
        }
        let left = root.within(&root.path().join("out"));
        assert!(matches!(left, Err(OwnError::Outside { .. })));
    }

    #[test]
    fn within_refuses_a_stale_root_and_a_replacement_between_walk_and_descent() {
        let base = scratch("within-replaced");
        let root = base.make_dir("root").unwrap();
        std::fs::rename(root.path(), base.path().join("original")).unwrap();
        base.make_dir("root").unwrap();
        let error = root.within(root.path()).err().unwrap();
        assert!(error.to_string().contains("directory changed"));

        let root = base.make_dir("fresh").unwrap();
        let session = root.make_dir("session").unwrap();
        let held_root = root.clone();
        BEFORE_WITHIN_DESCENT.with(|hook| {
            hook.set(Some(Box::new(move || {
                held_root.rename("session", "original-session").unwrap();
                held_root.make_dir("session").unwrap();
            })));
        });
        let error = root.within(session.path()).err().unwrap();
        assert!(error.to_string().contains("directory changed"));
        assert!(!root.dir("session").unwrap().same_directory(&session));
    }

    #[test]
    fn open_update_refuses_special_files_before_data_open() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt as _;

        let dir = scratch("open-update-special");
        let fifo = CString::new(dir.path().join("fifo").as_os_str().as_bytes()).unwrap();
        // SAFETY: fifo is a live, NUL-terminated path; mkfifo retains no pointer.
        let result = unsafe { libc::mkfifo(fifo.as_ptr(), libc::S_IRUSR | libc::S_IWUSR) };
        assert_eq!(
            result,
            0,
            "create test FIFO: {}",
            io::Error::last_os_error()
        );
        assert_eq!(
            dir.open_update("fifo").unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        // Keep bind short regardless of TMPDIR, and rename on the same filesystem.
        let short = tempfile::tempdir_in("/tmp").unwrap();
        let socket_dir = root(short.path()).unwrap().make_dir("tested").unwrap();
        let socket = short.path().join("socket");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        std::fs::rename(&socket, socket_dir.path().join("socket")).unwrap();
        assert_eq!(
            socket_dir.open_update("socket").unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn roots_are_resolved_once_for_each_base() {
        let (first, second) = (scratch("roots-a"), scratch("roots-b"));
        let app = "own-test-roots";
        under_state(first.path(), || {
            let a = state(app);
            assert_eq!(a.path(), first.path().join(app));
            let steps = path::steps_taken();
            assert!(Arc::ptr_eq(&a.0, &state(app).0), "it is the first handle");
            assert_eq!(path::steps_taken(), steps, "a second call opens nothing");
        });
        let moved = under_state(second.path(), || state(app));
        assert_eq!(moved.path(), second.path().join(app));
    }

    #[test]
    fn xdg_existing_neither_creates_what_is_missing_nor_follows_a_dangling_link() {
        let base = scratch("roots-existing");
        symlink("missing", base.path().join("app")).unwrap();
        under_state(&base.path().join("absent/child"), || {
            let existing = OwnDir::xdg_existing("app", XdgKind::State).unwrap();
            assert!(existing.is_none());
        });
        under_state(base.path(), || {
            let existing = OwnDir::xdg_existing("app", XdgKind::State);
            assert!(matches!(existing, Err(OwnError::Dangling { .. })));
        });
        assert_eq!(base.list().unwrap().len(), 1, "only the link is there");
    }

    #[test]
    fn xdg_existing_resolves_retargeted_spelling_without_using_the_cache() {
        let base = scratch("roots-existing-retargeted");
        let app = "own-test-existing-retargeted";
        let [first, second] = ["first", "second"].map(|name| {
            let target = base.create_dir(name).unwrap();
            target.create_dir(app).unwrap()
        });
        let alias = base.path().join("alias");
        symlink("first", &alias).unwrap();
        under_state(&alias, || {
            let existing = || OwnDir::xdg_existing(app, XdgKind::State).unwrap().unwrap();
            let (before, cached) = (existing(), state(app));
            assert!(!Arc::ptr_eq(&before.0, &cached.0));
            assert!(before.same_directory(&first));
            std::fs::remove_file(&alias).unwrap();
            symlink("second", &alias).unwrap();
            assert!(existing().same_directory(&second));
            assert!(cached.same_directory(&first));
        });
    }

    #[test]
    fn xdg_synced_upgrades_the_cached_held_object_without_rewalking_its_spelling() {
        let base = scratch("roots-synced");
        let app = "own-test-synced";
        under_state(base.path(), || {
            let cached = state(app);
            base.rename(app, "moved").unwrap();
            let replacement = base.make_dir("replacement").unwrap();
            symlink(replacement.path(), cached.path()).unwrap();
            let steps = path::steps_taken();
            for _ in 0..2 {
                let synced = synced(app).unwrap();
                assert!(Arc::ptr_eq(&cached.0, &synced.0));
            }
            assert_eq!(path::steps_taken(), steps, "sync uses held ancestry");
        });
    }

    #[test]
    fn xdg_synced_fresh_and_cached_succeed_below_a_search_only_ancestor() {
        let base = scratch("roots-synced-search-only");
        let gate = base.make_dir("gate").unwrap();
        let state = gate.make_dir("state").unwrap();
        let Some(_restricted) = Restricted::to(gate.path(), 0o111) else {
            return;
        };
        under_state(state.path(), || {
            let fresh = synced("own-test-search-fresh").unwrap();
            assert_eq!(fresh.path(), state.path().join("own-test-search-fresh"));
            fresh.append("proof").unwrap();
            let cached = self::state("own-test-search-cached");
            let synced = synced("own-test-search-cached").unwrap();
            assert!(Arc::ptr_eq(&cached.0, &synced.0));
        });
    }

    /// The sync names the gate it failed at, not a lexical parent.
    #[test]
    fn xdg_synced_upgrade_fails_to_sync_a_writable_but_unreadable_ancestor() {
        let base = scratch("roots-synced-unreadable");
        let gate = base.make_dir("gate").unwrap();
        gate.make_dir("state").unwrap();
        let alias = base.path().join("alias");
        symlink("gate/state", &alias).unwrap();
        let Some(_restricted) = Restricted::to(gate.path(), 0o300) else {
            return;
        };
        under_state(&alias, || {
            state("own-test-unreadable").append("proof").unwrap();
            let error = synced("own-test-unreadable").err().unwrap();
            assert!(
                sync_refused_at(&error, gate.position().as_path()),
                "{error:?}"
            );
        });
    }

    #[test]
    fn xdg_synced_skips_a_search_only_leaf_but_still_syncs_its_writable_parent() {
        let base = scratch("roots-synced-leaf");
        for parent_mode in [0o700, 0o300] {
            let parent = base.make_dir(&format!("parent-{parent_mode:o}")).unwrap();
            let leaf = parent.make_dir("own-test-leaf").unwrap();
            let Some(_leaf) = Restricted::to(leaf.path(), 0o111) else {
                return;
            };
            let _parent = Restricted::to(parent.path(), parent_mode);
            under_state(parent.path(), || {
                let plain = state("own-test-leaf");
                match synced("own-test-leaf") {
                    Ok(synced) => {
                        assert_eq!(parent_mode, 0o700);
                        assert!(Arc::ptr_eq(&plain.0, &synced.0));
                    }
                    Err(error) => {
                        assert_eq!(parent_mode, 0o300);
                        let at = parent.position().as_path();
                        assert!(sync_refused_at(&error, at), "{error:?}");
                    }
                }
            });
        }
    }

    #[test]
    fn a_held_directory_sync_names_its_position_and_keeps_the_os_error_whole() {
        let base = scratch("own-sync-unreadable");
        let gate = base.make_dir("gate").unwrap();
        let Some(_restricted) = Restricted::to(gate.path(), 0o300) else {
            return;
        };
        let at = gate.position().as_path();
        let own = gate.sync().unwrap_err();
        assert!(sync_refused_at(&own, at), "{own:?}");
        let cause = crate::io::failure(&io::Error::from(own));
        assert_eq!(
            cause.context,
            [IoContext::Owned {
                act: OwnAct::Sync,
                at: crate::text::quote_native(at.as_os_str()),
                to: None,
            }]
        );
        assert!(matches!(
            cause.leaf.as_ref(),
            IoLeaf::Os(os)
                if os.kind == crate::fact::IoKind::PermissionDenied && os.raw == Some(libc::EACCES)
        ));

        // A publish whose directory sync fails has installed its file.
        let published = gate.publish("file", b"contents", Visibility::Private);
        assert!(sync_refused_at(&published.unwrap_err(), at));
        assert_eq!(gate.read("file").unwrap(), b"contents");
    }

    #[test]
    fn retiring_a_directory_does_not_retarget_its_old_handle() {
        let dir = scratch("retire-held");
        let old = dir.create_dir("run").unwrap();
        dir.rename_vacant("run", "retired").unwrap();
        let fresh = dir.create_dir("run").unwrap();
        old.append("proof").unwrap();
        assert!(fresh.try_stat("proof").unwrap().is_none());
        let retired = dir.dir("retired").unwrap();
        assert!(retired.same_directory(&old));
        assert!(retired.try_stat("proof").unwrap().is_some());
    }

    /// The made entry's parent sync names the gate, and nothing is made past a
    /// failed sync.
    #[test]
    fn xdg_synced_names_the_gate_whose_sync_failed_after_making_an_entry_in_it() {
        let base = scratch("roots-synced-creation");
        let gate = base.make_dir("gate").unwrap();
        symlink(gate.path(), base.path().join("alias")).unwrap();
        let state = base.path().join("alias/missing-state");
        let app = "own-test-creation";
        under_state(&state, || {
            let Some(restricted) = Restricted::to(gate.path(), 0o111) else {
                return;
            };
            let error = synced(app).err().unwrap();
            assert!(
                matches!(&error, OwnError::Io { act: OwnAct::Make, error, .. } if is_eacces(error)),
                "{error:?}"
            );
            drop(restricted);
            assert!(gate.stat("missing-state").is_none());

            let restricted = Restricted::to(gate.path(), 0o300);
            let error = synced(app).err().unwrap();
            assert!(
                sync_refused_at(&error, gate.position().as_path()),
                "{error:?}"
            );
            drop(restricted);
            let made = gate.dir("missing-state").expect("made before the sync");
            assert!(made.stat(app).is_none(), "no descent past it");

            assert_eq!(synced(app).unwrap().path(), state.join(app));
            assert!(made.stat(app).is_some());
        });
    }

    #[test]
    fn xdg_synced_makes_nested_ancestors_and_keeps_dangling_links_refused() {
        let base = scratch("roots-synced-chain");
        let nested = base.path().join("one/two/three");
        under_state(&nested, || {
            let dir = synced("own-test-chain").unwrap();
            assert_eq!(dir.path(), nested.join("own-test-chain"));
            dir.sync().unwrap();
        });
        symlink("absent", base.path().join("dangling")).unwrap();
        under_state(&base.path().join("dangling"), || {
            let error = synced("own-test-dangling-chain").err().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::NotFound);
        });
        assert!(base.stat("absent").is_none());
        assert_eq!(base.stat("dangling").unwrap().kind, Kind::Symlink);
    }

    #[test]
    fn a_root_linked_to_nothing_is_dangling() {
        let base = scratch("root-dangling");
        let app = "own-test-dangling";
        let missing = base.path().join("elsewhere/exarch");
        let link = base.path().join(app);
        symlink(&missing, &link).unwrap();
        let refused = under_state(base.path(), || OwnDir::xdg(app, XdgKind::State));
        assert!(matches!(
            refused,
            Err(OwnError::Dangling { at, to }) if (&at, &to) == (&link, &missing)
        ));
    }

    /// A home with `config/app/` and a `dots/` its links lead to.
    fn home(tag: &str) -> (TestDir, OwnDir, OwnDir) {
        let home = scratch(tag);
        let config = home.make_dir("config").unwrap();
        let (app, dots) = (
            config.make_dir("app").unwrap(),
            home.make_dir("dots").unwrap(),
        );
        (home, app, dots)
    }

    /// Replaced through its link, and staged beside the file the link reaches.
    #[test]
    fn replace_goes_through_a_file_link_keeping_the_link_and_the_mode() {
        let (home, app, dots) = home("replace-link");
        let rc = dots.path().join("rc");
        std::fs::write(&rc, "old").unwrap();
        std::fs::set_permissions(&rc, PermissionsExt::from_mode(0o640)).unwrap();
        symlink(&rc, app.path().join("rc")).unwrap();
        under_config(&home.path().join("config"), || {
            assert_eq!(config("rc").read().unwrap().as_deref(), Some("old"));
            config("rc").replace("new").unwrap();
            assert_eq!(config("rc").read().unwrap().as_deref(), Some("new"));
        });
        assert_eq!(app.stat("rc").unwrap().kind, Kind::Symlink);
        assert_eq!(dots.read("rc").unwrap(), b"new");
        assert_eq!(mode(&rc), 0o640);
        assert_eq!(dots.list().unwrap().len(), 1, "no staged sibling is left");
    }

    /// A file the link reaches that the user may not write is not replaced,
    /// though its directory is writable, and the error says where to change it.
    #[test]
    fn replace_refuses_a_linked_file_the_user_may_not_write() {
        let (home, app, dots) = home("replace-read-only");
        let rc = dots.path().join("rc");
        std::fs::write(&rc, "generated").unwrap();
        symlink(&rc, app.path().join("rc")).unwrap();
        let Some(_restricted) = Restricted::to(&rc, 0o444) else {
            return;
        };
        let refused = under_config(&home.path().join("config"), || config("rc").replace("new"));
        let refused = refused.unwrap_err().to_string();
        assert!(
            refused.contains("change it where it is generated"),
            "{refused}"
        );
        assert_eq!(dots.read("rc").unwrap(), b"generated");
    }

    #[test]
    fn replace_makes_the_directory_and_the_file_where_absent() {
        let home = scratch("replace-new");
        under_config(&home.path().join("config"), || {
            let rc = config("config.ral");
            assert_eq!(rc.read().unwrap(), None);
            rc.replace("made").unwrap();
            assert_eq!(rc.read().unwrap().as_deref(), Some("made"));
        });
        assert_eq!(mode(&home.path().join("config/app")), 0o700);
    }

    #[test]
    fn replace_makes_the_file_a_dangling_link_names_and_refuses_a_missing_folder() {
        let (home, app, dots) = home("replace-dangling");
        let gone = home.path().join("gone/rc2");
        symlink(dots.path().join("rc"), app.path().join("rc")).unwrap();
        symlink(&gone, app.path().join("rc2")).unwrap();
        under_config(&home.path().join("config"), || {
            let dangling = config("rc").read();
            assert!(matches!(dangling, Err(OwnError::Dangling { .. })));
            config("rc").replace("made").unwrap();
            for refused in [config("rc2").read().map(drop), config("rc2").replace("x")] {
                assert!(matches!(refused, Err(OwnError::Dangling { to, .. }) if to == gone));
            }
        });
        assert_eq!(app.stat("rc").unwrap().kind, Kind::Symlink);
        assert_eq!(dots.read("rc").unwrap(), b"made");
    }

    /// A dangling link is the user's: its target is not made.
    #[test]
    fn seed_writes_nothing_over_a_link_dangling_or_not() {
        let (home, app, dots) = home("seed");
        std::fs::write(dots.path().join("real"), "theirs").unwrap();
        symlink(dots.path().join("real"), app.path().join("live")).unwrap();
        symlink(dots.path().join("nowhere"), app.path().join("dangling")).unwrap();
        under_config(&home.path().join("config"), || {
            for (name, seeded) in [
                ("absent", true),
                ("absent", false),
                ("live", false),
                ("dangling", false),
            ] {
                assert_eq!(config(name).seed("mine").unwrap(), seeded, "{name}");
            }
            assert_eq!(config("absent").read().unwrap().as_deref(), Some("mine"));
        });
        assert_eq!(dots.read("real").unwrap(), b"theirs");
        assert!(dots.stat("nowhere").is_none());
    }

    #[test]
    fn a_name_the_user_gives_is_never_made_over_anything_there() {
        let dir = scratch("named-create");
        symlink("nowhere", dir.path().join("l")).unwrap();
        let mut file = create_named(&dir.path().join("out")).unwrap();
        file.write_all(b"exported").unwrap();
        for taken in ["out", "l"] {
            let refused = create_named(&dir.path().join(taken)).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
            assert!(refused.to_string().contains("never overwritten"));
        }
        assert_eq!(dir.read("out").unwrap(), b"exported");
        assert!(
            dir.stat("nowhere").is_none(),
            "nothing is made through a link"
        );
    }

    #[test]
    fn a_download_does_not_write_through_a_link_at_its_name() {
        let dir = scratch("download-link");
        symlink("nowhere", dir.path().join("l")).unwrap();
        assert_eq!(download(dir.path(), "l", b"saved").unwrap(), "l 2");
        assert_eq!(dir.stat("l").unwrap().kind, Kind::Symlink);
        assert!(dir.stat("nowhere").is_none());
    }

    #[test]
    fn a_download_that_is_in_place_is_no_failure_where_its_folder_cannot_be_synced() {
        let dir = scratch("download-unsynced");
        let _unreadable = Restricted::to(dir.path(), 0o300);
        assert_eq!(download(dir.path(), "a.txt", b"one").unwrap(), "a.txt");
    }

    #[test]
    fn a_name_the_user_gives_is_followed_through_its_links() {
        let dir = scratch("named-read");
        let at = |name: &str| dir.path().join(name);
        std::fs::write(at("f"), "text").unwrap();
        std::fs::create_dir(at("d")).unwrap();
        for (link, target) in [("lf", "f"), ("ld", "d"), ("l", "gone")] {
            symlink(at(target), at(link)).unwrap();
        }
        let (real, text) = read_named_source(&at("lf")).unwrap();
        assert_eq!((real.name(), text.as_str()), (Some("f"), "text"));
        for (name, kind) in [
            ("lf", Some(Kind::File)),
            ("ld", Some(Kind::Dir)),
            ("l", None),
        ] {
            assert_eq!(kind_named(&at(name)), kind, "{name}");
        }
        for refused in [
            read_named(&at("l")).map(drop),
            open_named(&at("l")).map(drop),
        ] {
            assert!(matches!(
                refused,
                Err(OwnError::Dangling { at: link, to }) if (&link, &to) == (&at("l"), &at("gone"))
            ));
        }
        let absent = read_named(&at("gone")).unwrap_err();
        assert_eq!(absent.kind(), io::ErrorKind::NotFound);
    }
}

#[test]
fn store_replaces_whole_and_load_reads_it_back() {
    let dir = scratch("store");
    assert!(dir.load::<Map>("s").unwrap().is_none());
    for stored in [value(&[("a", 1)]), value(&[("b", 2)])] {
        dir.store("s", &stored, Visibility::Public).unwrap();
        assert_eq!(dir.load::<Map>("s").unwrap(), Some(stored));
    }
    assert_eq!(dir.list().unwrap().len(), 1, "no staged sibling is left");
}

#[test]
fn load_reports_what_is_not_the_value_and_none_only_for_nothing() {
    let dir = scratch("load");
    dir.append("text").unwrap().write_all(b"\"no\"").unwrap();
    dir.append("cut").unwrap().write_all(b"{").unwrap();
    dir.make_dir("d").unwrap();
    let load = |name| dir.load::<u32>(name);
    assert!(matches!(load("absent"), Ok(None)));
    let wrong = load("text").unwrap_err();
    assert!(wrong.to_string().contains("as JSON"), "{wrong}");
    assert!(matches!(
        wrong,
        OwnError::Json { act: OwnAct::Read, at, cause: OwnJsonCause::Decode(_) }
            if at == dir.path().join("text")
    ));
    assert!(matches!(
        load("cut"),
        Err(OwnError::Json {
            cause: OwnJsonCause::Syntax(_),
            ..
        })
    ));
    assert!(
        load("d").is_err(),
        "a directory is no value, and no nothing"
    );
}

#[test]
fn append_lands_each_write_whole_at_the_end_whoever_else_appends() {
    let dir = scratch("append");
    let (mut a, mut b) = (dir.append("log").unwrap(), dir.append("log").unwrap());
    a.write_all(b"one\n").unwrap();
    b.write_all(b"two\n").unwrap();
    a.write_all(b"three\n").unwrap();
    assert_eq!(dir.read("log").unwrap(), b"one\ntwo\nthree\n");
}

#[test]
fn open_write_makes_where_absent_and_never_truncates() {
    let dir = scratch("open-write");
    let mut lock = dir.open_write("run.lock").unwrap();
    lock.write_all(b"abc").unwrap();
    drop(lock);
    let again = dir.open_write("run.lock").unwrap();
    assert_eq!(dir.read("run.lock").unwrap(), b"abc");
    again.set_len(1).unwrap();
    assert_eq!(dir.read("run.lock").unwrap(), b"a");
}

#[test]
fn create_fresh_invents_a_name_and_makes_the_file() {
    let dir = scratch("fresh");
    let (name, mut file) = dir
        .create_fresh("frame-", ".json", Visibility::Public)
        .unwrap();
    let invented = name
        .strip_prefix("frame-")
        .and_then(|rest| rest.strip_suffix(".json"));
    assert!(
        invented.is_some_and(|s| s.len() == 16 && s.chars().all(|c| c.is_ascii_alphanumeric())),
        "{name}"
    );
    file.write_all(b"x").unwrap();
    assert_eq!(dir.read(&name).unwrap(), b"x");
    let (other, _) = dir
        .create_fresh("frame-", ".json", Visibility::Public)
        .unwrap();
    assert_ne!(name, other);
    assert!(dir.create_fresh("a/", "", Visibility::Public).is_err());
}

#[test]
fn rename_replaces_whatever_is_at_the_new_name() {
    let dir = scratch("rename");
    dir.store("a", &1u8, Visibility::Public).unwrap();
    dir.store("b", &2u8, Visibility::Public).unwrap();
    dir.rename("a", "b").unwrap();
    assert_eq!(dir.read("b").unwrap(), b"1");
    assert!(dir.stat("a").is_none());
    let missing = dir.rename("a", "c").err().unwrap();
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
}

#[test]
fn a_name_is_one_entry() {
    let dir = scratch("names");
    for name in ["", ".", "..", "a/b", "../x"] {
        assert_eq!(
            dir.read(name).err().map(|e| e.kind()),
            Some(io::ErrorKind::InvalidInput),
            "{name:?}"
        );
    }
    assert!(dir.make_dir("a/b").is_err());
}

#[test]
fn a_directory_that_is_no_directory_is_not_one() {
    let dir = scratch("not-dir");
    dir.store("f", &1u8, Visibility::Public).unwrap();
    assert_eq!(
        dir.dir("f").err().map(|e| e.kind()),
        Some(io::ErrorKind::NotADirectory)
    );
    assert_eq!(
        dir.dir("absent").err().map(|e| e.kind()),
        Some(io::ErrorKind::NotFound)
    );
}

#[test]
fn within_reaches_a_descendant_by_its_names_and_refuses_the_rest() {
    let root = scratch("within");
    let deep = root.make_dir("a").unwrap().make_dir("b").unwrap();

    let reached = root.within(&root.path().join("a").join("b")).unwrap();
    assert_eq!(reached.path(), deep.path());
    let folded = root.within(&root.path().join("a/../a/b")).unwrap();
    assert_eq!(folded.path(), deep.path());
    let itself = root.within(root.path()).unwrap();
    assert_eq!(itself.path(), root.path());

    let outside = root.within(&crate::host::temp_dir()).err().unwrap();
    assert!(matches!(outside, OwnError::Outside { .. }), "{outside}");
    assert!(outside.to_string().contains("move it there"), "{outside}");
    let escaped = root.within(&root.path().join("a/../..")).err().unwrap();
    assert!(matches!(escaped, OwnError::Outside { .. }), "{escaped}");

    let absent = root
        .within(&root.path().join("a").join("nope"))
        .err()
        .unwrap();
    assert_eq!(absent.kind(), io::ErrorKind::NotFound);
}

#[test]
fn an_error_says_what_to_do() {
    let state = OwnError::NoXdgBaseDir(XdgKind::State).to_string();
    assert!(
        state.contains("XDG_STATE_HOME") && state.contains("set HOME"),
        "{state}"
    );
    assert_eq!(
        OwnError::NoXdgBaseDir(XdgKind::State).kind(),
        io::ErrorKind::NotFound
    );

    let dangling = OwnError::Dangling {
        at: PathBuf::from("/h/.config/ral/rc"),
        to: PathBuf::from("/h/dotfiles/ral/rc"),
    };
    assert!(
        dangling.to_string().contains("is a link to")
            && dangling.to_string().contains("restore it"),
        "{dangling}"
    );

    let read_only = OwnError::Io {
        act: OwnAct::Write,
        at: PathBuf::from("/h/.config/exarch/config.ral"),
        to: Some(PathBuf::from("/nix/store/x-config.ral")),
        error: io::ErrorKind::ReadOnlyFilesystem.into(),
    };
    let sentence = read_only.to_string();
    assert!(
        sentence.contains("it is a link to \"/nix/store/x-config.ral\"")
            && sentence.contains("change it where it is generated"),
        "{sentence}"
    );

    let as_io = io::Error::from(OwnError::Linked(PathBuf::from("/s/oauth.json")));
    assert_eq!(as_io.kind(), io::ErrorKind::InvalidInput);
    assert!(
        OwnError::Linked(PathBuf::from("/s/oauth.json"))
            .to_string()
            .contains("is a link")
    );
}

/// An error of the program's own is its own leaf, and the OS's keeps its
/// cause under what was attempted, through `io::Error` too.
#[test]
fn an_own_error_projects_whole_through_an_io_error() {
    let linked = io::Error::from(OwnError::Linked("link".into()));
    assert!(matches!(
        *crate::io::failure(&linked).leaf,
        IoLeaf::Owned(OwnLeaf::Linked(_))
    ));
    let error = OwnError::Io {
        act: OwnAct::Write,
        at: "link".into(),
        to: Some("target".into()),
        error: io::Error::other(PathIoLeaf::NotHeld),
    };
    let cause = crate::io::failure(&io::Error::from(error));
    assert_eq!(*cause.leaf, IoLeaf::Path(PathIoLeaf::NotHeld));
    assert_eq!(
        cause.context,
        [IoContext::Owned {
            act: OwnAct::Write,
            at: crate::text::quote_native(OsStr::new("link")),
            to: Some(crate::text::quote_native(OsStr::new("target")))
        }]
    );
}
