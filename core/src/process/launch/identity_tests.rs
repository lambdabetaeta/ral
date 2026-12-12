//! Payload group identity: signals reach the group ral was handed, never a number.
//!
//! Each case is acted out by a [`StandIn`] around the real
//! `Witness::hand_over_group`.

use super::envelope::{Misspoken, StandIn};
use super::{EnvelopedLaunch, Spawned, Unstarted};
use crate::fact::{GroupHandshakeFailure, LaunchFailure, LauncherFailure};
use crate::process::group::pidfd::PayloadGroup;
use crate::process::report::{Report, Testimony};
use crate::process::{CancelCause, DurableRoot, Group, Placement, Scope, ScopeNode, Signal};
use crate::test_helper::terminal::{Checkpoint, WAIT, checkpoints};
use crate::test_helper::{REFUSAL, refusal};
use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;

fn handshake(failure: GroupHandshakeFailure) -> LaunchFailure {
    LaunchFailure::Launcher(LauncherFailure::GroupHandshake(failure))
}

fn stopped(why: &Unstarted) -> bool {
    matches!(why, Unstarted::Stopped(stop) if stop.cause == CancelCause::Cancelled)
}

/// `act` spawned kept on a thread, once its trampoline awaits its cue: the
/// scope, the checkpoint, the spawn's failure to come, and the directory.
fn cued(
    act: StandIn,
) -> (
    ScopeNode,
    Checkpoint,
    mpsc::Receiver<Option<Unstarted>>,
    tempfile::TempDir,
) {
    let dir = tempfile::tempdir().expect("the stand-in's directory");
    let (mut ours, theirs) = checkpoints().expect("a checkpoint socket");
    let launch = EnvelopedLaunch::stand_in(act, theirs.into_stdio(), dir.path());
    let scope = DurableRoot::default().child();
    let spawning = Scope::clone(&scope);
    let (failed, failure) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = failed.send(launch.spawn(Placement::Inherit, &spawning).err());
    });
    ours.expect(StandIn::READY)
        .expect("the trampoline must await its cue");
    (scope, ours, failure, dir)
}

fn failed(failure: &mpsc::Receiver<Option<Unstarted>>) -> Unstarted {
    failure
        .recv_timeout(WAIT)
        .expect("the spawn must settle in time")
        .expect("no program may land")
}

/// The test as the parent of a lone `Cued` trampoline, cued in advance: its
/// group received, then `answer`ed in place of `ACK`, given the scope the
/// group was received under, the report, and a copy of its reader. No
/// program may run, and the trampoline must say it was never acknowledged.
fn unacknowledged(answer: impl FnOnce(&ScopeNode, Testimony, UnixStream)) {
    let scope = DurableRoot::default().child();
    let dir = tempfile::tempdir().expect("the stand-in's directory");
    let (mut ours, theirs) = checkpoints().expect("a checkpoint socket");
    ours.release_line().expect("the cue is written");
    let (reader, writer) = crate::process::cloexec_socketpair().expect("report socket");
    let answering = reader.try_clone().expect("the report's reader");
    let mut trampoline = crate::process::spawn(&mut StandIn::Cued.trampoline(
        writer.as_fd(),
        theirs.into_stdio(),
        dir.path(),
    ))
    .expect("the trampoline starts");
    let mut testimony = Report::new(reader, writer.into()).forked();
    let group = testimony
        .group(&scope, || panic!("the trampoline's report is open"))
        .unwrap_or_else(|why| panic!("the trampoline's group is refused: {why:?}"));
    answer(&scope, testimony, answering);
    let status = trampoline.wait().expect("reap the trampoline");
    assert!(status.success(), "{status:?}");
    ours.expect(StandIn::READY)
        .expect("the trampoline must await its cue");
    ours.ended().expect("the trampoline must end in time");
    assert!(!StandIn::ran(dir.path()), "the program ran");
    assert_eq!(
        StandIn::said(dir.path()),
        Some(handshake(GroupHandshakeFailure::Unacknowledged))
    );
    drop(group);
}

/// The leader, the trampoline, is reaped by the monitor before the monitor
/// ends; a member it left behind is still reached through the pidfd.
#[test]
fn a_payload_group_is_killed_through_its_pidfd_after_its_leader_is_reaped() {
    crate::isolated!(
        a_payload_group_is_killed_through_its_pidfd_after_its_leader_is_reaped,
        || {
            let dir = tempfile::tempdir().expect("the stand-in's directory");
            let (mut ours, theirs) = checkpoints().expect("a checkpoint socket");
            let Spawned {
                mut child, group, ..
            } = EnvelopedLaunch::stand_in(StandIn::Leaves, theirs.into_stdio(), dir.path())
                .spawn(Placement::Inherit, &DurableRoot::default().child())
                .unwrap_or_else(|why| panic!("the stand-in must land: {why:?}"));
            let Group::Enveloped(payload) = group else {
                panic!("a kept envelope lands on its payload's group: {group:?}");
            };
            ours.expect(StandIn::MEMBER).expect("the member must start");
            let monitor = child.reap().expect("reap the monitor");
            assert!(monitor.success(), "{monitor:?}");
            ours.release_line().expect("the member is cued");
            ours.expect(StandIn::ALIVE)
                .expect("the member must outlive its leader's reap");
            payload.kill();
            // The member's stdin is still open: only the kill ends it.
            ours.ended().expect("the kill must end the member");
            assert!(StandIn::ran(dir.path()));
        }
    );
}

/// An emptied group answers `ESRCH`, and its handle's signals pass silently.
#[test]
fn an_emptied_payload_group_answers_esrch_and_is_signalled_silently() {
    crate::isolated!(
        an_emptied_payload_group_answers_esrch_and_is_signalled_silently,
        || {
            let mut leader = Command::new("/bin/true");
            leader.process_group(0);
            let mut leader = crate::process::spawn(&mut leader).expect("the leader starts");
            let pidfd = rustix::process::pidfd_open(
                rustix::process::Pid::from_child(&leader),
                rustix::process::PidfdFlags::empty(),
            )
            .expect("a pidfd on an unreaped child");
            leader.wait().expect("reap the leader");
            let refused = PayloadGroup::received(pidfd).err();
            assert!(
                matches!(&refused, Some(GroupHandshakeFailure::NotAGroup(cause))
                    if cause.raw == Some(libc::ESRCH)),
                "{refused:?}"
            );

            let dir = tempfile::tempdir().expect("the stand-in's directory");
            let Spawned {
                mut child, group, ..
            } = EnvelopedLaunch::stand_in(StandIn::Starts, Stdio::null(), dir.path())
                .spawn(Placement::Inherit, &DurableRoot::default().child())
                .unwrap_or_else(|why| panic!("the stand-in must land: {why:?}"));
            let Group::Enveloped(payload) = group else {
                panic!("a kept envelope lands on its payload's group: {group:?}");
            };
            // The monitor reaps the trampoline, the group's last member.
            let monitor = child.reap().expect("reap the monitor");
            assert!(monitor.success(), "{monitor:?}");
            payload.signal(Signal::new(libc::SIGTERM));
            payload.kill();
        }
    );
}

/// A stop before the group is handed over: the trampoline, cued only once
/// the spawn has failed, finds nobody to hand it to.
#[test]
fn no_program_runs_when_cancelled_before_the_group_is_handed_over() {
    crate::isolated!(
        no_program_runs_when_cancelled_before_the_group_is_handed_over,
        || {
            let (scope, mut ours, failure, dir) = cued(StandIn::Cued);
            scope.cancel(CancelCause::Cancelled);
            let why = failed(&failure);
            assert!(stopped(&why), "{why:?}");
            ours.release_line().expect("the cue is written");
            ours.ended().expect("the trampoline must end in time");
            assert!(!StandIn::ran(dir.path()), "the program ran");
            let said = StandIn::said(dir.path());
            assert!(
                matches!(&said, Some(LaunchFailure::Launcher(LauncherFailure::GroupHandshake(
                    GroupHandshakeFailure::Send(cause)
                ))) if cause.raw == Some(libc::EPIPE)),
                "{said:?}"
            );
        }
    );
}

/// A stop between the group and its acknowledgement: `acknowledge` honours
/// it, so the trampoline is never acknowledged.
#[test]
fn no_program_runs_when_cancelled_between_group_and_ack() {
    crate::isolated!(no_program_runs_when_cancelled_between_group_and_ack, || {
        unacknowledged(|scope, testimony, _| {
            scope.cancel(CancelCause::Cancelled);
            let why = testimony
                .acknowledge(scope)
                .expect_err("a stop must refuse the acknowledgement");
            assert!(stopped(&why), "{why:?}");
        });
    });
}

/// A malformed record before the handover is refused for what it is; the
/// real handover, attempted after, finds nobody to hand the group to.
#[test]
fn no_program_runs_when_a_group_record_is_malformed() {
    crate::isolated!(no_program_runs_when_a_group_record_is_malformed, || {
        for how in [
            Misspoken::Bare,
            Misspoken::Doubled,
            Misspoken::OffTag,
            Misspoken::NotPidfd,
        ] {
            let (_scope, mut ours, failure, dir) = cued(StandIn::Misspeaks(how));
            let why = refusal(failed(&failure));
            let expected = match how {
                Misspoken::Bare => Some(GroupHandshakeFailure::MissingDescriptor),
                Misspoken::Doubled => Some(GroupHandshakeFailure::ExcessDescriptors),
                Misspoken::OffTag => Some(GroupHandshakeFailure::DescriptorOnRecord(
                    crate::process::report::STARTED,
                )),
                Misspoken::NotPidfd => None,
            };
            match expected {
                Some(expected) => assert_eq!(why, handshake(expected), "{how:?}"),
                None => assert!(
                    matches!(&why, LaunchFailure::Launcher(LauncherFailure::GroupHandshake(
                        GroupHandshakeFailure::NotAGroup(cause)
                    )) if cause.raw == Some(libc::EBADF)),
                    "{how:?}: {why:?}"
                ),
            }
            ours.release_line().expect("the cue is written");
            ours.ended().expect("the trampoline must end in time");
            assert!(!StandIn::ran(dir.path()), "{how:?}: the program ran");
            let said = StandIn::said(dir.path());
            assert!(
                matches!(&said, Some(LaunchFailure::Launcher(LauncherFailure::GroupHandshake(
                    GroupHandshakeFailure::Send(cause)
                ))) if cause.raw == Some(libc::EPIPE)),
                "{how:?}: {said:?}"
            );
        }
    });
}

/// The report's end, or another byte, in place of `ACK`.
#[test]
fn no_program_runs_on_eof_or_another_byte_in_place_of_ack() {
    crate::isolated!(
        no_program_runs_on_eof_or_another_byte_in_place_of_ack,
        || {
            unacknowledged(|_, _, _| {});
            unacknowledged(|_, _, answering| {
                (&answering).write_all(b"x").expect("answered");
            });
        }
    );
}

/// A trampoline that refuses before its handover is relayed, and runs nothing.
#[test]
fn no_program_runs_after_a_refusal_before_the_handshake() {
    crate::isolated!(no_program_runs_after_a_refusal_before_the_handshake, || {
        let dir = tempfile::tempdir().expect("the stand-in's directory");
        let (mut ours, theirs) = checkpoints().expect("a checkpoint socket");
        let why = EnvelopedLaunch::stand_in(StandIn::RefusesFirst, theirs.into_stdio(), dir.path())
            .spawn(Placement::Inherit, &DurableRoot::default().child())
            .err()
            .expect("a refusal must prevent the spawn");
        assert_eq!(refusal(why), REFUSAL);
        ours.ended().expect("the trampoline must end in time");
        assert!(!StandIn::ran(dir.path()), "the program ran");
        assert_eq!(StandIn::said(dir.path()), None, "no handover was attempted");
    });
}

/// Cancelled once landed, the collector kills the payload's group through
/// its handle, a member the leader left running included.
#[test]
fn a_cancellation_after_ack_kills_the_payload_group() {
    use crate::shell::runtime::{Break, Escape, Stop};
    crate::isolated!(a_cancellation_after_ack_kills_the_payload_group, || {
        let dir = tempfile::tempdir().expect("the stand-in's directory");
        let (mut ours, theirs) = checkpoints().expect("a checkpoint socket");
        let mut shell = crate::test_helper::core_shell();
        let scope = DurableRoot::default().child();
        shell.scope = Scope::clone(&scope);
        let since = std::time::Instant::now();
        let spawned = EnvelopedLaunch::stand_in(StandIn::Stays, theirs.into_stdio(), dir.path())
            .spawn(Placement::Inherit, &shell.scope)
            .unwrap_or_else(|why| panic!("the stand-in must land: {why:?}"));
        assert!(spawned.group.enveloped().is_some());
        ours.expect(StandIn::MEMBER).expect("the member must start");
        scope.cancel(CancelCause::Cancelled);
        let settled = crate::shell::exec::pipeline::collect_spawned(spawned, since, &shell);
        assert!(
            matches!(
                settled,
                Err(Break::Escape(Escape::Stopped(Stop {
                    cause: CancelCause::Cancelled,
                    ..
                })))
            ),
            "{settled:?}"
        );
        // Nothing here ends the member's stdin: only the kill ends it.
        ours.ended().expect("the kill must end the payload's group");
        assert!(StandIn::ran(dir.path()));
    });
}
