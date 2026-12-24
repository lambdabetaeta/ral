//! What the engine of a guest, its other threads and its children may do once
//! it has shed root. Each case sheds it in a helper process of its own.

use super::*;
use crate::process::domain::tests::{Delegated, control, delegated_root, pid};
use crate::process::jail::{self, Identity, Network};
use crate::process::{Launch, Ownership, Placement, SessionScope, Signal, StdioSpec, WaitOutcome};
use crate::shell::evaluator::run_source;
use crate::shell::runtime::Break;
use guest_abi::layout::GUEST_ID;
use std::io;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::Duration;

/// A file of `text`, with this mode and owner.
fn file(dir: &Path, name: &str, text: &str, mode: u32, owner: u32) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    std::fs::set_permissions(&path, PermissionsExt::from_mode(mode)).unwrap();
    std::os::unix::fs::chown(&path, Some(owner), Some(owner)).unwrap();
    path
}

/// A directory that anyone may change, and root alone removes ([`removed`]).
fn shared() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), PermissionsExt::from_mode(0o777)).unwrap();
    dir
}

fn removed(dir: tempfile::TempDir) {
    as_root(|| dir.close()).unwrap();
}

/// The calling thread's ids and effective capabilities, and whether it opens
/// `secret`.
fn seen(secret: &Path) -> (String, bool) {
    let status = std::fs::read_to_string("/proc/thread-self/status").unwrap();
    let field = |name: &str| {
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        line.expect("a status field").trim().replace('\t', " ")
    };
    let ids = format!("{}; {}; {}", field("Uid:"), field("Gid:"), field("Groups:"));
    let capable = u64::from_str_radix(&field("CapEff:"), 16).unwrap() != 0;
    let opens = std::fs::File::open(secret).is_ok();
    assert_eq!(opens, capable, "{ids}");
    (ids, opens)
}

fn worker() -> (String, bool) {
    let g = GUEST_ID;
    // The fourth is what the kernel judges files by.
    (format!("{ENGINE_ID} {g} 0 {g}; {g} {g} {g} {g}; "), false)
}

#[test]
fn root_comes_back_to_one_thread_for_one_act() {
    if delegated_root().is_none() {
        return;
    }
    crate::isolated!(root_comes_back_to_one_thread_for_one_act, || {
        let dir = shared();
        let secret = file(dir.path(), "secret", "root's", 0o600, 0);
        let (ask, asked) = channel::<()>();
        let (answer, answered) = channel();
        // Older than the shedding, which must reach it.
        std::thread::spawn({
            let secret = secret.clone();
            move || {
                for () in asked {
                    answer.send(seen(&secret)).unwrap();
                }
            }
        });
        let other = || {
            ask.send(()).unwrap();
            answered.recv().unwrap()
        };
        assert!(other().1);

        shed().unwrap();
        assert_eq!((seen(&secret), other()), (worker(), worker()));
        as_root(|| {
            let (ids, opens) = seen(&secret);
            assert!(
                ids.starts_with(&format!("{ENGINE_ID} 0 0 0; ")) && opens,
                "{ids}"
            );
            assert_eq!(other(), worker());
            as_root(|| Ok::<_, Errno>(()))?;
            assert!(seen(&secret).1, "an inner act leaves the outer one root");
            Ok::<_, Errno>(())
        })
        .unwrap();
        assert_eq!(seen(&secret), worker());

        let panicked = std::panic::catch_unwind(|| {
            as_root(|| -> Result<(), Errno> { panic!("an act that panics") })
        });
        assert!(panicked.is_err());
        assert_eq!(seen(&secret), worker());
        removed(dir);
    });
}

#[test]
fn a_thread_that_cannot_give_root_up_ends_the_process() {
    use seccompiler::{
        SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter, SeccompRule,
    };
    use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
    if delegated_root().is_none() {
        return;
    }
    crate::isolated!(a_thread_that_cannot_give_root_up_ends_the_process, || {
        let to_worker = SeccompCondition::new(
            1,
            SeccompCmpArgLen::Dword,
            SeccompCmpOp::Eq,
            GUEST_ID.into(),
        );
        let rule = SeccompRule::new(vec![to_worker.unwrap()]).unwrap();
        let filter = SeccompFilter::new(
            [(libc::SYS_setresuid, vec![rule])].into(),
            SeccompAction::Allow,
            SeccompAction::Errno(libc::EPERM.cast_unsigned()),
            std::env::consts::ARCH.try_into().unwrap(),
        );
        let program: seccompiler::BpfProgram = filter.unwrap().try_into().unwrap();
        let mut command = std::process::Command::new("/bin/true");
        // SAFETY: this helper has one busy thread, so no lock is held at the fork.
        unsafe {
            command.pre_exec(move || {
                shed()?;
                as_root(|| {
                    seccompiler::apply_filter(&program).map_err(|_| io::ErrorKind::Other.into())
                })
            });
        }
        let ended = command.status().unwrap();
        assert_eq!(ended.signal(), Some(libc::SIGABRT), "{ended}");
    });
}

/// `script`, to be run by a child of the engine.
fn script(script: &str) -> Launch {
    let mut launch = Launch::new("/bin/sh");
    launch.args(["-c", script]);
    launch
}

/// [`script`] in the jail, offline.
fn jailed(identity: Identity, text: &str) -> Launch {
    let mut launch = script(text);
    launch
        .apply_guest_jail(
            jail::guest().unwrap(),
            identity,
            Ownership::Kept,
            Network::Isolated,
            crate::authority::sandbox::confinement_programs().unwrap(),
            "sh".into(),
        )
        .unwrap();
    launch
}

/// The lines that `launch` prints, their blanks made single.
fn lines(launch: Launch) -> Vec<String> {
    let out = launch.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    let words = |line: &str| line.split_whitespace().collect::<Vec<_>>().join(" ");
    text.lines().map(words).collect()
}

#[test]
fn no_child_of_the_engine_holds_the_saved_root() {
    if delegated_root().is_none() {
        return;
    }
    crate::isolated!(no_child_of_the_engine_holds_the_saved_root, || {
        let tree = Delegated::open("children").unwrap();
        tree.install();
        let network = std::fs::read_link("/proc/self/ns/net").unwrap();
        let ids = |uid: u32, gid: u32| {
            [("Uid:", uid), ("Gid:", gid)].map(|(name, id)| format!("{name} {id} {id} {id} {id}"))
        };
        for (identity, id, gid) in [
            (None, ENGINE_ID, GUEST_ID),
            (Some(Identity::Work), GUEST_ID, GUEST_ID),
            (Some(Identity::Root), 0, 0),
        ] {
            let says = "cat /proc/self/status; readlink /proc/self/ns/net";
            let status = lines(match identity {
                Some(identity) => jailed(identity, says),
                None => script(says),
            });
            assert!(
                ids(id, gid).iter().all(|line| status.contains(line)),
                "{status:?}"
            );
            assert!(status.contains(&"Groups:".to_owned()), "{status:?}");
            let shared = status.last().map(Path::new) == Some(&network);
            assert_eq!(shared, identity.is_none(), "{status:?}");
            for set in ["CapPrm:", "CapEff:"] {
                let none = status.contains(&format!("{set} 0000000000000000"));
                assert_eq!(none, id != 0, "{identity:?}: {status:?}");
            }
        }
    });
}

/// In a session of its own, where the kernel lets root alone resume root's.
#[test]
fn an_install_is_resumed_and_told_to_end_as_any_command() {
    if delegated_root().is_none() {
        return;
    }
    crate::isolated!(an_install_is_resumed_and_told_to_end_as_any_command, || {
        let tree = Delegated::open("signals").unwrap();
        tree.install();
        let scope = SessionScope::default().child();
        let (mut ours, theirs) = control();
        let stops = "trap 'exit 3' TERM; kill -STOP 0; echo $$ >&0; read -r never <&0";
        let mut launch = jailed(Identity::Root, stops);
        launch.stdin(StdioSpec::from_owned(theirs));
        let spawned = launch.spawn(Placement::NewSession, &scope).unwrap();
        let (tx, ended) = channel();
        let watch = spawned.child.into_watch(tx, std::convert::identity);
        assert_eq!(
            pid(&mut ours),
            watch.leader_group().label().as_raw().unsigned_abs()
        );
        watch.leader_group().signal(Signal::new(libc::SIGTERM));
        let outcome = ended.recv_timeout(Duration::from_secs(10));
        drop(spawned.domain);
        watch.reap().unwrap();
        assert_eq!(outcome, Ok(WaitOutcome::Exited(3)));
    });
}

/// By uid alone, with no Landlock scope around the command.
#[test]
fn no_command_may_signal_the_engine() {
    use std::os::unix::process::CommandExt as _;
    if delegated_root().is_none() {
        return;
    }
    crate::isolated!(no_command_may_signal_the_engine, || {
        shed().unwrap();
        for (id, reaches) in [(GUEST_ID, false), (ENGINE_ID, true)] {
            let mut command = std::process::Command::new("/bin/sh");
            command.args(["-c", "kill -0 $PPID"]);
            // SAFETY: two system calls on integers.
            unsafe {
                command.pre_exec(move || {
                    if libc::setresuid(0, 0, 0) < 0 || libc::setresuid(id, id, id) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            assert_eq!(command.status().unwrap().success(), reaches, "{id}");
        }
    });
}

#[test]
fn ral_opens_in_a_guest_what_a_command_could_open() {
    if delegated_root().is_none() {
        return;
    }
    crate::isolated!(ral_opens_in_a_guest_what_a_command_could_open, || {
        let dir = shared();
        let at = |name: &str| dir.path().join(name);
        file(dir.path(), "secret", "root's", 0o600, 0);
        file(dir.path(), "shown", "root's", 0o644, 0);
        file(dir.path(), "mine", "old\n", 0o640, GUEST_ID);
        std::fs::create_dir(at("sticky")).unwrap();
        std::fs::set_permissions(at("sticky"), PermissionsExt::from_mode(0o1777)).unwrap();
        file(&at("sticky"), "open", "root's", 0o666, 0);
        std::env::set_current_dir(dir.path()).unwrap();
        let tree = Delegated::open("opens").unwrap();
        tree.install();
        crate::process::seal();
        let mut shell = crate::test_helper::fresh_shell();
        let mut ran = |src: &str| match run_source(src, &mut shell) {
            Ok(_) => None,
            Err(Break::Error(error)) => Some(error.to_string()),
            Err(why) => panic!("{src}: {why:?}"),
        };

        for src in [
            "/bin/cat < secret",
            "from-string < secret",
            "to-string x > secret",
            "to-string x >> secret",
            "to-string x > shown",
            "to-string x >> shown",
            "/bin/echo x >~ shown",
            "from-string < /proc/self/mem",
            "to-string x >> /proc/self/mem",
        ] {
            let refused = ran(src).expect(src);
            let name = src.split(' ').next_back().unwrap();
            assert!(
                refused.contains(name) && refused.contains("permission denied"),
                "{src}: {refused}"
            );
        }
        // Writable, but no `rename` replaces a stranger's file here.
        assert!(ran("to-string x > sticky/open").is_some());
        assert_eq!(std::fs::read_dir(at("sticky")).unwrap().count(), 1);
        for name in ["secret", "shown", "sticky/open"] {
            let text = as_root(|| std::fs::read_to_string(at(name))).unwrap();
            assert_eq!(text, "root's", "{name}");
        }

        for (src, text) in [
            ("to-string new > mine", "new"),
            ("/bin/echo more >> mine", "newmore\n"),
            ("/bin/echo last > made", "last\n"),
            (
                "grant [exec: [allow: [`absolute /bin/cat]]] { /bin/cat mine | /bin/cat } > made",
                "newmore\n",
            ),
        ] {
            assert_eq!(ran(src), None);
            let name = src.split(' ').next_back().unwrap();
            assert_eq!(std::fs::read_to_string(at(name)).unwrap(), text, "{src}");
            assert_eq!(at(name).metadata().unwrap().uid(), GUEST_ID, "{src}");
        }
        assert_eq!(at("mine").metadata().unwrap().mode() & 0o777, 0o640);

        for src in [
            "with-temp-file { |f| /bin/sh -c 'echo x > \"$1\" && rm \"$1\"' sh $f }",
            "with-temp-dir { |d| /bin/sh -c 'touch \"$1/x\" && rm \"$1/x\" && rmdir \"$1\"' sh $d }",
        ] {
            assert_eq!(ran(src), None);
        }
        assert!(tree.leaves().is_empty(), "every command's leaf is removed");
        removed(dir);
    });
}
