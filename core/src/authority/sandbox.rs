//! OS-level confinement for the children a `grant` block spawns.
//!
//! Unix enforces exec restrictions in the kernel as well as in the shell.
//! Landlock renders exclusions by subtracting them from the filesystem tree
//! at launch; Seatbelt renders them directly.

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
compile_error!("ral's sandbox has backends for Linux, macOS and Windows only");

use crate::path::ObjectId;

#[cfg(unix)]
mod carriers;
#[cfg(any(windows, all(test, target_os = "linux")))]
mod carve;
mod diag;
mod launch;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(all(target_os = "linux", any(test, feature = "test-util")))]
pub(crate) use linux::landlock::{BASELINE_ABI, probe_abi};
#[cfg(seccomp)]
pub(crate) use linux::seccomp::confinement_programs;
#[cfg(all(test, seccomp))]
pub(crate) use linux::seccomp::in_child;
#[cfg(target_os = "macos")]
mod macos;
mod projection;
pub(crate) mod reexec;
#[cfg(unix)]
mod warrant;
#[cfg(windows)]
pub(crate) mod windows;

#[cfg(any(unix, test))]
pub(crate) use projection::ExecProjection;
#[cfg(target_os = "macos")]
pub(crate) use projection::RenderedLists;
pub use projection::{FsLists, FsProjection, SandboxProjection};
#[cfg(target_os = "linux")]
pub(crate) use projection::{RenderedFs, RenderedProjection};
pub use reexec::pinned_arg0;

// Command preparation selects one confinement mechanism. The trampoline
// enters the host sandbox through `serve_warrant` before running its payload.
#[cfg(unix)]
pub(crate) use carriers::carriers;
pub(crate) use launch::{Confinement, Image, ProgramLaunch, interpreter_of};
#[cfg(unix)]
pub(crate) use warrant::serve_warrant;

// Read by `shell::exec::command` on a failure that ran under an active OS
// sandbox, for a hint naming the denied path or the refused interpreter.
pub(crate) use diag::denial_hint;
#[cfg(unix)]
pub(crate) use diag::interpreter_hint;
// Read by `start` as a wrapped program begins, for the pids its deny
// lines may name.
#[cfg(target_os = "linux")]
pub(crate) use linux::payload::pids as payload_pids;

/// Whether this platform can withhold the GPU: macOS by absent `IOKit` and
/// Metal rules, Linux by absent device nodes.  An `AppContainer` reaches
/// Direct3D with no capability to withhold, so on Windows a withheld GPU
/// projects as left on and every summary says so.
pub(crate) const WITHHOLDS_GPU: bool = cfg!(unix);

// A backend that renders exec restrictions must refuse them when its kernel support is absent.
#[cfg(target_os = "linux")]
pub(crate) use linux::landlock::RENDERS_EXEC as EXEC_ENFORCED;
#[cfg(target_os = "macos")]
pub(crate) use macos::RENDERS_EXEC as EXEC_ENFORCED;
#[cfg(windows)]
pub(crate) const EXEC_ENFORCED: bool = false;

/// Boot-pinned objects the baseline protects against writes under every grant.
pub(super) fn protected_images() -> Vec<(ObjectId, crate::fact::PinnedBinary)> {
    let images: [Option<(ObjectId, crate::fact::PinnedBinary)>; _] = [
        #[cfg(target_os = "linux")]
        linux::pinned_bwrap()
            .ok()
            .map(|e| (e.object_id(), crate::fact::PinnedBinary::Bwrap)),
        #[cfg(unix)]
        reexec::OWN
            .get()
            .map(|o| (o.object_id(), crate::fact::PinnedBinary::Ral)),
    ];
    images.into_iter().flatten().collect()
}

/// Only the sandbox may authorize opening an object as `Installing`.
#[cfg(any(target_os = "linux", windows))]
pub(crate) struct InstallToken(());

#[cfg(any(target_os = "linux", windows))]
static TOKEN: InstallToken = InstallToken(());

/// Pin this binary and, on Linux, the bwrap envelope, so no session can
/// choose its own launcher.  Idempotent.
pub(crate) fn pin() {
    reexec::pin_self();
    #[cfg(target_os = "linux")]
    linux::pin_bwrap();
}

/// Pin launch binaries and recover stale Windows state before starting the shell.
pub(crate) fn boot() {
    pin();
    #[cfg(windows)]
    windows::session::boot_recover();
}

/// Delete the session's Windows `AppContainer` profiles, leaving capability-keyed ACEs.
/// [`boot`] reclaims tracked state left by interrupted sessions.
pub fn teardown_session() {
    #[cfg(windows)]
    windows::session::teardown();
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    #[cfg(any(target_os = "linux", windows))]
    mod nofollow {
        use crate::authority::sandbox::TOKEN;
        use crate::path::{Dir, Installing, Located, ObjectId, RealPath};
        use crate::test_helper::{real, trace};
        #[cfg(target_os = "linux")]
        use std::fs::File;
        use std::io;

        #[cfg(target_os = "linux")]
        const ELOOP: &str = "too many levels of symbolic links";

        fn hold(position: &RealPath) -> io::Result<Option<Located<Installing>>> {
            position.open_nofollow(&TOKEN)
        }

        fn hold_dir(position: &RealPath) -> io::Result<Option<Dir<Installing>>> {
            position.open_dir_nofollow(&TOKEN)
        }

        /// A directory with a file `f` and a directory `d` in it.
        fn fixture() -> (tempfile::TempDir, RealPath) {
            let tmp = tempfile::tempdir().unwrap();
            std::fs::write(tmp.path().join("f"), b"held").unwrap();
            std::fs::create_dir(tmp.path().join("d")).unwrap();
            let root = real(tmp.path());
            (tmp, root)
        }

        #[test]
        fn an_absent_position_is_none() {
            let (_tmp, root) = fixture();
            let absent = root.as_path().join("absent");
            let child = absent.join("f");
            for path in [absent, child] {
                let position = trace(path);
                assert!(hold(position.real()).unwrap().is_none());
                assert!(hold_dir(position.real()).unwrap().is_none());
            }
        }

        #[test]
        fn a_file_asked_as_a_directory_is_none() {
            let (_tmp, root) = fixture();
            assert!(hold_dir(&real(root.as_path().join("f"))).unwrap().is_none());
            assert!(
                hold_dir(trace(root.as_path().join("f").join("g")).real())
                    .unwrap()
                    .is_none()
            );
        }

        /// The file is held as an `Installing` object of kind `File` that lends
        /// its descriptor; that it reads nothing is `path::handle::object::tests::markers`'.
        #[cfg(target_os = "linux")]
        #[test]
        fn a_file_is_held_as_an_installing_object_lending_its_leaf_fd() {
            use crate::path::Kind;
            let (_tmp, root) = fixture();
            let located = hold(&real(root.as_path().join("f")))
                .unwrap()
                .expect("a file");
            assert_eq!(located.trace().kind(), Some(Kind::File));
            let fd = located.leaf_fd().expect("a held leaf lends its descriptor");
            let lent = File::from(rustix::io::fcntl_dupfd_cloexec(fd, 0).unwrap());
            assert_eq!(
                ObjectId::of(&lent).unwrap(),
                located.trace().last_id(),
                "the descriptor is of the object the walk found"
            );
        }

        /// A directory removed and made again at its name is the new object.
        #[test]
        fn a_recreated_directory_is_its_new_object() {
            let (tmp, root) = fixture();
            let position = real(root.as_path().join("d"));
            let first = hold_dir(&position).unwrap().expect("a directory");
            let first_id = first.trace().last_id();
            drop(first);
            std::fs::rename(tmp.path().join("d"), tmp.path().join("old")).unwrap();
            std::fs::create_dir(tmp.path().join("d")).unwrap();
            let second = hold_dir(&position).unwrap().expect("the new directory");
            assert_ne!(first_id, second.trace().last_id());
            #[cfg(target_os = "linux")]
            let made = File::open(tmp.path().join("d")).unwrap();
            #[cfg(windows)]
            let made = {
                use std::os::windows::fs::OpenOptionsExt;
                use windows_sys::Win32::Storage::FileSystem::{
                    FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
                };

                // `File::open` cannot open a Windows directory. Ask only for
                // attributes, leaving the installing hold's no-delete sharing intact.
                std::fs::OpenOptions::new()
                    .access_mode(FILE_READ_ATTRIBUTES)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                    .open(tmp.path().join("d"))
                    .unwrap()
            };
            assert_eq!(second.trace().last_id(), ObjectId::of(&made).unwrap());
        }

        /// A directory held for installing is held without delete sharing: it
        /// cannot be renamed while the hold lives.
        #[cfg(windows)]
        #[test]
        fn an_installing_directory_is_held_without_delete_sharing() {
            let (tmp, root) = fixture();
            let held = hold_dir(&real(root.as_path().join("d")))
                .unwrap()
                .expect("a directory");
            assert!(std::fs::rename(tmp.path().join("d"), tmp.path().join("e")).is_err());
            drop(held);
            std::fs::rename(tmp.path().join("d"), tmp.path().join("e")).unwrap();
        }

        /// A position whose last component became a link, or with a link on
        /// the way, is refused as `ELOOP` is, not followed and not absent.
        #[cfg(target_os = "linux")]
        #[test]
        fn a_link_in_a_position_refuses_with_eloops_wording() {
            let (tmp, root) = fixture();
            let positions = ["link", "via/g", "via"].map(|name| trace(root.as_path().join(name)));
            std::os::unix::fs::symlink(tmp.path().join("f"), tmp.path().join("link")).unwrap();
            std::os::unix::fs::symlink(tmp.path().join("d"), tmp.path().join("via")).unwrap();
            std::fs::write(tmp.path().join("d").join("g"), b"x").unwrap();
            for position in positions {
                let held = hold(position.real()).err().expect("a link refuses");
                assert_eq!(held.to_string(), ELOOP);
                let held = hold_dir(position.real()).err().expect("a link refuses");
                assert_eq!(held.to_string(), ELOOP);
            }
        }
    }
}
