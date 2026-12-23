use super::*;
use crate::process::{ChildHandle, Launch, LeaderGroup, StdioSpec};
use crate::test_helper::terminal::{self, Checkpoint, Mode, PrivatePty};
use rustix::termios::{LocalModes, tcgetattr, tcgetpgrp, tcsetpgrp};
#[cfg(target_os = "linux")]
use rustix::termios::{OptionalActions, tcsetattr};

/// On drop, kill the group before reaping its leader.
struct ModeChild(Option<ChildHandle>);

impl ModeChild {
    fn spawn(pty: &PrivatePty, script: &str) -> (Self, Checkpoint) {
        let (observer, child_end) = terminal::checkpoints().unwrap();
        let mut launch = Launch::new("/bin/sh");
        launch
            .args(["-c", script])
            .stdin(StdioSpec::from_owned(pty.slave().try_clone().unwrap()))
            .stdout(StdioSpec::from_owned(std::os::fd::OwnedFd::from(child_end)))
            .stderr(StdioSpec::Inherit);
        let spawned = launch
            .spawn_leader(&SessionScope::default().child())
            .expect("spawn a private mode-changing group");
        (Self(Some(spawned.child)), observer)
    }

    fn group(&self) -> LeaderGroup<'_> {
        self.0
            .as_ref()
            .expect("a stopped child leads no group")
            .leader_group()
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.0.take() {
            child.leader_group().kill();
            let _ = child.kill();
            child.reap().expect("reap the killed mode-changing child");
        }
    }
}

impl Drop for ModeChild {
    fn drop(&mut self) {
        self.stop();
    }
}

fn successful_loan(pty: &PrivatePty, foreign_foreground: bool) {
    let before = pty.cooked_modes();
    let helper_group = rustix::process::getpgrp();
    let mut prior = if foreign_foreground {
        let (child, mut ready) =
            ModeChild::spawn(pty, "set -e; printf R; IFS= read -r release <&1");
        ready.expect(b'R').unwrap();
        // The fixture blocks SIGTTOU on this helper thread. The captured
        // foreground belongs to a live child, not the helper's own group.
        tcsetpgrp(pty.slave(), child.group().label().as_pid()).unwrap();
        assert_ne!(child.group().label().as_pid(), helper_group);
        Some((child, ready))
    } else {
        None
    };
    let captured_foreground = tcgetpgrp(pty.slave()).unwrap();
    let home = SessionScope::default().child();
    let snapshot = capture_terminal(pty.slave().try_clone().unwrap(), &home);
    let terminal; // Drop the child before restoring, including on panic.
    let (mut child, mut checkpoint) = ModeChild::spawn(
        pty,
        "set -e; printf R; IFS= read -r release <&1; \
         stty -echo -icanon; printf M; IFS= read -r release <&1",
    );
    checkpoint.expect(b'R').unwrap();
    terminal = snapshot
        .lend(child.group())
        .unwrap_or_else(|(_, error)| panic!("terminal loan refused: {error}"));
    assert_eq!(
        tcgetpgrp(pty.slave()).unwrap(),
        child.group().label().as_pid()
    );
    checkpoint.release_line().unwrap();
    checkpoint.expect(b'M').unwrap();
    let changed = tcgetattr(pty.slave()).unwrap();
    assert!(
        !changed
            .local_modes
            .intersects(LocalModes::ECHO | LocalModes::ICANON)
    );
    child.stop();
    terminal.reclaim(None);
    assert_eq!(tcgetpgrp(pty.slave()).unwrap(), captured_foreground);
    terminal::assert_modes(&tcgetattr(pty.slave()).unwrap(), &before);
    assert_eq!(home.cause(), None);
    if let Some((prior, _checkpoint)) = &mut prior {
        // Stop naming the prior group's ID before its leader can be reaped.
        tcsetpgrp(pty.slave(), helper_group).unwrap();
        prior.stop();
    }
}

#[test]
fn a_successful_loan_restores_modes_and_foreground() {
    terminal::isolated(
        "process::terminal::loan::tests::unix::a_successful_loan_restores_modes_and_foreground",
        Mode::Controlling,
        |pty| successful_loan(pty, false),
    );
}

#[test]
fn a_successful_loan_restores_a_foreground_other_than_the_helpers_group() {
    terminal::isolated(
        "process::terminal::loan::tests::unix::a_successful_loan_restores_a_foreground_other_than_the_helpers_group",
        Mode::Controlling,
        |pty| successful_loan(pty, true),
    );
}

/// The child took the foreground before its `execve` failed.
#[test]
fn a_program_that_cannot_start_leaves_the_terminal_to_ral() {
    terminal::isolated(
        "process::terminal::loan::tests::unix::a_program_that_cannot_start_leaves_the_terminal_to_ral",
        Mode::Controlling,
        |pty| {
            let home = SessionScope::default().child();
            let snapshot = capture_terminal(pty.slave().try_clone().unwrap(), &home);
            let started = Launch::new("/ral-no-such-program-exists")
                .spawn(crate::process::Placement::Tenant(snapshot), &home);
            assert!(started.is_err());
            assert_eq!(tcgetpgrp(pty.slave()).unwrap(), rustix::process::getpgrp());
        },
    );
}

#[test]
fn lending_the_terminal_resumes_a_group_stopped_before_the_loan() {
    terminal::isolated(
        "process::terminal::loan::tests::unix::lending_the_terminal_resumes_a_group_stopped_before_the_loan",
        Mode::Controlling,
        |pty| {
            use rustix::process::{WaitId, WaitIdOptions, waitid};
            use std::time::{Duration, Instant};

            let home = SessionScope::default().child();
            let snapshot = capture_terminal(pty.slave().try_clone().unwrap(), &home);
            let terminal;
            let (mut child, mut checkpoint) = ModeChild::spawn(
                pty,
                "set -e; (kill -STOP 0; printf R) & wait; IFS= read -r release <&1",
            );
            let deadline = Instant::now() + terminal::WAIT;
            loop {
                if waitid(
                    WaitId::Pid(child.group().label().as_pid()),
                    WaitIdOptions::STOPPED | WaitIdOptions::NOHANG,
                )
                .unwrap()
                .is_some()
                {
                    break;
                }
                assert!(Instant::now() < deadline, "child group never stopped");
                std::thread::sleep(Duration::from_millis(1));
            }
            terminal = snapshot
                .lend(child.group())
                .unwrap_or_else(|(_, error)| panic!("terminal loan refused: {error}"));
            checkpoint.expect(b'R').unwrap();
            child.stop();
            terminal.reclaim(None);
            assert_eq!(home.cause(), None);
        },
    );
}

#[test]
fn a_refused_loan_retains_the_snapshot_until_the_child_is_reaped() {
    terminal::isolated(
        "process::terminal::loan::tests::unix::a_refused_loan_retains_the_snapshot_until_the_child_is_reaped",
        Mode::NonControlling,
        |pty| {
            let before = pty.cooked_modes();
            let home = SessionScope::default().child();
            let mut retained = Some(capture_terminal(pty.slave().try_clone().unwrap(), &home));
            let (mut child, mut checkpoint) = ModeChild::spawn(
                pty,
                "set -e; stty -echo; printf A; IFS= read -r release <&1; \
                 stty -icanon; printf B; IFS= read -r release <&1",
            );
            checkpoint.expect(b'A').unwrap();
            let first = tcgetattr(pty.slave()).unwrap();
            assert!(!first.local_modes.contains(LocalModes::ECHO));
            assert!(first.local_modes.contains(LocalModes::ICANON));
            let error = match retained.take().unwrap().lend(child.group()) {
                Err((snapshot, error)) => {
                    retained = Some(snapshot);
                    error
                }
                Ok(terminal) => {
                    child.stop();
                    drop(terminal);
                    panic!("a non-controlling PTY cannot hand off foreground");
                }
            };
            assert_eq!(error.raw_os_error(), Some(libc::ENOTTY));
            terminal::assert_modes(&tcgetattr(pty.slave()).unwrap(), &first);
            checkpoint.release_line().unwrap();
            checkpoint.expect(b'B').unwrap();
            let second = tcgetattr(pty.slave()).unwrap();
            assert!(
                !second
                    .local_modes
                    .intersects(LocalModes::ECHO | LocalModes::ICANON)
            );
            // A further write happened after refusal; nothing restored early.
            child.stop();
            terminal::assert_modes(&tcgetattr(pty.slave()).unwrap(), &second);
            drop(retained);
            terminal::assert_modes(&tcgetattr(pty.slave()).unwrap(), &before);
            assert_eq!(home.cause(), None);
        },
    );
}

#[cfg(target_os = "linux")]
#[test]
fn modes_only_guard_restores_modes_without_cancelling_the_run() {
    terminal::isolated(
        "process::terminal::loan::tests::unix::modes_only_guard_restores_modes_without_cancelling_the_run",
        Mode::Controlling,
        |pty| {
            let before = pty.cooked_modes();
            let foreground = tcgetpgrp(pty.slave()).unwrap();
            let home = SessionScope::default().child();
            let mut terminal = capture_terminal(pty.slave().try_clone().unwrap(), &home).guard();
            assert!(matches!(terminal.0, RestoreTerminal::Modes(_)));
            let mut changed = before.clone();
            changed.make_raw();
            tcsetattr(pty.slave(), OptionalActions::Now, &changed).unwrap();
            terminal.hear(Signal::new(libc::SIGINT));
            assert_eq!(terminal.reported_cause(), None);
            assert_eq!(home.cause(), None);
            terminal.reclaim(Some(Signal::new(libc::SIGQUIT)));
            assert_eq!(home.cause(), None);
            assert_eq!(tcgetpgrp(pty.slave()).unwrap(), foreground);
            terminal::assert_modes(&tcgetattr(pty.slave()).unwrap(), &before);
        },
    );
}
