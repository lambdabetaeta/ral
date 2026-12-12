//! An envelope's mandatory resources and payload placement.

#[cfg(test)]
use super::StdioSpec;
use super::{Launch, Launcher, Spawned, Unstarted};
use crate::process::group::Step;
use crate::process::report::Report;
use crate::process::{Group, Ownership, Placement, Scope, TerminalHold};
use std::process::Command;

/// Reserved payload slots and independent envelope stdio, allocated before
/// spawning, never over an exec-error pipe.
pub(crate) struct EnvelopeStdio {
    pub(crate) payload: [std::os::fd::OwnedFd; 3],
    pub(crate) null: std::os::fd::OwnedFd,
    pub(crate) error: std::os::fd::OwnedFd,
    pub(crate) diagnostics: std::fs::File,
}

pub(super) struct EnvelopeStreams {
    payload: [std::os::fd::OwnedFd; 3],
    null: std::os::fd::OwnedFd,
    error: std::os::fd::OwnedFd,
}

impl EnvelopeStreams {
    /// Save the final payload streams, then give the envelope its endpoints.
    ///
    /// # Safety
    /// Only between fork and exec: replaces this child's fds and reserved slots.
    pub(super) unsafe fn capture(&self) -> std::io::Result<()> {
        use std::os::fd::AsRawFd;
        // SAFETY: targets are reserved slots or standard streams, never an
        // exec-error pipe. Only async-signal-safe syscalls follow.
        unsafe {
            for (source, target) in [0, 1, 2].into_iter().zip(&self.payload) {
                if libc::dup2(source, target.as_raw_fd()) < 0 {
                    // A closed stream must not leave a slot bwrap could reuse.
                    return Err(std::io::Error::last_os_error());
                }
            }
            // bwrap discovers the shared tty from stdout for /dev/console.
            let mut termios = std::mem::MaybeUninit::<libc::termios>::uninit();
            let tty_stdout = libc::ioctl(1, libc::TCGETS, termios.as_mut_ptr()) == 0;
            let sources = [&self.null, &self.null, &self.error];
            for (target, source) in [0, 1, 2].into_iter().zip(sources) {
                if target == 1 && tty_stdout {
                    continue;
                }
                if libc::dup2(source.as_raw_fd(), target) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        }
    }
}

/// A launch run through an envelope, a separate binary that runs the target
/// in a session of its own. Its payload leads that session, whatever placement
/// is asked.
pub(crate) struct EnvelopedLaunch {
    launch: Launch,
}

impl EnvelopedLaunch {
    /// `role` identifies the launcher, never the payload.
    pub(crate) fn new(
        cmd: Command,
        stdio: EnvelopeStdio,
        role: crate::fact::LauncherRole,
        ownership: Ownership,
        report: Report,
    ) -> Self {
        let EnvelopeStdio {
            payload,
            null,
            error,
            diagnostics,
        } = stdio;
        let mut enveloped = Self::unslotted(cmd, role, ownership, report, diagnostics);
        enveloped.launch.setup.streams = Some(EnvelopeStreams {
            payload,
            null,
            error,
        });
        enveloped
    }

    /// A stand-in keeping the command's stdio, without payload slots.
    #[cfg(test)]
    pub(crate) fn synthetic(
        cmd: Command,
        role: crate::fact::LauncherRole,
        ownership: Ownership,
        report: Report,
    ) -> Self {
        let diagnostics = tempfile::tempfile().expect("empty envelope diagnostics");
        Self::unslotted(cmd, role, ownership, report, diagnostics)
    }

    fn unslotted(
        cmd: Command,
        role: crate::fact::LauncherRole,
        ownership: Ownership,
        report: Report,
        diagnostics: std::fs::File,
    ) -> Self {
        let mut launch = Launch::from_command(cmd);
        launch.launcher = Some(Launcher {
            role,
            report,
            diagnostics: Some(diagnostics),
            hands_over: ownership == Ownership::Kept,
        });
        Self { launch }
    }

    /// Kept: its trampoline hands the payload's group over. Surrendered: it
    /// survives us, and hands over nothing.
    fn kept(&self) -> bool {
        self.launch
            .launcher
            .as_ref()
            .is_some_and(|launcher| launcher.hands_over)
    }

    pub(crate) fn with_setup_evidence(mut self, evidence: super::setup::Evidence) -> Self {
        self.launch = self.launch.with_setup_evidence(evidence);
        self
    }

    pub(crate) fn launch_mut(&mut self) -> &mut Launch {
        &mut self.launch
    }

    /// Land on the payload's group, which the trampoline handed over.
    #[allow(
        clippy::result_large_err,
        reason = "the request retains captured terminal state until the failed child is reaped"
    )]
    pub(crate) fn spawn(
        self,
        placement: Placement,
        scope: &Scope,
    ) -> Result<Spawned<Group>, Unstarted> {
        assert!(
            self.kept(),
            "a surrendered envelope hands over no group to land on: spawn it detached"
        );
        self.launch.born(
            &Step::NewLeader,
            placement,
            scope,
            |placement, _envelope, payload| {
                let payload =
                    payload.expect("a kept envelope is heard only after it hands over its group");
                Ok((Group::Enveloped(payload), placement.into_guard()))
            },
        )
    }

    pub(crate) fn spawn_detached(
        self,
        scope: &Scope,
    ) -> Result<crate::process::group::Survivor, Unstarted> {
        assert!(
            !self.kept(),
            "a kept envelope must not be detached: its trampoline would await a handover nobody hears"
        );
        self.launch.spawn_detached(scope)
    }

    #[cfg(test)]
    pub(crate) fn output(mut self) -> Result<std::process::Output, Unstarted> {
        self.launch_mut()
            .stdout(StdioSpec::Piped)
            .stderr(StdioSpec::Piped);
        let unstopped = crate::process::DurableRoot::default().child();
        Ok(super::output(self.spawn(Placement::Inherit, &unstopped)?))
    }
}

impl Placement {
    fn into_guard(self) -> TerminalHold {
        match self {
            Self::Tenant(prepared) => prepared.guard(),
            _ => TerminalHold::default(),
        }
    }
}

/// Startup diagnostics from an envelope's anonymous file. `read_at` leaves
/// the shared writer offset alone, even while a descendant is still writing.
pub(super) fn file_said(file: &std::fs::File) -> Option<String> {
    use std::os::unix::fs::FileExt;
    let mut bytes = [0; 4096];
    let count = loop {
        match file.read_at(&mut bytes, 0) {
            Ok(count) => break count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    };
    let said = String::from_utf8_lossy(&bytes[..count]).trim().to_owned();
    (!said.is_empty()).then_some(said)
}

#[cfg(test)]
pub(crate) use stand_in::{Misspoken, StandIn};

/// A kept envelope standing in for bwrap: this test binary as monitor, run
/// again as a trampoline that leads a group of its own, as bwrap's payload
/// does without `--unshare-pid`, around the real `Witness::hand_over_group`.
/// Its program is a marker file, made only once its group is acknowledged;
/// a failed handover is written beside it. Checkpoints ride its stdin.
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod stand_in {
    use super::EnvelopedLaunch;
    use crate::data::json::{from_datum_slice, to_datum_vec};
    use crate::fact::LaunchFailure;
    use crate::process::Ownership;
    use crate::process::report::{Report, Witness};
    use crate::test_helper::REFUSAL;
    use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::{Command, Stdio};

    const ROLE: &str = "RAL_STAND_IN_ROLE";
    const ACT: &str = "RAL_STAND_IN_ACT";
    const REPORT: &str = "RAL_STAND_IN_REPORT";
    const DIR: &str = "RAL_STAND_IN_DIR";
    const MONITOR: &str = "monitor";
    const TRAMPOLINE: &str = "trampoline";
    const RAN: &str = "ran";
    const SAID: &str = "said";

    use crate::process::report::{GROUP, STARTED};

    /// What a stand-in trampoline does around its handover. One that holds
    /// lives on until killed, or until its stdin ends.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum StandIn {
        /// Refuses with [`REFUSAL`] before any handover.
        RefusesFirst,
        /// Says [`StandIn::READY`] and awaits a cue before its handover.
        Cued,
        /// Says a malformed record, then acts as `Cued`.
        Misspeaks(Misspoken),
        /// Says [`StandIn::HELD`], refuses with [`REFUSAL`], and holds.
        Refuses,
        /// Says [`StandIn::HELD`] and holds.
        Holds,
        /// Fails to start its program with this errno.
        FailsToStart(i32),
        Starts,
        /// Starts, leaves a member in its group, and exits.
        Leaves,
        /// Starts, leaves a member in its group, and holds.
        Stays,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Misspoken {
        /// A group record carrying no descriptor.
        Bare,
        /// A group record carrying two.
        Doubled,
        /// A start record carrying one.
        OffTag,
        /// A group record carrying a socket, no pidfd.
        NotPidfd,
    }

    impl StandIn {
        /// Said on stdin: the trampoline awaits its cue; its group is held;
        /// a member of its group runs; the member runs still, once cued.
        pub(crate) const READY: u8 = b'R';
        pub(crate) const HELD: u8 = b'H';
        pub(crate) const MEMBER: u8 = b'M';
        pub(crate) const ALIVE: u8 = b'A';

        const NAMED: [Self; 11] = [
            Self::RefusesFirst,
            Self::Cued,
            Self::Misspeaks(Misspoken::Bare),
            Self::Misspeaks(Misspoken::Doubled),
            Self::Misspeaks(Misspoken::OffTag),
            Self::Misspeaks(Misspoken::NotPidfd),
            Self::Refuses,
            Self::Holds,
            Self::Starts,
            Self::Leaves,
            Self::Stays,
        ];

        /// Its trampoline alone, leading a group of its own, reporting on
        /// `report`, which is left open at its number across `exec`.
        pub(crate) fn trampoline(self, report: BorrowedFd<'_>, cue: Stdio, dir: &Path) -> Command {
            let mut cmd = self.reentered(TRAMPOLINE, report, dir);
            cmd.process_group(0).stdin(cue);
            cmd
        }

        /// Whether the program ran in `dir`.
        pub(crate) fn ran(dir: &Path) -> bool {
            dir.join(RAN).exists()
        }

        /// What the trampoline said of its failed handover in `dir`, if it failed.
        pub(crate) fn said(dir: &Path) -> Option<LaunchFailure> {
            std::fs::read(dir.join(SAID))
                .ok()
                .map(|bytes| from_datum_slice(&bytes).expect("a written failure reads"))
        }

        /// [`harness`] as `role`, to act in `dir` on the report's writer.
        fn reentered(self, role: &str, report: BorrowedFd<'_>, dir: &Path) -> Command {
            let at = report.as_raw_fd();
            let mut cmd = harness(role);
            cmd.env(ACT, self.encode())
                .env(REPORT, at.to_string())
                .env(DIR, dir)
                // libtest's own chatter.
                .stdout(Stdio::null());
            // SAFETY: `fcntl` is async-signal-safe and touches only this
            // child's copy of the writer, which the caller holds open until
            // the fork.
            unsafe {
                cmd.pre_exec(move || {
                    if libc::fcntl(at, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            cmd
        }

        fn encode(self) -> String {
            match self {
                Self::FailsToStart(errno) => errno.to_string(),
                act => format!("{act:?}"),
            }
        }

        fn decode(said: &str) -> Self {
            said.parse().map_or_else(
                |_| {
                    Self::NAMED
                        .into_iter()
                        .find(|act| act.encode() == said)
                        .expect("a known act")
                },
                Self::FailsToStart,
            )
        }
    }

    impl EnvelopedLaunch {
        /// A kept stand-in envelope that acts `then` in `dir`, its stdin `cue`.
        pub(crate) fn stand_in(then: StandIn, cue: Stdio, dir: &Path) -> Self {
            let (reader, writer) = crate::process::cloexec_socketpair().expect("report socket");
            let mut cmd = then.reentered(MONITOR, writer.as_fd(), dir);
            cmd.stdin(cue);
            Self::synthetic(
                cmd,
                crate::fact::LauncherRole::Bwrap,
                Ownership::Kept,
                Report::new(reader, writer.into()),
            )
        }
    }

    /// This test binary, re-entering [`reentry`] as `role`.
    fn harness(role: &str) -> Command {
        let mut cmd = Command::new(std::env::current_exe().expect("own path"));
        cmd.args([
            "--exact",
            "process::launch::envelope::stand_in::reentry",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(ROLE, role);
        cmd
    }

    /// The stand-in's two processes; nothing in a plain run.
    #[test]
    fn reentry() {
        match std::env::var(ROLE).as_deref() {
            Ok(MONITOR) => monitor(),
            Ok(TRAMPOLINE) => trampoline(
                StandIn::decode(&std::env::var(ACT).expect("the stand-in's act")),
                Path::new(&std::env::var_os(DIR).expect("the stand-in's directory")),
            ),
            _ => {}
        }
    }

    /// bwrap's part: run the trampoline in a group of its own, outlive it,
    /// and end as it did, a signal's death as `128 + n`.
    fn monitor() {
        use std::os::unix::process::ExitStatusExt;
        let ended = harness(TRAMPOLINE)
            .process_group(0)
            .status()
            .expect("run the stand-in trampoline");
        std::process::exit(
            ended
                .code()
                .or_else(|| ended.signal().map(|signal| 128 + signal))
                .expect("an exit or a signal"),
        );
    }

    fn trampoline(act: StandIn, dir: &Path) {
        let at = std::env::var(REPORT)
            .expect("the report's slot")
            .parse()
            .expect("a descriptor");
        // SAFETY: the launch left the report's writer open at `at` for this
        // process, and nothing else here owns it.
        let report = unsafe { OwnedFd::from_raw_fd(at) };
        // A member left behind must not hold the report open.
        rustix::io::fcntl_setfd(&report, rustix::io::FdFlags::CLOEXEC).expect("close-on-exec");
        if let StandIn::Misspeaks(how) = act {
            misspeak(report.as_fd(), how);
        }
        let mut witness = Witness::new(report).expect("the report is a socket");
        match act {
            StandIn::RefusesFirst => return witness.refused(&REFUSAL),
            StandIn::Cued | StandIn::Misspeaks(_) => {
                say(StandIn::READY);
                heed();
            }
            _ => {}
        }
        if let Err(why) = witness.hand_over_group() {
            std::fs::write(dir.join(SAID), to_datum_vec(&why)).expect("the failure is written");
            return witness.refused(&why);
        }
        match act {
            StandIn::Refuses => {
                say(StandIn::HELD);
                witness.refused(&REFUSAL);
                heed();
            }
            StandIn::Holds => {
                say(StandIn::HELD);
                heed();
            }
            StandIn::FailsToStart(errno) => witness.unstarted(
                &std::io::Error::from_raw_os_error(errno),
                crate::fact::LaunchImageSubject::File("stand-in".into()),
            ),
            _ => {
                std::fs::write(dir.join(RAN), b"").expect("the program runs");
                let running = witness.started();
                if matches!(act, StandIn::Leaves | StandIn::Stays) {
                    // Unwaited: it outlives this process.
                    let mut member = Command::new("/bin/sh");
                    member.args([
                        "-c",
                        &format!(
                            "printf {} >&0; read -r _; printf {} >&0; read -r _",
                            char::from(StandIn::MEMBER),
                            char::from(StandIn::ALIVE)
                        ),
                    ]);
                    drop(crate::process::spawn(&mut member).expect("the member starts"));
                }
                if act == StandIn::Stays {
                    heed();
                }
                drop(running);
            }
        }
    }

    /// Say `how`'s malformed record on `report`.
    fn misspeak(report: BorrowedFd<'_>, how: Misspoken) {
        use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags};
        let stdin = std::io::stdin();
        let socket = stdin.as_fd();
        let (tag, fds): (u8, &[BorrowedFd<'_>]) = match how {
            Misspoken::Bare => (GROUP, &[]),
            Misspoken::Doubled => (GROUP, &[socket, socket]),
            Misspoken::OffTag => (STARTED, &[socket]),
            Misspoken::NotPidfd => (GROUP, &[socket]),
        };
        let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        assert!(fds.is_empty() || control.push(SendAncillaryMessage::ScmRights(fds)));
        rustix::net::sendmsg(
            report,
            &[std::io::IoSlice::new(&[tag])],
            &mut control,
            SendFlags::NOSIGNAL,
        )
        .expect("the record is sent");
    }

    /// Write `marker` on stdin, the checkpoint socket.
    fn say(marker: u8) {
        rustix::io::write(std::io::stdin(), &[marker]).expect("the checkpoint is written");
    }

    /// Await a cue on stdin, a whole line, or its end. A byte left unread
    /// would reset the test's end when the last holder closes.
    fn heed() {
        let mut byte = [0];
        while rustix::io::read(std::io::stdin(), &mut byte) == Ok(1) && byte != *b"\n" {}
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    #[test]
    fn envelope_diagnostics_read_from_zero_without_moving_the_writer() {
        use std::io::Seek;
        let mut writer = std::fs::File::from(
            rustix::fs::memfd_create("diagnostics-test", rustix::fs::MemfdFlags::CLOEXEC)
                .expect("diagnostic memfd"),
        );
        writer.write_all(b"REFUSED").unwrap();
        let reader = writer.try_clone().unwrap();
        assert_eq!(super::file_said(&reader).as_deref(), Some("REFUSED"));
        assert_eq!(writer.stream_position().unwrap(), 7);
        writer.write_all(&[b'x'; 4096]).unwrap();
        assert_eq!(super::file_said(&reader).unwrap().len(), 4096);
        assert_eq!(writer.stream_position().unwrap(), 4103);
        // Reading/dropping the parent's owner does not break later writes.
        drop(reader);
        writer.write_all(b"still writable").unwrap();
    }
}
