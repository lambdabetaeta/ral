//! An owning pipeline keeps its group joinable with an anchor. A nested
//! pipeline joins its enclosing stage's group.
//!
//! On Unix, the anchor reports signals delivered to the group, which excludes
//! the shell. If the group is lent the terminal, they are its keys. On Windows,
//! the group is a Job Object.

use super::collect::Event;
use crate::process::group::Joined;
use crate::process::{
    Group, GroupHandle, KeyWatcher, Membership, Scope, Spawned, TerminalGuard, TerminalSnapshot,
    Unstarted,
};
use crate::shell::runtime::{Break, Error, Settled};
#[cfg(unix)]
use std::sync::Arc;
use std::sync::mpsc::Sender;

/// Group lifecycle for one pipeline.
pub(super) enum PipelineGroup {
    /// The group handle keeps the anchor unreaped to pin the group ID.
    Owns(AnchorProcess),
    /// Membership inherited from the enclosing stage.
    Joins(Membership),
}

impl PipelineGroup {
    /// Start the anchor before lending the terminal. On Unix, wait for the
    /// readiness byte before handover.
    pub(super) fn prepare(
        tx: Sender<Event>,
        snapshot: Option<TerminalSnapshot>,
        terminal_withheld: bool,
    ) -> Settled<(Self, TerminalGuard)> {
        let key_watcher = snapshot.as_ref().map(TerminalSnapshot::key_watcher);
        let anchor = AnchorProcess::spawn(tx, key_watcher, terminal_withheld)?;
        let terminal = match snapshot {
            None => TerminalGuard::default(),
            Some(snapshot) => match snapshot.lend(anchor.child.leader_group()) {
                Ok(terminal) => terminal,
                Err((snapshot, error)) => {
                    // Restore terminal modes before returning the refusal.
                    drop(snapshot);
                    let leader = anchor.child.leader_group();
                    return Err(crate::process::launch::handover_refused(leader, &error).into());
                }
            },
        };
        Ok((Self::Owns(anchor), terminal))
    }

    pub(super) const fn joining(membership: Membership) -> Self {
        Self::Joins(membership)
    }

    /// Retain the owning pipeline's stage scope through nested membership.
    #[cfg_attr(windows, allow(clippy::let_and_return))]
    pub(super) fn membership(&self, stage: &Scope) -> Membership {
        match self {
            Self::Owns(anchor) => {
                let membership = Membership::new(anchor.joined(), stage.clone());
                #[cfg(unix)]
                let membership =
                    membership.with_terminal_withheld(anchor.terminal_withheld.clone());
                membership
            }
            Self::Joins(membership) => membership.clone(),
        }
    }

    pub(super) fn group(&self) -> Group {
        match self {
            Self::Owns(_) => Group::Owns,
            Self::Joins(membership) => Group::Joins(membership.clone()),
        }
    }

    /// The group this collector may signal as a unit.
    pub(super) fn owned(&self) -> Option<GroupHandle> {
        match self {
            Self::Owns(anchor) => Some(anchor.group()),
            Self::Joins(_) => None,
        }
    }

    /// End the anchor, after which every report it made has been heard.
    pub(super) fn end_anchor(&mut self) {
        if let Self::Owns(anchor) = self {
            anchor.end();
        }
    }
}

/// Wait for all Job members, including descendants. Kill the Job once if
/// `scope` is cancelled.
#[cfg(windows)]
pub(super) fn drain_job(job: &GroupHandle, scope: &Scope) {
    let mut killed = false;
    while !job.drained_within(crate::process::POLL_SLICE) {
        if !killed && scope.is_cancelled() {
            job.kill();
            killed = true;
        }
    }
}

pub(super) struct AnchorProcess {
    /// Reaped when the anchor and its group handles release the watch.
    #[cfg(unix)]
    child: Arc<crate::process::Watch>,
    #[cfg(windows)]
    child: crate::process::ChildHandle,
    /// Closing this pipe lets the anchor exit.
    release: Option<os_pipe::PipeWriter>,
    /// The terminal that the group's programs are to give up.
    #[cfg(unix)]
    terminal_withheld: Option<Arc<crate::io::terminal::ControllingTerminal>>,
    /// Reads one signal byte at a time from the anchor's stdout.
    #[cfg(unix)]
    report_thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(unix)]
fn anchor_death(_: crate::process::WaitOutcome) -> Event {
    Event::AnchorDied
}

#[allow(clippy::needless_pass_by_value, reason = "named for `map_err`")]
fn anchor_error(operation: crate::fact::IoOperation, e: std::io::Error) -> Error {
    Error::io(operation, crate::fact::IoSubject::PipelineAnchor, &e)
}

/// Kill and reap the anchor on failure before registration.
#[cfg(unix)]
fn discard(child: &mut crate::process::ChildHandle) {
    let _ = child.kill();
    let _ = child.reap();
}

impl AnchorProcess {
    /// The report reader and reaper watch start before a stage can join the group.
    #[cfg_attr(windows, allow(clippy::needless_pass_by_value))]
    fn spawn(
        tx: Sender<Event>,
        key_watcher: Option<KeyWatcher>,
        terminal_withheld: bool,
    ) -> Settled<Self> {
        #[cfg(windows)]
        let _ = (tx, key_watcher, terminal_withheld);
        let (reader, release) = crate::process::cloexec_pipe()
            .map_err(|e| anchor_error(crate::fact::IoOperation::CreateFile, e))?;
        let mut cmd = crate::authority::sandbox::reexec::launch(crate::Role::PipelineAnchor)
            .map_err(|e| anchor_error(crate::fact::IoOperation::ReadLink, e))?;
        cmd.stdin(crate::process::StdioSpec::from_owned(reader));
        cmd.stderr(crate::process::StdioSpec::Null);
        #[cfg(unix)]
        let mut report = {
            let (report, writer) = crate::process::cloexec_pipe()
                .map_err(|e| anchor_error(crate::fact::IoOperation::CreateFile, e))?;
            cmd.without_env()
                .stdout(crate::process::StdioSpec::from_owned(writer));
            report
        };
        #[cfg(windows)]
        cmd.stdout(crate::process::StdioSpec::Null);
        // Anchor startup is independent of stage cancellation.
        let unstoppable = crate::process::SessionScope::default().child();
        let Spawned { child, .. } =
            cmd.spawn_leader(&unstoppable)
                .map_err(|unstarted| match unstarted {
                    Unstarted::Program(e) => Break::from(crate::process::launch::prepare_io(
                        crate::fact::PrepareStep::Application("pipeline anchor".into()),
                        &e,
                    )),
                    Unstarted::Refused(refusal) => Break::from(refusal),
                    Unstarted::Stopped(stop) => Break::from(stop),
                })?;
        #[cfg(unix)]
        let (child, report_thread) = {
            use std::io::Read;

            let mut child = child;
            let mut ready = [0u8; 1];
            let readiness = report
                .read_exact(&mut ready)
                .map_err(|e| {
                    crate::fact::AnchorReadinessFailure::Read(Box::new(crate::io::failure(&e)))
                })
                .and_then(|()| {
                    if ready == [0] {
                        Ok(())
                    } else {
                        Err(crate::fact::AnchorReadinessFailure::UnexpectedByte(
                            ready[0],
                        ))
                    }
                });
            if let Err(cause) = readiness {
                discard(&mut child);
                return Err(
                    crate::process::launch::refused(crate::fact::LaunchFailure::Launcher(
                        crate::fact::LauncherFailure::AnchorReadiness(cause),
                    ))
                    .into(),
                );
            }
            let report_thread = std::thread::Builder::new()
                .name("ral pipeline anchor report reader".to_string())
                .spawn(move || read_anchor_reports(report, key_watcher.as_ref()))
                .map_err(|e| {
                    discard(&mut child);
                    Error::io(
                        crate::fact::IoOperation::StartThread,
                        crate::fact::IoSubject::Thread("ral pipeline anchor report reader".into()),
                        &e,
                    )
                })?;
            (Arc::new(child.into_watch(tx, anchor_death)), report_thread)
        };
        Ok(Self {
            child,
            release: Some(release),
            // Opened here: a program's limit on open files may refuse its own.
            #[cfg(unix)]
            terminal_withheld: terminal_withheld
                .then(crate::io::terminal::ControllingTerminal::open)
                .and_then(Result::ok)
                .map(Arc::new),
            #[cfg(unix)]
            report_thread: Some(report_thread),
        })
    }

    #[cfg(unix)]
    fn joined(&self) -> Joined {
        self.child.leader_group().label()
    }

    #[cfg(windows)]
    fn joined(&self) -> Joined {
        self.group()
    }

    #[cfg(unix)]
    fn group(&self) -> GroupHandle {
        GroupHandle::led_by(Arc::clone(&self.child))
    }

    #[cfg(windows)]
    fn group(&self) -> GroupHandle {
        self.child
            .group()
            .expect("a leader's spawn registers its Job")
    }

    /// Close the release pipe before joining the reader, which drains reports
    /// through EOF. Safe to call again.
    #[cfg(unix)]
    fn end(&mut self) {
        drop(self.release.take());
        if let Some(thread) = self.report_thread.take() {
            let _ = thread.join();
        }
    }

    #[cfg(windows)]
    fn end(&mut self) {
        if let Some(release) = self.release.take() {
            drop(release);
            let _ = self.child.reap();
        }
    }
}

impl Drop for AnchorProcess {
    /// Release the anchor before dropping the watch that reaps it.
    fn drop(&mut self) {
        self.end();
    }
}

/// Hear signals the kernel already delivered to the group. A key strikes the run
/// from here, since its thread may be waiting for a program to start.
#[cfg(unix)]
fn read_anchor_reports(mut report: os_pipe::PipeReader, key_watcher: Option<&KeyWatcher>) {
    use std::io::Read;
    let mut byte = [0u8; 1];
    while report.read_exact(&mut byte).is_ok() {
        if let Some(key_watcher) = key_watcher {
            key_watcher.hear(crate::process::Signal::new(i32::from(byte[0])));
        }
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::drain_job;
    use crate::process::{
        CancelCause, ChildHandle, GroupHandle, Launch, POLL_SLICE, Placement, SessionScope,
        StdioSpec,
    };
    use std::time::{Duration, Instant};

    /// Far longer than any child here lives, but for one that is killed.
    const LONG: Duration = Duration::from_secs(20);

    fn job(command: &str) -> (ChildHandle, GroupHandle) {
        let mut launch = Launch::new(r"C:\Windows\System32\cmd.exe");
        launch.args(["/d", "/c", command]);
        launch.stdin(StdioSpec::Null).stdout(StdioSpec::Null);
        let spawned = launch.spawn(Placement::NewSession, &SessionScope::default().child());
        let Ok(spawned) = spawned else {
            panic!("cmd.exe starts");
        };
        let group = spawned.child.group().expect("a leader has its job");
        (spawned.child, group)
    }

    #[test]
    fn the_last_exit_ends_the_wait() {
        crate::isolated!(the_last_exit_ends_the_wait, || {
            let (_child, group) = job("exit /b 0");
            let begun = Instant::now();
            assert!(group.drained_within(LONG));
            assert!(begun.elapsed() < LONG, "the wait ran its course");
            assert!(group.drained_within(Duration::ZERO), "the end is kept");
        });
    }

    #[test]
    fn a_descendant_holds_the_drain_until_a_cause_kills_it() {
        crate::isolated!(a_descendant_holds_the_drain_until_a_cause_kills_it, || {
            let (mut leader, group) = job("start /b ping -n 60 127.0.0.1");
            assert!(leader.reap().expect("the leader ends").success());
            assert!(!group.drained_within(5 * POLL_SLICE), "ping still runs");
            let scope = SessionScope::default().child();
            scope.cancel(CancelCause::Interrupted);
            let begun = Instant::now();
            drain_job(&group, &scope);
            assert!(begun.elapsed() < LONG, "the drain waited for ping's end");
        });
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::process::{CancelCause, SessionScope};

    fn prepared() -> PipelineGroup {
        PipelineGroup::prepare(std::sync::mpsc::channel().0, None, false)
            .expect("anchor spawns")
            .0
    }

    fn anchor(group: &PipelineGroup) -> &AnchorProcess {
        match group {
            PipelineGroup::Owns(anchor) => anchor,
            PipelineGroup::Joins(_) => panic!("an owning group"),
        }
    }

    #[test]
    fn a_refused_terminal_handover_restores_modes_before_pipeline_launch() {
        use crate::process::{TerminalAccess, TerminalLease};
        use crate::test_helper::terminal::{self, Mode};
        use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};

        terminal::isolated(
            "shell::exec::pipeline::group::tests::a_refused_terminal_handover_restores_modes_before_pipeline_launch",
            Mode::NonControlling,
            |pty| {
                let home = SessionScope::default().child();
                let lease = TerminalLease::new(pty.slave().try_clone().unwrap());
                let permit = TerminalAccess::Leased
                    .reach(Some(&lease), &home)
                    .expect("permit");
                let before = tcgetattr(pty.slave()).expect("original modes");
                let snapshot = permit.loan_source().capture();
                let mut changed = before.clone();
                changed.local_modes.toggle(LocalModes::ECHO);
                tcsetattr(pty.slave(), OptionalActions::Now, &changed)
                    .expect("change modes while preparation holds them");
                let (tx, rx) = std::sync::mpsc::channel();
                let Err(Break::Error(refusal)) = PipelineGroup::prepare(tx, Some(snapshot), false)
                else {
                    panic!("a refused terminal handover must refuse the pipeline");
                };
                terminal::assert_handoff_refusal(&refusal);
                terminal::assert_modes(&tcgetattr(pty.slave()).expect("restored modes"), &before);
                // The anchor's exit report may race watch removal.
                assert!(
                    rx.try_iter()
                        .all(|event| matches!(event, Event::AnchorDied)),
                    "nothing else is reported"
                );
            },
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_anchor_holds_no_variable_that_a_stage_could_read_from_it() {
        let group = prepared();
        let leader = anchor(&group).joined().as_raw();
        let held = std::fs::read(format!("/proc/{leader}/environ")).unwrap();
        assert_eq!(held, b"");
    }

    #[test]
    fn a_nested_stage_answers_to_the_outermost_owners_stage() {
        let owner = prepared();
        let leader = anchor(&owner).joined();
        let outer = SessionScope::default().child();
        let membership = owner.membership(&outer);
        assert_eq!(*membership.group(), leader);

        let joiner = PipelineGroup::joining(membership);
        let inner = SessionScope::default().child();
        let nested = joiner.membership(&inner);
        assert_eq!(*nested.group(), leader);
        outer.cancel(CancelCause::Interrupted);
        assert!(
            !nested.must_signal(CancelCause::Interrupted),
            "a nested stage's membership must read the outer stage's scope"
        );
        inner.cancel(CancelCause::TimedOut);
        assert!(
            nested.must_signal(CancelCause::TimedOut),
            "the inner scope must not stand in for the outer one"
        );
    }

    #[test]
    fn an_ended_anchor_pins_its_group_until_its_last_handle_drops() {
        let mut group = prepared();
        let leader = anchor(&group).joined().as_raw();
        let handle = group.owned().expect("owning group");
        group.end_anchor();
        drop(group);
        assert_eq!(
            unsafe { libc::kill(leader, 0) },
            0,
            "a handle on the group must keep the ended anchor a zombie"
        );
        drop(handle);
        assert_ne!(
            unsafe { libc::kill(leader, 0) },
            0,
            "the last handle's drop must reap the anchor"
        );
    }

    /// The anchor lives through a key, whose cause strikes the run at once and is
    /// known to have been delivered.
    #[test]
    fn a_loans_anchor_hears_every_key_and_no_other_signal() {
        use crate::process::{TerminalAccess, TerminalLease};
        use crate::test_helper::{eventually, terminal};
        terminal::isolated(
            "shell::exec::pipeline::group::tests::a_loans_anchor_hears_every_key_and_no_other_signal",
            terminal::Mode::Controlling,
            |pty| {
                // macOS restores the modes only once the keys' echo has been read.
                pty.mute();
                let home = SessionScope::default().child();
                let lease = TerminalLease::new(pty.slave().try_clone().unwrap());
                let permit = TerminalAccess::Leased
                    .reach(Some(&lease), &home)
                    .expect("permit");
                let snapshot = permit.loan_source().capture();
                let (tx, _rx) = std::sync::mpsc::channel();
                let (mut group, terminal) =
                    PipelineGroup::prepare(tx, Some(snapshot), false).expect("anchor spawns");
                let handle = group.owned().expect("owning group");
                handle.signal(crate::process::Signal::new(libc::SIGTERM));
                for (key, cause) in [
                    ("\x03", CancelCause::Interrupted),
                    ("\x1c", CancelCause::Aborted),
                ] {
                    pty.type_keys(key);
                    let struck = eventually(terminal::WAIT, || {
                        home.cause().filter(|&struck| struck == cause)
                    });
                    assert_eq!(struck, Some(cause));
                    assert_eq!(terminal.reported_cause(), Some(cause));
                }
                group.end_anchor();
                terminal.reclaim(None);
                let foreground = rustix::termios::tcgetpgrp(pty.slave());
                assert_eq!(foreground, Ok(rustix::process::getpgrp()));
            },
        );
    }
}
