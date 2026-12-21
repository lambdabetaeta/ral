//! The three addresses, on a real filesystem.

use super::*;
use crate::data::json::Structural;
use crate::fact::OwnJsonCause;
use crate::path::XdgKind;
use std::collections::BTreeMap;

/// A directory of the test's own, which the program keeps as it keeps its
/// state.
fn scratch(tag: &str) -> TestDir {
    OwnDir::for_test(tag).expect("a test directory is made")
}

type Map = Structural<BTreeMap<String, u32>>;

/// What `pairs` hold, as the JSON value tests store.
fn value(pairs: &[(&str, u32)]) -> Map {
    Structural(pairs.iter().map(|&(k, v)| (k.to_owned(), v)).collect())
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
        staged.publish_vacant(|| {}).unwrap_err().kind(),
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
fn rename_dir_vacant_retains_the_source_on_collision() {
    let dir = scratch("rename-dir-vacant");
    dir.create_dir("run").unwrap().append("proof").unwrap();
    dir.create_dir("occupied").unwrap();
    for taken in ["occupied", "run"] {
        assert_eq!(
            dir.rename_dir_vacant("run", taken).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
    }
    dir.rename_dir_vacant("run", "retired").unwrap();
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
    assert!(dir.rename_dir_vacant("run", "retired").is_err());
    assert!(dir.try_stat("retired").unwrap().is_none());
    drop(old);
    dir.rename_dir_vacant("run", "retired").unwrap();
}

#[cfg(unix)]
mod unix {
    use super::*;
    use crate::host::test_support::with_var;
    use crate::path;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    /// `p` as the text an environment variable holds.
    fn text(p: &Path) -> &str {
        path::utf8(p).expect("a test path is UTF-8")
    }

    /// The permission bits of `p`.
    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p)
            .expect("it exists")
            .permissions()
            .mode()
            & 0o777
    }

    /// Restore traversal and cleanup permissions even when an assertion unwinds.
    struct RestorePermissions {
        path: PathBuf,
        permissions: std::fs::Permissions,
    }

    impl RestorePermissions {
        fn restrict(path: &Path, mode: u32) -> Self {
            let restore = Self {
                path: path.to_owned(),
                permissions: std::fs::metadata(path).unwrap().permissions(),
            };
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
            restore
        }
    }

    impl Drop for RestorePermissions {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.path, self.permissions.clone());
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

    #[test]
    fn a_link_at_a_name_is_refused_wherever_the_program_keeps_a_file() {
        let dir = scratch("linked");
        std::fs::write(dir.path().join("target"), "{}").unwrap();
        symlink(dir.path().join("target"), dir.path().join("l")).unwrap();
        assert!(matches!(dir.read("l"), Err(OwnError::Linked(_))));
        assert!(matches!(dir.open("l"), Err(OwnError::Linked(_))));
        assert!(matches!(dir.append("l"), Err(OwnError::Linked(_))));
        assert!(matches!(dir.open_write("l"), Err(OwnError::Linked(_))));
        assert!(matches!(dir.open_update("l"), Err(OwnError::Linked(_))));
        assert!(matches!(
            dir.load::<Structural<u8>>("l"),
            Err(OwnError::Linked(_))
        ));
        assert!(matches!(
            dir.store("l", &Structural(1u8), Visibility::Public),
            Err(OwnError::Linked(_))
        ));
        assert_eq!(
            dir.try_stat("l").unwrap().map(|s| s.kind),
            Some(Kind::Symlink)
        );
        assert_eq!(
            dir.publish("l", b"replacement", Visibility::Private)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("target")).unwrap(),
            "{}",
            "nothing was written through the link"
        );
    }

    #[test]
    fn a_link_to_a_directory_is_no_directory_of_the_programs_own() {
        let dir = scratch("linked-dir");
        std::fs::create_dir(dir.path().join("real")).unwrap();
        symlink(dir.path().join("real"), dir.path().join("l")).unwrap();
        assert!(matches!(dir.dir("l"), Err(OwnError::Linked(_))));
        assert!(matches!(dir.make_dir("l"), Err(OwnError::Linked(_))));
        let message = dir.dir("l").err().unwrap().to_string();
        assert!(message.contains("is a link"), "{message}");
    }

    #[test]
    fn remove_unlinks_a_link_and_never_follows_it() {
        let dir = scratch("remove");
        let outside = dir.make_dir("outside").unwrap();
        std::fs::write(outside.path().join("keep"), "kept").unwrap();
        let tree = dir.make_dir("tree").unwrap();
        std::fs::create_dir(tree.path().join("a")).unwrap();
        std::fs::write(tree.path().join("a").join("f"), "x").unwrap();
        symlink(outside.path(), tree.path().join("l")).unwrap();
        symlink(outside.path(), dir.path().join("top")).unwrap();

        dir.remove("tree").unwrap();
        dir.remove("top").unwrap();
        dir.remove("never-there").unwrap();

        assert!(dir.stat("tree").is_none());
        assert!(dir.stat("top").is_none());
        assert_eq!(
            std::fs::read_to_string(outside.path().join("keep")).unwrap(),
            "kept",
            "what a link led to is not removed"
        );
    }

    #[test]
    fn secret_is_owner_only_over_a_looser_file_and_public_keeps_the_mode() {
        let dir = scratch("modes");
        let file = dir.path().join("f");
        std::fs::write(&file, "old").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();

        dir.store("f", &value(&[("a", 1)]), Visibility::Public)
            .unwrap();
        assert_eq!(mode(&file), 0o640, "a replace keeps the mode");

        dir.store("f", &value(&[("a", 2)]), Visibility::Secret)
            .unwrap();
        assert_eq!(
            mode(&file),
            0o600,
            "a secret is owner-only whatever was there"
        );

        dir.store("s", &value(&[]), Visibility::Secret).unwrap();
        assert_eq!(mode(&dir.path().join("s")), 0o600);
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
    fn a_fresh_file_is_owner_only_under_private() {
        let dir = scratch("fresh-mode");
        let (name, _file) = dir.create_fresh("", ".lock", Visibility::Private).unwrap();
        assert_eq!(mode(&dir.path().join(name)), 0o600);
    }

    #[test]
    fn list_names_each_entry_in_order_with_its_kind() {
        let dir = scratch("list");
        std::fs::write(dir.path().join("b"), "").unwrap();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        symlink(dir.path().join("b"), dir.path().join("c")).unwrap();
        let listed: Vec<(String, Kind)> = dir
            .list()
            .unwrap()
            .into_iter()
            .map(|e| (e.name, e.stat.kind))
            .collect();
        assert_eq!(
            listed,
            [
                ("a".to_owned(), Kind::Dir),
                ("b".to_owned(), Kind::File),
                ("c".to_owned(), Kind::Symlink),
            ]
        );
    }

    #[test]
    fn within_follows_a_link_by_where_it_lands_and_refuses_one_that_leaves_the_root() {
        let root = scratch("within-link");
        let a = root.make_dir("a").unwrap();
        symlink(a.path(), root.path().join("l")).unwrap();
        let beyond = scratch("within-beyond");
        symlink(beyond.path(), root.path().join("out")).unwrap();

        let reached = root.within(&root.path().join("l")).unwrap();
        assert_eq!(
            reached.path(),
            a.path(),
            "reached by its own names, not through the link"
        );
        let left = root.within(&root.path().join("out")).err().unwrap();
        assert!(matches!(left, OwnError::Outside { .. }), "{left}");
    }

    #[test]
    fn within_finds_a_run_reached_through_a_link_above_the_root() {
        let base = scratch("within-above");
        let root = base.make_dir("real").unwrap().make_dir("root").unwrap();
        let deep = root.make_dir("a").unwrap();
        symlink(base.path().join("real"), base.path().join("alias")).unwrap();
        let aliased = base.path().join("alias").join("root");

        let itself = root.within(&aliased).unwrap();
        assert_eq!(itself.path(), root.path());
        let reached = root.within(&aliased.join("a")).unwrap();
        assert_eq!(reached.path(), deep.path());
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

        let (a, steps, again) = with_var("XDG_STATE_HOME", Some(text(first.path())), || {
            let a = OwnDir::xdg("own-test-roots", XdgKind::State).unwrap();
            let steps = path::steps_taken();
            let again = OwnDir::xdg("own-test-roots", XdgKind::State).unwrap();
            (a, steps, again)
        });
        assert_eq!(a.path(), first.path().join("own-test-roots"));
        assert_eq!(path::steps_taken(), steps, "a second call opens nothing");
        assert!(Arc::ptr_eq(&a.0, &again.0), "it is the first call's handle");

        let moved = with_var("XDG_STATE_HOME", Some(text(second.path())), || {
            OwnDir::xdg("own-test-roots", XdgKind::State).unwrap()
        });
        assert_eq!(moved.path(), second.path().join("own-test-roots"));
        assert!(
            !Arc::ptr_eq(&a.0, &moved.0),
            "a host whose base has changed resolves a new root"
        );
    }

    #[test]
    fn xdg_existing_does_not_create_missing_components() {
        let base = scratch("roots-existing-absent");
        with_var(
            "XDG_STATE_HOME",
            Some(text(&base.path().join("absent/child"))),
            || {
                assert!(
                    OwnDir::xdg_existing("own-test-existing", XdgKind::State)
                        .unwrap()
                        .is_none()
                );
                assert!(base.try_stat("absent").unwrap().is_none());
            },
        );
    }

    #[test]
    fn xdg_existing_resolves_retargeted_spelling_without_using_the_cache() {
        let base = scratch("roots-existing-retargeted");
        let first = base.create_dir("first").unwrap();
        let second = base.create_dir("second").unwrap();
        let alias = base.path().join("alias");
        symlink(first.path(), &alias).unwrap();
        let app = "own-test-existing-retargeted";
        with_var("XDG_STATE_HOME", Some(text(&alias)), || {
            let first_app = first.create_dir(app).unwrap();
            let second_app = second.create_dir(app).unwrap();
            let existing = OwnDir::xdg_existing(app, XdgKind::State).unwrap().unwrap();
            let cached = OwnDir::xdg(app, XdgKind::State).unwrap();
            assert!(!Arc::ptr_eq(&existing.0, &cached.0));
            assert_eq!(existing.position(), first_app.position());
            let next = base.path().join("next");
            symlink(second.path(), &next).unwrap();
            std::fs::rename(next, &alias).unwrap();
            let fresh = OwnDir::xdg_existing(app, XdgKind::State).unwrap().unwrap();
            assert_eq!(cached.path(), fresh.path());
            assert_eq!(cached.position(), first_app.position());
            assert_eq!(fresh.position(), second_app.position());
        });
    }

    #[test]
    fn xdg_existing_refuses_a_dangling_app_link() {
        let base = scratch("roots-existing-dangling");
        symlink("missing", base.path().join("app")).unwrap();
        with_var("XDG_STATE_HOME", Some(text(base.path())), || {
            assert!(matches!(
                OwnDir::xdg_existing("app", XdgKind::State),
                Err(OwnError::Dangling { .. })
            ));
            assert!(base.try_stat("missing").unwrap().is_none());
        });
    }

    #[test]
    fn xdg_synced_upgrades_the_cached_held_object_without_rewalking_its_spelling() {
        let base = scratch("roots-synced");
        with_var("XDG_STATE_HOME", Some(text(base.path())), || {
            let cached = OwnDir::xdg("own-test-synced", XdgKind::State).unwrap();
            std::fs::rename(cached.path(), base.path().join("moved")).unwrap();
            let replacement = base.make_dir("replacement").unwrap();
            symlink(replacement.path(), cached.path()).unwrap();
            let steps = path::steps_taken();
            let synced = OwnDir::xdg_synced("own-test-synced", XdgKind::State).unwrap();
            assert!(Arc::ptr_eq(&cached.0, &synced.0));
            assert_eq!(path::steps_taken(), steps, "sync uses held ancestry");
            synced.append("proof").unwrap();
            assert!(base.path().join("moved/proof").exists());
            assert!(!replacement.path().join("proof").exists());
            let again = OwnDir::xdg_synced("own-test-synced", XdgKind::State).unwrap();
            assert!(Arc::ptr_eq(&synced.0, &again.0));
        });
    }

    #[test]
    fn xdg_synced_fresh_and_cached_succeed_below_a_search_only_ancestor() {
        if rustix::process::geteuid().is_root() {
            eprintln!(
                "skip: requires non-root credentials that cannot read or write a mode0111 gate"
            );
            return;
        }
        let base = scratch("roots-synced-search-only");
        let gate = base.make_dir("gate").unwrap();
        let state = gate.make_dir("state").unwrap();
        let _restore = RestorePermissions::restrict(gate.path(), 0o111);
        with_var("XDG_STATE_HOME", Some(text(state.path())), || {
            let fresh = OwnDir::xdg_synced("own-test-search-fresh", XdgKind::State).unwrap();
            assert_eq!(fresh.path(), state.path().join("own-test-search-fresh"));
            fresh.append("proof").unwrap().write_all(b"fresh").unwrap();
            assert_eq!(std::fs::read(fresh.path().join("proof")).unwrap(), b"fresh");

            let cached = OwnDir::xdg("own-test-search-cached", XdgKind::State).unwrap();
            let synced = OwnDir::xdg_synced("own-test-search-cached", XdgKind::State).unwrap();
            assert!(Arc::ptr_eq(&cached.0, &synced.0));
            assert_eq!(synced.path(), state.path().join("own-test-search-cached"));
            synced
                .append("proof")
                .unwrap()
                .write_all(b"cached")
                .unwrap();
            assert_eq!(
                std::fs::read(synced.path().join("proof")).unwrap(),
                b"cached"
            );
        });
    }

    #[test]
    fn xdg_synced_upgrade_fails_to_sync_a_writable_but_unreadable_ancestor() {
        if rustix::process::geteuid().is_root() {
            eprintln!("skip: requires non-root credentials denied read access to a mode0300 gate");
            return;
        }
        let base = scratch("roots-synced-unreadable");
        let gate = base.make_dir("gate").unwrap();
        gate.make_dir("state").unwrap();
        let physical = std::fs::canonicalize(gate.path()).unwrap();
        let alias = base.path().join("alias");
        symlink(gate.path().join("state"), &alias).unwrap();
        let _restore = RestorePermissions::restrict(gate.path(), 0o300);
        with_var("XDG_STATE_HOME", Some(text(&alias)), || {
            let plain = OwnDir::xdg("own-test-unreadable", XdgKind::State).unwrap();
            plain.append("proof").unwrap().write_all(b"plain").unwrap();
            assert_eq!(std::fs::read(plain.path().join("proof")).unwrap(), b"plain");
            let error = OwnDir::xdg_synced("own-test-unreadable", XdgKind::State)
                .err()
                .unwrap();
            assert!(
                sync_refused_at(&error, &physical),
                "the sync names the gate it failed at, not a lexical parent: {error:?}"
            );
        });
    }

    #[test]
    fn xdg_synced_skips_a_search_only_leaf_but_still_syncs_its_writable_parent() {
        if rustix::process::geteuid().is_root() {
            eprintln!(
                "skip: requires non-root credentials subject to directory read/write permissions"
            );
            return;
        }
        let base = scratch("roots-synced-leaf");
        for parent_mode in [0o700, 0o300] {
            let parent = base.make_dir(&format!("parent-{parent_mode:o}")).unwrap();
            let physical = std::fs::canonicalize(parent.path()).unwrap();
            let leaf = parent.make_dir("own-test-leaf").unwrap();
            leaf.append("proof").unwrap().write_all(b"leaf").unwrap();
            let _restore_leaf = RestorePermissions::restrict(leaf.path(), 0o111);
            let _restore_parent = RestorePermissions::restrict(parent.path(), parent_mode);
            with_var("XDG_STATE_HOME", Some(text(parent.path())), || {
                let plain = OwnDir::xdg("own-test-leaf", XdgKind::State).unwrap();
                let result = OwnDir::xdg_synced("own-test-leaf", XdgKind::State);
                if parent_mode == 0o700 {
                    let synced = result.unwrap();
                    assert!(Arc::ptr_eq(&plain.0, &synced.0));
                    assert_eq!(synced.path(), leaf.path());
                    assert_eq!(synced.read("proof").unwrap(), b"leaf");
                } else {
                    let error = result.err().unwrap();
                    assert!(
                        sync_refused_at(&error, &physical),
                        "the sync names the parent, not the skipped leaf: {error:?}"
                    );
                }
            });
        }
    }

    #[test]
    fn a_held_directory_sync_names_its_position_and_keeps_the_os_error_whole() {
        if rustix::process::geteuid().is_root() {
            eprintln!("skip: requires non-root credentials denied read access to a mode0300 gate");
            return;
        }
        let base = scratch("own-sync-unreadable");
        let gate = base.make_dir("gate").unwrap();
        let physical = std::fs::canonicalize(gate.path()).unwrap();
        let _restore = RestorePermissions::restrict(gate.path(), 0o300);
        let own = gate.sync().unwrap_err();
        assert!(sync_refused_at(&own, &physical), "{own:?}");
        let source = std::error::Error::source(&own)
            .and_then(|e| e.downcast_ref::<io::Error>())
            .expect("the OS's error is the source");
        assert!(is_eacces(source), "{source:?}");
        let error = io::Error::from(own);
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        let cause = error
            .get_ref()
            .and_then(|e| e.downcast_ref::<IoCause>())
            .expect("the payload is the portable IoCause");
        assert_eq!(
            cause.context,
            vec![IoContext::Owned {
                act: OwnAct::Sync,
                at: crate::text::quote_native(physical.as_os_str()),
                to: None,
            }]
        );
        assert!(matches!(
            cause.leaf.as_ref(),
            IoLeaf::Os(os)
                if os.kind == crate::fact::IoKind::PermissionDenied && os.raw == Some(libc::EACCES)
        ));
    }

    #[test]
    fn publish_reports_directory_sync_failure_after_installing_the_file() {
        if rustix::process::geteuid().is_root() {
            eprintln!("skip: requires non-root credentials denied read access to a mode0300 gate");
            return;
        }
        let base = scratch("publish-sync-unreadable");
        let gate = base.create_dir("gate").unwrap();
        let physical = std::fs::canonicalize(gate.path()).unwrap();
        let _restore = RestorePermissions::restrict(gate.path(), 0o300);
        let error = gate
            .publish("file", b"contents", Visibility::Private)
            .unwrap_err();
        assert!(sync_refused_at(&error, &physical), "{error:?}");
        assert_eq!(gate.read("file").unwrap(), b"contents");
    }

    #[test]
    fn try_stat_does_not_hide_permission_failures() {
        if rustix::process::geteuid().is_root() {
            eprintln!("skip: requires non-root credentials denied search access");
            return;
        }
        let dir = scratch("try-stat-unsearchable");
        dir.append("file").unwrap();
        let _restore = RestorePermissions::restrict(dir.path(), 0o600);
        assert_eq!(
            dir.try_stat("file").unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn retiring_a_directory_does_not_retarget_its_old_handle() {
        let dir = scratch("retire-held");
        let old = dir.create_dir("run").unwrap();
        dir.rename_dir_vacant("run", "retired").unwrap();
        let fresh = dir.create_dir("run").unwrap();
        old.append("proof").unwrap();
        assert!(fresh.try_stat("proof").unwrap().is_none());
        let retired = dir.dir("retired").unwrap();
        assert!(retired.same_directory(&old));
        assert!(retired.try_stat("proof").unwrap().is_some());
    }

    #[test]
    fn xdg_synced_names_the_gate_whose_sync_failed_after_making_an_entry_in_it() {
        if rustix::process::geteuid().is_root() {
            eprintln!(
                "skip: requires non-root credentials subject to directory read/write permissions"
            );
            return;
        }
        let base = scratch("roots-synced-creation");
        let gate = base.make_dir("gate").unwrap();
        let physical = std::fs::canonicalize(gate.path()).unwrap();
        symlink(gate.path(), base.path().join("alias")).unwrap();
        let state = base.path().join("alias/missing-state");
        let made = gate.path().join("missing-state");
        with_var("XDG_STATE_HOME", Some(text(&state)), || {
            {
                let _restore = RestorePermissions::restrict(gate.path(), 0o111);
                let error = OwnDir::xdg_synced("own-test-creation", XdgKind::State)
                    .err()
                    .unwrap();
                assert!(
                    matches!(&error, OwnError::Io { act: OwnAct::Make, error, .. } if is_eacces(error)),
                    "{error:?}"
                );
            }
            assert!(!made.exists(), "a refused make makes nothing");

            {
                let _restore = RestorePermissions::restrict(gate.path(), 0o300);
                let error = OwnDir::xdg_synced("own-test-creation", XdgKind::State)
                    .err()
                    .unwrap();
                assert!(
                    sync_refused_at(&error, &physical),
                    "the made entry's parent sync names the gate: {error:?}"
                );
            }
            assert!(made.is_dir(), "the entry was made before its sync failed");
            assert!(
                !made.join("own-test-creation").exists(),
                "no descent past it"
            );

            let dir = OwnDir::xdg_synced("own-test-creation", XdgKind::State).unwrap();
            assert_eq!(dir.path(), state.join("own-test-creation"));
            assert!(made.join("own-test-creation").is_dir());
        });
    }

    #[test]
    fn xdg_synced_makes_nested_ancestors_and_keeps_dangling_links_refused() {
        let base = scratch("roots-synced-chain");
        let nested = base.path().join("one/two/three");
        with_var("XDG_STATE_HOME", Some(text(&nested)), || {
            let dir = OwnDir::xdg_synced("own-test-chain", XdgKind::State).unwrap();
            assert_eq!(dir.path(), nested.join("own-test-chain"));
            dir.sync().unwrap();
        });
        symlink(base.path().join("absent"), base.path().join("dangling")).unwrap();
        with_var(
            "XDG_STATE_HOME",
            Some(text(&base.path().join("dangling"))),
            || {
                let error = OwnDir::xdg_synced("own-test-dangling-chain", XdgKind::State)
                    .err()
                    .unwrap();
                assert!(matches!(
                    error,
                    OwnError::Io { error, .. } if error.kind() == io::ErrorKind::NotFound
                ));
            },
        );
        assert!(nested.join("own-test-chain").is_dir());
        assert!(!base.path().join("absent").exists());
        assert!(
            std::fs::symlink_metadata(base.path().join("dangling"))
                .unwrap()
                .is_symlink()
        );
    }

    #[test]
    fn a_root_linked_to_nothing_is_dangling() {
        let base = scratch("root-dangling");
        let missing = base.path().join("elsewhere").join("exarch");
        symlink(&missing, base.path().join("own-test-dangling")).unwrap();
        let err = with_var("XDG_STATE_HOME", Some(text(base.path())), || {
            OwnDir::xdg("own-test-dangling", XdgKind::State).err()
        });
        match err {
            Some(OwnError::Dangling { at, to }) => {
                assert_eq!(at, base.path().join("own-test-dangling"));
                assert_eq!(to, missing);
            }
            other => panic!("expected a dangling link, got {other:?}"),
        }
    }

    #[test]
    fn replace_goes_through_a_file_link_keeping_the_link_and_the_mode() {
        let home = scratch("replace-link");
        let (config, dots) = (home.path().join("config"), home.path().join("dots"));
        std::fs::create_dir_all(config.join("app")).unwrap();
        std::fs::create_dir(&dots).unwrap();
        std::fs::write(dots.join("rc"), "old").unwrap();
        std::fs::set_permissions(dots.join("rc"), std::fs::Permissions::from_mode(0o640)).unwrap();
        symlink(dots.join("rc"), config.join("app").join("rc")).unwrap();

        under_config(&config, || {
            let rc = UserFile::xdg("app", XdgKind::Config, "rc").unwrap();
            assert_eq!(rc.read().unwrap().as_deref(), Some("old"));
            rc.replace("new").unwrap();
            assert_eq!(rc.read().unwrap().as_deref(), Some("new"));
        });

        let link = config.join("app").join("rc");
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::read_link(&link).unwrap(), dots.join("rc"));
        assert_eq!(std::fs::read_to_string(dots.join("rc")).unwrap(), "new");
        assert_eq!(mode(&dots.join("rc")), 0o640);
        let beside: Vec<_> = std::fs::read_dir(&dots)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(beside, ["rc"], "the staged sibling is gone");
    }

    /// A file the link reaches that the user may not write is not replaced,
    /// though its directory is writable, and the error says where to change it.
    #[test]
    fn replace_refuses_a_linked_file_the_user_may_not_write() {
        if rustix::process::geteuid().is_root() {
            eprintln!("skip: root writes every file");
            return;
        }
        let home = scratch("replace-read-only");
        let (config, store) = (home.path().join("config"), home.path().join("store"));
        std::fs::create_dir_all(config.join("app")).unwrap();
        std::fs::create_dir(&store).unwrap();
        std::fs::write(store.join("rc"), "generated").unwrap();
        std::fs::set_permissions(store.join("rc"), std::fs::Permissions::from_mode(0o444)).unwrap();
        symlink(store.join("rc"), config.join("app").join("rc")).unwrap();

        let refused = under_config(&config, || {
            let rc = UserFile::xdg("app", XdgKind::Config, "rc").unwrap();
            rc.replace("new").unwrap_err().to_string()
        });
        assert!(
            refused.contains("change it where it is generated"),
            "{refused}"
        );
        assert_eq!(
            std::fs::read_to_string(store.join("rc")).unwrap(),
            "generated"
        );
    }

    #[test]
    fn replace_makes_the_directory_and_the_file_where_absent() {
        let home = scratch("replace-new");
        let config = home.path().join("config");
        under_config(&config, || {
            let rc = UserFile::xdg("app", XdgKind::Config, "config.ral").unwrap();
            assert_eq!(rc.read().unwrap(), None);
            rc.replace("made").unwrap();
            assert_eq!(rc.read().unwrap().as_deref(), Some("made"));
        });
        assert_eq!(mode(&config.join("app")), 0o700);
    }

    #[test]
    fn replace_makes_the_file_a_dangling_link_names_and_refuses_a_missing_folder() {
        let home = scratch("replace-dangling");
        let (config, dots) = (home.path().join("config"), home.path().join("dots"));
        std::fs::create_dir_all(config.join("app")).unwrap();
        std::fs::create_dir(&dots).unwrap();
        symlink(dots.join("rc"), config.join("app").join("rc")).unwrap();
        let gone = home.path().join("gone").join("rc2");
        symlink(&gone, config.join("app").join("rc2")).unwrap();

        under_config(&config, || {
            let rc = UserFile::xdg("app", XdgKind::Config, "rc").unwrap();
            assert!(matches!(rc.read(), Err(OwnError::Dangling { .. })));
            rc.replace("made").unwrap();
            assert_eq!(rc.read().unwrap().as_deref(), Some("made"));

            let rc2 = UserFile::xdg("app", XdgKind::Config, "rc2").unwrap();
            match rc2.read() {
                Err(OwnError::Dangling { to, .. }) => assert_eq!(to, gone),
                other => panic!("expected a dangling link, got {other:?}"),
            }
            assert!(matches!(rc2.replace("x"), Err(OwnError::Dangling { .. })));
        });

        assert!(
            std::fs::symlink_metadata(config.join("app").join("rc"))
                .unwrap()
                .is_symlink()
        );
        assert_eq!(std::fs::read_to_string(dots.join("rc")).unwrap(), "made");
    }

    #[test]
    fn seed_writes_nothing_over_a_link_dangling_or_not() {
        let home = scratch("seed");
        let config = home.path().join("config");
        let app = config.join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(home.path().join("real"), "theirs").unwrap();
        symlink(home.path().join("real"), app.join("live")).unwrap();
        symlink(home.path().join("nowhere"), app.join("dangling")).unwrap();

        under_config(&config, || {
            let absent = UserFile::xdg("app", XdgKind::Config, "absent").unwrap();
            assert!(absent.seed("first").unwrap());
            assert!(!absent.seed("second").unwrap());
            assert_eq!(absent.read().unwrap().as_deref(), Some("first"));

            let live = UserFile::xdg("app", XdgKind::Config, "live").unwrap();
            assert!(!live.seed("mine").unwrap());
            assert_eq!(live.read().unwrap().as_deref(), Some("theirs"));

            let dangling = UserFile::xdg("app", XdgKind::Config, "dangling").unwrap();
            assert!(!dangling.seed("mine").unwrap());
        });

        assert!(
            std::fs::symlink_metadata(home.path().join("nowhere")).is_err(),
            "a dangling link is the user's: its target is not made"
        );
    }

    #[test]
    fn a_name_the_user_gives_is_never_made_over_anything_there() {
        let dir = scratch("named-create");
        let made = dir.path().join("out.txt");
        let mut file = create_named(&made).unwrap();
        file.write_all(b"exported").unwrap();
        drop(file);
        assert_eq!(read_named(&made).unwrap(), "exported");

        let again = create_named(&made).err().unwrap();
        assert_eq!(again.kind(), io::ErrorKind::AlreadyExists);
        assert!(again.to_string().contains("never overwritten"), "{again}");

        symlink(dir.path().join("nowhere"), dir.path().join("l")).unwrap();
        let linked = create_named(&dir.path().join("l")).err().unwrap();
        assert_eq!(linked.kind(), io::ErrorKind::AlreadyExists);
        assert!(
            !dir.path().join("nowhere").exists(),
            "nothing was made through the link"
        );
    }

    #[test]
    fn a_name_the_user_gives_is_followed_through_its_links() {
        let dir = scratch("named-read");
        std::fs::write(dir.path().join("f"), "text").unwrap();
        std::fs::create_dir(dir.path().join("d")).unwrap();
        symlink(dir.path().join("f"), dir.path().join("lf")).unwrap();
        symlink(dir.path().join("d"), dir.path().join("ld")).unwrap();
        assert_eq!(read_named(&dir.path().join("lf")).unwrap(), "text");
        assert_eq!(kind_named(&dir.path().join("lf")), Some(Kind::File));
        assert_eq!(kind_named(&dir.path().join("ld")), Some(Kind::Dir));
        assert_eq!(kind_named(&dir.path().join("none")), None);
        assert!(open_named(&dir.path().join("none")).is_err());
    }

    #[test]
    fn a_name_the_user_gives_that_is_a_link_to_nothing_is_dangling() {
        let dir = scratch("named-dangling");
        let (link, gone) = (dir.path().join("l"), dir.path().join("gone"));
        symlink(&gone, &link).unwrap();
        for error in [
            read_named(&link).err().unwrap(),
            open_named(&link).err().unwrap(),
        ] {
            match error {
                OwnError::Dangling { at, to } => assert_eq!((at, to), (link.clone(), gone.clone())),
                other => panic!("expected a dangling link, got {other:?}"),
            }
        }
        assert_eq!(kind_named(&link), None);
        assert_eq!(
            read_named(&gone).err().unwrap().kind(),
            io::ErrorKind::NotFound
        );
    }
}

#[test]
fn store_replaces_whole_and_load_reads_it_back() {
    let dir = scratch("store");
    assert!(dir.load::<Map>("state.json").unwrap().is_none());

    dir.store("state.json", &value(&[("a", 1)]), Visibility::Public)
        .unwrap();
    dir.store("state.json", &value(&[("b", 2)]), Visibility::Public)
        .unwrap();
    assert_eq!(
        dir.load::<Map>("state.json").unwrap(),
        Some(value(&[("b", 2)]))
    );
    let names: Vec<String> = dir.list().unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["state.json"], "no staged sibling is left");
}

#[test]
fn load_reports_what_is_not_the_value_and_none_only_for_nothing() {
    let dir = scratch("load");
    assert!(matches!(dir.load::<Structural<u32>>("absent"), Ok(None)));

    dir.store("text", &Structural("not a number"), Visibility::Public)
        .unwrap();
    let wrong = dir.load::<Structural<u32>>("text").err().unwrap();
    let OwnError::Json {
        act,
        at,
        cause: OwnJsonCause::Decode(_),
    } = &wrong
    else {
        panic!("a typed JSON decode failure: {wrong}");
    };
    assert!(matches!(act, OwnAct::Read));
    assert_eq!(at, &dir.path().join("text"));
    assert!(wrong.to_string().contains("as JSON"), "{wrong}");

    dir.make_dir("d").unwrap();
    assert!(
        dir.load::<Structural<u32>>("d").is_err(),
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
    dir.store("a", &Structural(1u8), Visibility::Public)
        .unwrap();
    dir.store("b", &Structural(2u8), Visibility::Public)
        .unwrap();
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
    dir.store("f", &Structural(1u8), Visibility::Public)
        .unwrap();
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
