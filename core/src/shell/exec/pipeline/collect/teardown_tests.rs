//! Jail teardown folded into a stage's ending.

use super::super::super::record::CommandRecord;
use super::*;
use crate::fact::{Failure, IoOperation, IoSubject, Reason};
use crate::shell::runtime::{Escape, Prov};
use crate::source::{FileId, Span};

/// A frame at a site of its own, so its claim is visible.
fn frame() -> StageFrame {
    StageFrame {
        prov: Prov::Live {
            name: "stage".into(),
            span: Span::new(FileId::DUMMY, 3, 5),
        },
        record: CommandRecord::silent(),
    }
}

fn program_error() -> Error {
    Error::new(Reason::process("tool", Failure::Exited(1)))
}

const TEARDOWN_HINT: &str = "commands left in it may still be running";

fn teardown_failure() -> Error {
    Error::io(
        IoOperation::Write,
        IoSubject::JailCgroup("'/jail'".into()),
        &std::io::ErrorKind::PermissionDenied.into(),
    )
    .with_hint(TEARDOWN_HINT)
}

fn exit() -> Settled<()> {
    Err(Break::Escape(Escape::Exit(3)))
}

fn stop() -> Settled<()> {
    Err(Break::stopped(CancelCause::Interrupted, None))
}

/// `Break` has no equality; its rendering stands in.
fn shown(settled: &Settled<()>) -> String {
    format!("{settled:?}")
}

/// `ending` comes back unchanged under `teardown`, with a frame or without.
fn unchanged(ending: &Settled<()>, teardown: impl Fn() -> Result<(), Error>) {
    let frame = frame();
    for frame in [Some(&frame), None] {
        assert_eq!(
            shown(&with_teardown(ending.clone(), teardown(), frame)),
            shown(ending)
        );
    }
}

#[test]
fn a_clean_teardown_leaves_every_ending_unchanged() {
    for ending in [Ok(()), Err(program_error().into()), exit(), stop()] {
        unchanged(&ending, || Ok(()));
    }
}

#[test]
fn a_failed_teardown_under_success_is_the_failure_claimed_by_the_frame() {
    let claimed_at =
        |frame: Option<&StageFrame>| match with_teardown(Ok(()), Err(teardown_failure()), frame) {
            Err(Break::Error(error)) => {
                assert_eq!(error.describe(), teardown_failure().describe());
                error.prov
            }
            other => panic!("a failed teardown under success is an error: {other:?}"),
        };
    let frame = frame();
    assert_eq!(claimed_at(Some(&frame)), Some(frame.prov.clone()));
    assert_eq!(claimed_at(None), None);
}

#[test]
fn a_failed_teardown_under_an_error_is_its_hint() {
    match with_teardown(
        Err(program_error().into()),
        Err(teardown_failure()),
        Some(&frame()),
    ) {
        Err(Break::Error(error)) => {
            assert_eq!(error.describe(), program_error().describe());
            let hints: [Box<str>; 2] = [teardown_failure().describe().into(), TEARDOWN_HINT.into()];
            assert_eq!(error.hints(), hints);
        }
        other => panic!("the program's error outranks its teardown's: {other:?}"),
    }
}

/// Law 5 keeps the exit or stop; the teardown failure is dropped.
#[test]
fn a_failed_teardown_under_an_exit_or_a_stop_is_dropped() {
    for ending in [exit(), stop()] {
        unchanged(&ending, || Err(teardown_failure()));
    }
}

/// How `observe` ends a stage killed by `cause`, which this collector sent,
/// after its jail's teardown failed.
#[cfg(unix)]
fn observed_after_sending(cause: CancelCause) -> End {
    let shell = crate::test_helper::core_shell();
    let scope = crate::process::DurableRoot::default().child();
    let window = Window {
        started: Instant::now(),
        scope: &scope,
        owned: None,
    };
    let settlement = Settlement {
        name: "tool".into(),
        frame: None,
        denial_pids: None,
    };
    let killed = WaitOutcome::Signaled(crate::process::Signal::new(libc::SIGKILL));
    settlement
        .observe(
            killed,
            Some(cause),
            Err(teardown_failure()),
            Some(cause),
            window,
            &shell,
        )
        .end
}

#[cfg(unix)]
#[test]
fn a_cut_this_collector_sent_reports_its_failed_teardown() {
    match observed_after_sending(CancelCause::ReaderGone) {
        End::Err(error) => assert_eq!(error.describe(), teardown_failure().describe()),
        other => panic!("a cut stage succeeded, so its teardown failure is its own: {other:?}"),
    }
}

#[cfg(unix)]
#[test]
fn a_stop_this_collector_sent_drops_its_failed_teardown() {
    for cause in [
        CancelCause::Interrupted,
        CancelCause::Cancelled,
        CancelCause::TimedOut,
        CancelCause::Terminated,
        CancelCause::Aborted,
    ] {
        match observed_after_sending(cause) {
            End::Ok(_) => {}
            other => panic!("a stop outranks its teardown failure under {cause:?}: {other:?}"),
        }
    }
}

#[cfg(target_os = "linux")]
mod finish {
    use super::*;
    use std::path::Path;

    /// `describe`'s opening for `action` on the jail cgroup at `path`.
    fn opening(action: &str, path: &Path) -> String {
        format!(
            "could not {action} jail cgroup {}: ",
            crate::text::quote_native(path.as_os_str())
        )
    }

    fn assert_opens(error: &Error, opening: &str) {
        assert!(
            error.describe().starts_with(opening),
            "{}",
            error.describe()
        );
    }

    fn assert_kill_failed(error: &Error, path: &Path) {
        assert_opens(error, &opening("write cgroup.kill of", path));
        let hint: Box<str> = TEARDOWN_HINT.into();
        assert_eq!(error.hints(), [hint]);
    }

    #[test]
    fn finish_succeeds_on_a_cgroup_already_gone() {
        let root = tempfile::tempdir().unwrap();
        assert!(JailCgroup::at(root.path().join("gone")).finish().is_ok());
    }

    /// A directory at `cgroup.kill` fails the kill, and leaves the removal
    /// failing too.
    #[test]
    fn finish_reports_a_failed_kill_before_a_failed_removal() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("cgroup.kill")).unwrap();
        let error = JailCgroup::at(root.path().to_owned()).finish().unwrap_err();
        assert_kill_failed(&error, root.path());
    }

    /// An empty directory whose `cgroup.kill` path exceeds `PATH_MAX`: the
    /// kill fails with `ENAMETOOLONG` whoever runs it, and the removal can
    /// succeed.
    fn unkillable(root: &Path) -> std::path::PathBuf {
        const NAME_MAX: usize = 255;
        // The longest path a syscall takes, less its NUL.
        let longest = usize::try_from(libc::PATH_MAX).unwrap() - 1;
        let mut path = root.to_owned();
        while path.as_os_str().len() + "/cgroup.kill".len() <= longest {
            let room = longest - path.as_os_str().len() - "/".len();
            path.push("d".repeat(room.min(NAME_MAX)));
        }
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn finish_removes_after_a_failed_kill() {
        let root = tempfile::tempdir().unwrap();
        let path = unkillable(root.path());
        let error = JailCgroup::at(path.clone()).finish().unwrap_err();
        assert_kill_failed(&error, &path);
        assert!(!path.exists(), "the removal must run after a failed kill");
    }

    /// The kill writes `cgroup.kill` into the plain directory, so `rmdir`
    /// meets `ENOTEMPTY`, not `EBUSY`.
    #[test]
    fn finish_reports_a_failed_removal() {
        let root = tempfile::tempdir().unwrap();
        let error = JailCgroup::at(root.path().to_owned()).finish().unwrap_err();
        assert_eq!(
            std::fs::read_to_string(root.path().join("cgroup.kill")).unwrap(),
            "1"
        );
        assert_opens(&error, &opening("remove", root.path()));
        assert!(error.hints().is_empty(), "{:?}", error.hints());
    }

    #[test]
    fn drained_returns_the_teardown_beside_the_cause() {
        let root = tempfile::tempdir().unwrap();
        let scope = crate::process::DurableRoot::default().child();
        let drain = Drain {
            jail: Some(JailCgroup::at(root.path().to_owned())),
            drains: crate::io::child::Drains::default(),
        };
        let window = Window {
            started: Instant::now(),
            scope: &scope,
            owned: None,
        };
        let (cause, teardown) = drained(drain, Some(CancelCause::Interrupted), window);
        assert_eq!(cause, Some(CancelCause::Interrupted));
        assert_opens(&teardown.unwrap_err(), &opening("remove", root.path()));
    }
}
