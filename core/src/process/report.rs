//! A confined launch's startup and exit reports. The socket carries
//! descriptors and cannot be reopened through `/proc/<pid>/fd`.
//! A kept Linux launch sends a pidfd with `GROUP` and waits for `ACK` before
//! starting the payload.

use super::launch::{Unstarted, refused};
use crate::data::json::{from_datum_slice, to_datum_vec};
use crate::error::Error;
use crate::fact::{GroupHandshakeFailure, LaunchFailure, LauncherFailure};
use crate::process::Scope;
use rustix::process::Pid;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
#[cfg(target_os = "linux")]
use {super::group::pidfd::PayloadGroup, crate::fact::OsFailure, std::mem::MaybeUninit};

/// The trampoline sends each record at most once, in this order.
#[derive(Debug, PartialEq, Eq)]
enum Record {
    /// Nothing ran: the warrant could not be received or its confinement entered.
    Refused(LaunchFailure),
    /// The confinement was entered; the program's spawn or `execve` failed.
    Unstarted(i32),
    /// Linux, a kept launch: the payload's group, a pidfd riding the tag.
    Group,
    /// Of a supervisor: the program runs, under this pid.
    Started(i32),
    /// Of a supervisor: the program ended so.
    Ended(ExitStatus),
}

const REFUSED: u8 = 1;
const UNSTARTED: u8 = 2;
pub(super) const STARTED: u8 = 3;
const ENDED: u8 = 4;
pub(super) const GROUP: u8 = 5;
/// Acknowledge receipt of the group and permit payload startup.
#[cfg(target_os = "linux")]
const ACK: u8 = 6;

impl Record {
    fn into_bytes(self) -> Vec<u8> {
        match self {
            Self::Refused(why) => {
                let mut bytes = to_datum_vec(why);
                if bytes.len() > usize::from(u16::MAX) {
                    bytes = to_datum_vec(LaunchFailure::Launcher(
                        LauncherFailure::ReportEncodingTooLarge {
                            actual: bytes.len().into(),
                            limit: usize::from(u16::MAX).into(),
                        },
                    ));
                }
                let len = u16::try_from(bytes.len())
                    .expect("the overflow refusal fits the report record");
                [&[REFUSED][..], &len.to_ne_bytes(), &bytes].concat()
            }
            Self::Unstarted(errno) => [&[UNSTARTED][..], &errno.to_ne_bytes()].concat(),
            Self::Group => vec![GROUP],
            Self::Started(pid) => [&[STARTED][..], &pid.to_ne_bytes()].concat(),
            Self::Ended(status) => [&[ENDED][..], &status.into_raw().to_ne_bytes()].concat(),
        }
    }

    /// The next record; `None` at EOF before one.
    fn read(from: &mut impl Read) -> Result<Option<Self>, LauncherFailure> {
        let mut tag = [0];
        match from.read_exact(&mut tag) {
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            result => result.map_err(|error| report_read(&error))?,
        }
        Self::after(tag[0], from).map(Some)
    }

    /// The record `tag` begins, its payload read from `from`.
    fn after(tag: u8, from: &mut impl Read) -> Result<Self, LauncherFailure> {
        fn read<const N: usize>(from: &mut impl Read) -> Result<[u8; N], LauncherFailure> {
            let mut bytes = [0; N];
            from.read_exact(&mut bytes)
                .map_err(|error| report_read(&error))?;
            Ok(bytes)
        }
        fn int(from: &mut impl Read) -> Result<i32, LauncherFailure> {
            read(from).map(i32::from_ne_bytes)
        }
        Ok(match tag {
            REFUSED => {
                let len = u16::from_ne_bytes(read(from)?);
                let mut why = vec![0; usize::from(len)];
                from.read_exact(&mut why)
                    .map_err(|error| report_read(&error))?;
                Self::Refused(from_datum_slice(&why).map_err(LauncherFailure::ReportDecode)?)
            }
            UNSTARTED => Self::Unstarted(int(from)?),
            GROUP => Self::Group,
            STARTED => Self::Started(int(from)?),
            ENDED => Self::Ended(ExitStatus::from_raw(int(from)?)),
            other => return Err(LauncherFailure::ReportUnknownTag(other)),
        })
    }
}

fn report_read(error: &io::Error) -> LauncherFailure {
    LauncherFailure::ReportRead(Box::new(crate::io::failure(error)))
}

/// A record as the parent hears it, and the descriptor riding its tag:
/// only a group record carries one.
type Incoming = (Record, Option<OwnedFd>);

/// Translate a missing, refused or out-of-order startup record into a failure.
fn unstarted(
    heard: Result<Option<Incoming>, LauncherFailure>,
    vanished: impl FnOnce() -> Error,
) -> Unstarted {
    let refuse = |why| Unstarted::Refused(refused(why));
    let launcher = |why| refuse(LaunchFailure::Launcher(why));
    match heard {
        Ok(None) => Unstarted::Refused(vanished()),
        Ok(Some((record, _))) => match record {
            Record::Refused(why) => refuse(why),
            Record::Unstarted(errno) => Unstarted::Program(io::Error::from_raw_os_error(errno)),
            Record::Group => launcher(LauncherFailure::GroupHandshake(
                GroupHandshakeFailure::Unawaited,
            )),
            Record::Started(_) => launcher(LauncherFailure::GroupHandshake(
                GroupHandshakeFailure::StartedBeforeGroup,
            )),
            Record::Ended(_) => launcher(LauncherFailure::ReportEndedBeforeStarted),
        },
        Err(e) => launcher(e),
    }
}

#[cfg(target_os = "linux")]
fn handshake(failure: GroupHandshakeFailure) -> LaunchFailure {
    LaunchFailure::Launcher(LauncherFailure::GroupHandshake(failure))
}

/// Require one descriptor for a group record and zero for all other tags.
#[cfg(target_os = "linux")]
fn carried(
    tag: u8,
    mut fds: Vec<OwnedFd>,
    truncated: bool,
) -> Result<Option<OwnedFd>, GroupHandshakeFailure> {
    match (fds.len(), tag) {
        _ if truncated => Err(GroupHandshakeFailure::Truncated),
        (0, _) => Ok(None),
        (1, GROUP) => Ok(fds.pop()),
        (_, GROUP) => Err(GroupHandshakeFailure::ExcessDescriptors),
        (_, other) => Err(GroupHandshakeFailure::DescriptorOnRecord(other)),
    }
}

/// The parent's ends of the report socket: the reader, and its copy of the
/// writer, held only until the fork hands the child its own.
pub(crate) struct Report {
    reader: UnixStream,
    writer: OwnedFd,
}

impl Report {
    pub(crate) fn new(reader: UnixStream, writer: OwnedFd) -> Self {
        Self { reader, writer }
    }

    /// Close the parent's writer after fork so EOF reflects the child's copies.
    pub(crate) fn forked(self) -> ReportReader {
        drop(self.writer);
        ReportReader(self.reader)
    }
}

/// The report's read end, the parent's only end once the child is forked.
#[derive(Debug)]
pub(crate) struct ReportReader(UnixStream);

impl ReportReader {
    /// Read the startup report: the reader that remains and the program's pid.
    /// `None` on macOS at a close-on-exec EOF, when the program has replaced the
    /// trampoline.
    pub(crate) fn first(
        mut self,
        scope: &Scope,
        vanished: impl FnOnce() -> Error,
    ) -> Result<Option<(Self, u32)>, Unstarted> {
        match self.awaited(scope)? {
            Ok(Some((Record::Started(pid), _))) => Ok(Some((self, pid.cast_unsigned()))),
            Ok(None) if cfg!(target_os = "macos") => Ok(None),
            heard => Err(unstarted(heard, vanished)),
        }
    }

    /// A kept launch's group, which its trampoline hands over before it
    /// starts anything; waited for as [`Self::first`] is.
    #[cfg(target_os = "linux")]
    pub(crate) fn group(
        &mut self,
        scope: &Scope,
        vanished: impl FnOnce() -> Error,
    ) -> Result<PayloadGroup, Unstarted> {
        let refuse = |failure| Unstarted::Refused(refused(handshake(failure)));
        match self.awaited(scope)? {
            Ok(Some((Record::Group, Some(fd)))) => PayloadGroup::received(fd).map_err(refuse),
            Ok(Some((Record::Group, None))) => {
                Err(refuse(GroupHandshakeFailure::MissingDescriptor))
            }
            Err(LauncherFailure::ReportRead(cause)) => {
                Err(refuse(GroupHandshakeFailure::Receive(cause)))
            }
            heard => Err(unstarted(heard, vanished)),
        }
    }

    /// Acknowledge the group unless cancellation is in force.
    #[cfg(target_os = "linux")]
    pub(crate) fn acknowledge(&self, scope: &Scope) -> Result<(), Unstarted> {
        use rustix::net::{SendFlags, send};
        scope.poll().map_err(Unstarted::Stopped)?;
        send(&self.0, &[ACK], SendFlags::NOSIGNAL)
            .map(drop)
            .map_err(|e| {
                let cause = Box::new(crate::io::failure(&e.into()));
                Unstarted::Refused(refused(handshake(GroupHandshakeFailure::Acknowledge(
                    cause,
                ))))
            })
    }

    /// The next record, waited for until `scope` stops.
    fn awaited(
        &mut self,
        scope: &Scope,
    ) -> Result<Result<Option<Incoming>, LauncherFailure>, Unstarted> {
        use rustix::event::PollFlags;
        // A readable report holds its record whole, or soon: each is one
        // write, and only `started`, five bytes, is written once a program runs.
        loop {
            scope.poll().map_err(Unstarted::Stopped)?;
            match crate::io::poll_slice(&self.0, PollFlags::IN) {
                Ok(None) => {}
                ready => {
                    return Ok(ready
                        .map_err(|error| report_read(&error))
                        .and_then(|_| self.next()));
                }
            }
        }
    }

    /// Read the next record, or `None` at EOF. Receive up to two descriptors
    /// and own each immediately so validation failure closes it.
    #[cfg(target_os = "linux")]
    fn next(&mut self) -> Result<Option<Incoming>, LauncherFailure> {
        use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags};
        let mut tag = [0];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let received = loop {
            match rustix::net::recvmsg(
                &self.0,
                &mut [io::IoSliceMut::new(&mut tag)],
                &mut control,
                RecvFlags::CMSG_CLOEXEC,
            ) {
                Err(rustix::io::Errno::INTR) => {}
                received => break received.map_err(|e| report_read(&e.into()))?,
            }
        };
        let fds = control
            .drain()
            .filter_map(|message| match message {
                RecvAncillaryMessage::ScmRights(fds) => Some(fds),
                _ => None,
            })
            .flatten()
            .collect();
        if received.bytes == 0 {
            return Ok(None);
        }
        let fd = carried(tag[0], fds, received.flags.contains(ReturnFlags::CTRUNC))
            .map_err(LauncherFailure::GroupHandshake)?;
        Record::after(tag[0], &mut self.0).map(|record| Some((record, fd)))
    }

    /// The next record; `None` at EOF.  No record here carries a descriptor,
    /// and a plain read never receives one.
    #[cfg(not(target_os = "linux"))]
    fn next(&mut self) -> Result<Option<Incoming>, LauncherFailure> {
        Record::read(&mut self.0).map(|record| record.map(|record| (record, None)))
    }

    /// The launch is reaped after its supervisor ended, so all report bytes are
    /// already buffered. Without a report, bwrap's exit `128 + n` denotes the
    /// supervisor's death by signal `n`.
    /// On macOS, which has no parent-death signal, ral then kills `program` and the
    /// group it may lead; XNU cannot have given its pid out again so soon.
    #[cfg_attr(not(target_os = "macos"), expect(unused_variables))]
    pub(crate) fn amend(mut self, program: u32, end: super::WaitOutcome) -> super::WaitOutcome {
        use super::WaitOutcome;
        let mut bytes = Vec::new();
        let drained = self
            .0
            .set_nonblocking(true)
            .and_then(|()| self.0.read_to_end(&mut bytes));
        if drained.is_err_and(|e| e.kind() != io::ErrorKind::WouldBlock) {
            return end;
        }
        match Record::read(&mut bytes.as_slice()) {
            Ok(Some(Record::Ended(status))) => WaitOutcome::from_exit_status(status),
            #[cfg(target_os = "macos")]
            Ok(None) => {
                super::signal::send(program.cast_signed(), super::signal::KILL);
                super::signal::send(-program.cast_signed(), super::signal::KILL);
                end
            }
            #[cfg(target_os = "linux")]
            Ok(None) => match end {
                WaitOutcome::Exited(code) => {
                    super::Signal::of_status(code).map_or(end, WaitOutcome::Signaled)
                }
                signaled @ WaitOutcome::Signaled(_) => signaled,
            },
            _ => end,
        }
    }
}

/// Whether `fd` is a socket: what a report is, and a macOS parcel.
pub(crate) fn is_socket(fd: BorrowedFd<'_>) -> io::Result<bool> {
    use rustix::fs::{FileType, fstat};
    Ok(FileType::from_raw_mode(fstat(fd)?.st_mode) == FileType::Socket)
}

/// The trampoline's report socket before payload startup.
pub(crate) struct StartupReporter(UnixStream);

impl StartupReporter {
    /// Use `fd` only if it is a socket.
    pub(crate) fn new(fd: OwnedFd) -> Option<Self> {
        is_socket(fd.as_fd())
            .unwrap_or(false)
            .then(|| Self(fd.into()))
    }

    fn say(&mut self, record: Record) {
        let _ = self.0.write_all(&record.into_bytes());
    }

    pub(crate) fn refused(mut self, why: LaunchFailure) {
        self.say(Record::Refused(why));
    }

    /// An `e` the OS did not raise is ral's own failure to build the exec.
    pub(crate) fn unstarted(mut self, e: &io::Error, subject: crate::fact::LaunchImageSubject) {
        self.say(e.raw_os_error().map_or_else(
            || {
                Record::Refused(LaunchFailure::Launcher(
                    LauncherFailure::NonNativeExecError {
                        subject,
                        cause: Box::new(crate::io::failure(e)),
                    },
                ))
            },
            Record::Unstarted,
        ));
    }

    /// Send a group pidfd and await acknowledgement before payload startup.
    #[cfg(target_os = "linux")]
    pub(crate) fn hand_over_group(&mut self) -> Result<(), LaunchFailure> {
        use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags};
        let group = super::group::pidfd::own_group()
            .map_err(|e| handshake(GroupHandshakeFailure::Acquire(OsFailure::from(&e))))?;
        let fds = [group.as_fd()];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        assert!(
            control.push(SendAncillaryMessage::ScmRights(&fds)),
            "the control space holds one descriptor"
        );
        rustix::net::sendmsg(
            &self.0,
            &[io::IoSlice::new(&Record::Group.into_bytes())],
            &mut control,
            SendFlags::NOSIGNAL,
        )
        .map_err(|e| {
            handshake(GroupHandshakeFailure::Send(OsFailure::from(
                &io::Error::from(e),
            )))
        })?;
        drop(group);
        let mut answer = [0];
        match self.0.read_exact(&mut answer) {
            Ok(()) if answer == [ACK] => Ok(()),
            _ => Err(handshake(GroupHandshakeFailure::Unacknowledged)),
        }
    }

    /// The program runs: all that is left to tell is how it ends.
    pub(crate) fn started(mut self, program: Pid) -> ExitReporter {
        self.say(Record::Started(program.as_raw_pid()));
        ExitReporter(self)
    }
}

/// A supervisor's report once its program runs.
pub(crate) struct ExitReporter(StartupReporter);

impl ExitReporter {
    pub(crate) fn ended(mut self, status: ExitStatus) {
        self.0.say(Record::Ended(status));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(record: Record) -> Option<Record> {
        Record::read(&mut record.into_bytes().as_slice()).expect("a written record reads")
    }

    #[test]
    fn every_record_reads_back_as_written() {
        let records = || {
            [
                Record::Refused(LaunchFailure::Warrant(
                    crate::fact::WarrantFailure::MissingSeals,
                )),
                Record::Unstarted(libc::ENOENT),
                Record::Group,
                Record::Started(7),
                Record::Ended(ExitStatus::from_raw(139 << 8)),
                Record::Ended(ExitStatus::from_raw(libc::SIGSEGV)),
            ]
        };
        for (record, expected) in records().into_iter().zip(records()) {
            assert_eq!(round_trip(record), Some(expected));
        }
        assert_eq!(Record::read(&mut [].as_slice()).unwrap(), None);
    }

    #[test]
    fn a_cut_or_unknown_record_is_an_error_not_an_end() {
        let ended = Record::Ended(ExitStatus::from_raw(0)).into_bytes();
        for bytes in [&ended[..3], &[REFUSED, 4, 0][..]] {
            assert!(Record::read(&mut &bytes[..]).is_err(), "{bytes:?}");
        }
        assert_eq!(
            Record::read(&mut [9].as_slice()),
            Err(LauncherFailure::ReportUnknownTag(9))
        );
        assert!(matches!(
            Record::read(&mut [REFUSED, 1, 0, b'{'].as_slice()),
            Err(LauncherFailure::ReportDecode(_))
        ));
    }

    /// A program can stop its supervisor before `started`, leaving the
    /// report open and silent: the scope's stop ends the wait.
    #[test]
    fn a_stop_ends_the_wait_on_an_open_silent_report() {
        use crate::process::{CancelCause, POLL_SLICE, SessionScope};
        let (reader, _writer) = crate::process::cloexec_socketpair().expect("socketpair");
        let scope = SessionScope::default().child();
        let stopper = scope.clone();
        let stop = std::thread::spawn(move || {
            std::thread::sleep(POLL_SLICE);
            stopper.cancel(CancelCause::Interrupted);
        });
        let heard = ReportReader(reader).first(&scope, || {
            panic!("a report whose writer is open has not vanished")
        });
        stop.join().expect("the stopper");
        assert!(
            matches!(&heard, Err(Unstarted::Stopped(stop)) if stop.cause == CancelCause::Interrupted),
            "{heard:?}"
        );
    }

    /// `record`'s bytes, sent with `fds` riding the tag, and the writer,
    /// held open so that nothing reads as EOF.
    #[cfg(target_os = "linux")]
    fn said(record: Record, fds: &[BorrowedFd<'_>]) -> (ReportReader, UnixStream) {
        use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags};
        let (reader, writer) = crate::process::cloexec_socketpair().expect("socketpair");
        let mut space = vec![MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(fds.len()))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !fds.is_empty() {
            assert!(control.push(SendAncillaryMessage::ScmRights(fds)));
        }
        rustix::net::sendmsg(
            &writer,
            &[io::IoSlice::new(&record.into_bytes())],
            &mut control,
            SendFlags::empty(),
        )
        .expect("the record is sent");
        (ReportReader(reader), writer)
    }

    #[cfg(target_os = "linux")]
    fn unheard() -> Error {
        panic!("a report whose writer is open has not vanished")
    }

    /// The launch failure `heard` was refused with.
    #[cfg(target_os = "linux")]
    fn refusal<T>(heard: Result<T, Unstarted>) -> LaunchFailure {
        crate::test_helper::refusal(heard.err().expect("refused, not admitted"))
    }

    /// Accept exactly one untruncated descriptor on group records only.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_group_is_admitted_only_as_one_descriptor_on_its_own_record() {
        use GroupHandshakeFailure::{
            DescriptorOnRecord, ExcessDescriptors, MissingDescriptor, StartedBeforeGroup,
            Truncated, Unawaited,
        };
        let scope = crate::process::SessionScope::default().child();
        let (input, output) = crate::process::cloexec_pipe().expect("pipe");
        let one = [input.as_fd()];
        let two = [input.as_fd(), output.as_fd()];
        let five = [input.as_fd(); 5];
        for (record, fds, why) in [
            (Record::Group, &[][..], MissingDescriptor),
            (Record::Group, &two[..], ExcessDescriptors),
            (Record::Group, &five[..], Truncated),
            (Record::Started(7), &one[..], DescriptorOnRecord(STARTED)),
            (Record::Started(7), &[][..], StartedBeforeGroup),
        ] {
            let shown = format!("{record:?}");
            let (mut reader, _writer) = said(record, fds);
            assert_eq!(
                refusal(reader.group(&scope, unheard)),
                handshake(why),
                "{shown} with {} descriptors",
                fds.len()
            );
        }
        let (mut reader, _writer) = said(Record::Group, &one);
        let not_a_group = refusal(reader.group(&scope, unheard));
        assert!(
            matches!(
                &not_a_group,
                LaunchFailure::Launcher(LauncherFailure::GroupHandshake(
                    GroupHandshakeFailure::NotAGroup(_)
                ))
            ),
            "{not_a_group:?}"
        );
        let (reader, _writer) = said(Record::Started(7), &one);
        assert_eq!(
            refusal(reader.first(&scope, unheard)),
            handshake(DescriptorOnRecord(STARTED))
        );
        let (reader, _writer) = said(Record::Group, &[]);
        assert_eq!(refusal(reader.first(&scope, unheard)), handshake(Unawaited));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_wait_for_a_group_ends_as_a_wait_for_a_start_does() {
        use crate::process::{CancelCause, SessionScope};
        let scope = SessionScope::default().child();
        let why = LaunchFailure::Warrant(crate::fact::WarrantFailure::MissingSeals);
        let (mut reader, _writer) = said(Record::Refused(why.clone()), &[]);
        assert_eq!(refusal(reader.group(&scope, unheard)), why);

        let gone = LaunchFailure::BatchImage("the wrapper".into());
        let (reader, writer) = crate::process::cloexec_socketpair().expect("socketpair");
        drop(writer);
        let vanished = ReportReader(reader).group(&scope, || refused(gone.clone()));
        assert_eq!(refusal(vanished), gone);

        let (reader, _writer) = crate::process::cloexec_socketpair().expect("socketpair");
        scope.cancel(CancelCause::Interrupted);
        assert!(matches!(
            ReportReader(reader).group(&scope, unheard),
            Err(Unstarted::Stopped(stop)) if stop.cause == CancelCause::Interrupted
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_supervisors_start_names_its_program() {
        let scope = crate::process::SessionScope::default().child();
        let (reader, _writer) = said(Record::Started(7), &[]);
        let started = reader.first(&scope, unheard).ok().flatten();
        assert_eq!(started.map(|(_, program)| program), Some(7));
    }

    /// The real handover, from a helper that leads its own group: the
    /// trampoline goes on only on `ACK`, never on EOF or another byte.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_trampoline_goes_on_only_once_its_group_is_acknowledged() {
        crate::isolated!(
            a_trampoline_goes_on_only_once_its_group_is_acknowledged,
            || {
                let scope = crate::process::SessionScope::default().child();
                for answer in [Some(ACK), Some(b'x'), None] {
                    let (reader, writer) =
                        crate::process::cloexec_socketpair().expect("socketpair");
                    let trampoline = std::thread::spawn(move || {
                        StartupReporter::new(writer.into())
                            .expect("a socket")
                            .hand_over_group()
                    });
                    let mut reader = ReportReader(reader);
                    let group = reader
                        .group(&scope, unheard)
                        .unwrap_or_else(|e| panic!("the helper's group is refused: {e:?}"));
                    match answer {
                        Some(ACK) => reader.acknowledge(&scope).expect("acknowledged"),
                        Some(byte) => (&reader.0).write_all(&[byte]).expect("written"),
                        None => drop(reader),
                    }
                    let went_on = trampoline.join().expect("the trampoline");
                    let expected = match answer {
                        Some(ACK) => Ok(()),
                        _ => Err(handshake(GroupHandshakeFailure::Unacknowledged)),
                    };
                    assert_eq!(went_on, expected, "answered {answer:?}");
                    drop(group);
                }
            }
        );
    }

    /// The end is read without waiting: what the supervisor told, else a
    /// silent supervisor's own signal death, whether or not a stray writer
    /// is still open.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_end_is_amended_by_what_was_told_and_never_waited_for() {
        use crate::process::{Signal, WaitOutcome};
        let told = |records: Vec<Record>| {
            let (reader, mut writer) = crate::process::cloexec_socketpair().expect("socketpair");
            for record in records {
                writer
                    .write_all(&record.into_bytes())
                    .expect("a record is written");
            }
            (ReportReader(reader), writer)
        };
        let bwrap = WaitOutcome::Exited(128 + libc::SIGKILL);
        let (ended, writer) = told(vec![Record::Ended(ExitStatus::from_raw(3 << 8))]);
        drop(writer);
        assert_eq!(ended.amend(7, bwrap), WaitOutcome::Exited(3));
        let (silent, writer) = told(vec![]);
        drop(writer);
        assert_eq!(
            silent.amend(7, bwrap),
            WaitOutcome::Signaled(Signal::new(libc::SIGKILL))
        );
        let (open, _writer) = told(vec![]);
        assert_eq!(
            open.amend(7, bwrap),
            WaitOutcome::Signaled(Signal::new(libc::SIGKILL))
        );
        let (open, _writer) = told(vec![Record::Ended(ExitStatus::from_raw(3 << 8))]);
        assert_eq!(open.amend(7, bwrap), WaitOutcome::Exited(3));
    }

    /// The longest that fits crosses whole.
    #[test]
    fn an_overlong_refusal_is_replaced_whole() {
        let limit = usize::from(u16::MAX);
        let overhead = to_datum_vec(LaunchFailure::BatchImage(String::new())).len();
        let refusal = |length: usize| LaunchFailure::BatchImage("x".repeat(length - overhead));
        let fits = refusal(limit);
        assert_eq!(to_datum_vec(fits.clone()).len(), limit);
        assert_eq!(
            round_trip(Record::Refused(fits.clone())),
            Some(Record::Refused(fits))
        );
        assert_eq!(
            round_trip(Record::Refused(refusal(limit + 1))),
            Some(Record::Refused(LaunchFailure::Launcher(
                LauncherFailure::ReportEncodingTooLarge {
                    actual: (limit + 1).into(),
                    limit: limit.into(),
                }
            )))
        );
    }
}
