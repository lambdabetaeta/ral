//! The report socket: what a confined launch's trampoline says of its program.
//!
//! A record is a tag byte and its payload, each in one `write`.  The parent
//! reads the first to learn whether the program started and, on Linux, where
//! the trampoline supervises, the last for how it ended.  A socket, not a
//! pipe: no same-uid process can reopen it through `/proc/<pid>/fd` to forge
//! a record, and it carries descriptors.  On Linux a kept launch's trampoline
//! first hands over its group, a pidfd on the `GROUP` tag, and starts nothing
//! until the parent answers `ACK` on the same socket.

use super::launch::{Unstarted, refused};
use crate::data::json::{from_datum_slice, to_datum_vec};
use crate::error::Error;
use crate::fact::{
    GroupHandshakeFailure, LaunchFailure, LauncherFailure, LauncherFailureReportEncodingTooLarge,
};
use crate::process::Scope;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
#[cfg(target_os = "linux")]
use {super::group::pidfd::PayloadGroup, crate::fact::OsFailure, std::mem::MaybeUninit};

/// What the trampoline says, each at most once, in this order.
#[derive(Debug, PartialEq, Eq)]
enum Record {
    /// Nothing ran: the warrant could not be received or its confinement entered.
    Refused(LaunchFailure),
    /// The confinement was entered; the program's spawn or `execve` failed.
    Unstarted(i32),
    /// Linux, a kept launch: the payload's group, a pidfd riding the tag.
    Group,
    /// Linux: the program runs.
    Started,
    /// Linux: the program ended so.
    Ended(ExitStatus),
}

const REFUSED: u8 = 1;
const UNSTARTED: u8 = 2;
pub(super) const STARTED: u8 = 3;
const ENDED: u8 = 4;
pub(super) const GROUP: u8 = 5;
/// The parent's one word: it holds the group, so the program may start.
#[cfg(target_os = "linux")]
const ACK: u8 = 6;

impl Record {
    fn bytes(&self) -> Vec<u8> {
        match self {
            Self::Refused(why) => {
                let mut bytes = to_datum_vec(why);
                if bytes.len() > usize::from(u16::MAX) {
                    bytes = to_datum_vec(&LaunchFailure::Launcher(
                        LauncherFailure::ReportEncodingTooLarge(
                            LauncherFailureReportEncodingTooLarge {
                                actual: bytes.len().into(),
                                limit: usize::from(u16::MAX).into(),
                            },
                        ),
                    ));
                }
                let len =
                    u16::try_from(bytes.len()).expect("the overflow refusal fits the envelope");
                [&[REFUSED][..], &len.to_ne_bytes(), &bytes].concat()
            }
            Self::Unstarted(errno) => [&[UNSTARTED][..], &errno.to_ne_bytes()].concat(),
            Self::Group => vec![GROUP],
            Self::Started => vec![STARTED],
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
            STARTED => Self::Started,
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
type Heard = (Record, Option<OwnedFd>);

/// Why the program did not start, from what was heard instead of the
/// record awaited: nothing, a refusal, or a record out of turn.
fn unstarted(
    heard: Result<Option<Heard>, LauncherFailure>,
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
            Record::Started => launcher(LauncherFailure::GroupHandshake(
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

/// The descriptor on `tag`'s record: a group record's one, and no other.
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

    /// Our writer goes once the child holds its own: EOF then means every
    /// copy in the child's tree is closed.
    pub(crate) fn forked(self) -> Testimony {
        drop(self.writer);
        Testimony(self.reader)
    }
}

/// The report's read end, the parent's only end once the child is forked.
pub(crate) struct Testimony(UnixStream);

impl Testimony {
    /// The trampoline's first word: `Ok` once its program runs.  On macOS
    /// EOF says so, the writer being close-on-exec; on Linux it is an
    /// envelope gone before its trampoline spoke, which `vanished` words.
    /// A stop on `scope` ends the wait: a Linux program can stop its
    /// supervisor before it says `started`.
    pub(crate) fn first(
        &mut self,
        scope: &Scope,
        vanished: impl FnOnce() -> Error,
    ) -> Result<(), Unstarted> {
        match self.awaited(scope)? {
            Ok(Some((Record::Started, _))) => Ok(()),
            Ok(None) if cfg!(target_os = "macos") => Ok(()),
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

    /// Tell the trampoline its group is held, so it may start the program:
    /// the go-ahead, so a stop that struck before it is honoured here.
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
    ) -> Result<Result<Option<Heard>, LauncherFailure>, Unstarted> {
        use rustix::event::PollFlags;
        // A readable report holds its record whole, or soon: each is one
        // write, and only `started`, one byte, is written once a program runs.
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

    /// The next record; `None` at EOF.  The tag is received with room for two
    /// descriptors, each owned as soon as it is parsed, so every refusal
    /// closes them.
    #[cfg(target_os = "linux")]
    fn next(&mut self) -> Result<Option<Heard>, LauncherFailure> {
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
    fn next(&mut self) -> Result<Option<Heard>, LauncherFailure> {
        Record::read(&mut self.0).map(|record| record.map(|record| (record, None)))
    }

    /// The program's end as its supervisor told it, else `envelope`, bwrap's
    /// own: a `128 + n` there with nothing told is the supervisor's death by
    /// `n`, and nothing else exits so silently.  bwrap is reaped only after
    /// its supervisor, so what is buffered then is all that was ever told: a
    /// writer still open is a stray copy a concurrent fork took before its
    /// `execve`, which never writes.  So the buffer is read as final, without
    /// waiting, on the reaper's thread.
    #[cfg(target_os = "linux")]
    pub(crate) fn amend(mut self, envelope: super::WaitOutcome) -> super::WaitOutcome {
        use super::{Signal, WaitOutcome};
        let mut told = Vec::new();
        let drained = self
            .0
            .set_nonblocking(true)
            .and_then(|()| self.0.read_to_end(&mut told));
        if drained.is_err_and(|e| e.kind() != io::ErrorKind::WouldBlock) {
            return envelope;
        }
        match Record::read(&mut told.as_slice()) {
            Ok(Some(Record::Ended(status))) => WaitOutcome::from_exit_status(status),
            Ok(None) => match envelope {
                WaitOutcome::Exited(code) => {
                    Signal::of_status(code).map_or(envelope, WaitOutcome::Signaled)
                }
                signaled @ WaitOutcome::Signaled(_) => signaled,
            },
            _ => envelope,
        }
    }
}

/// Whether `fd` is a socket: what a report is, and a macOS parcel.
pub(crate) fn is_socket(fd: BorrowedFd<'_>) -> io::Result<bool> {
    use rustix::fs::{FileType, fstat};
    Ok(FileType::from_raw_mode(fstat(fd)?.st_mode) == FileType::Socket)
}

/// The trampoline's end of the report socket, before its program runs.  A
/// write that fails finds the parent gone, and so nobody to tell.
pub(crate) struct Witness(UnixStream);

impl Witness {
    /// `fd`, if it is a socket: no other file is ral's report.
    pub(crate) fn new(fd: OwnedFd) -> Option<Self> {
        is_socket(fd.as_fd())
            .unwrap_or(false)
            .then(|| Self(fd.into()))
    }

    fn say(&mut self, record: &Record) {
        let _ = self.0.write_all(&record.bytes());
    }

    pub(crate) fn refused(mut self, why: &LaunchFailure) {
        self.say(&Record::Refused(why.clone()));
    }

    /// An `e` the OS did not raise is ral's own failure to build the exec.
    pub(crate) fn unstarted(mut self, e: &io::Error, subject: crate::fact::LaunchImageSubject) {
        self.say(&e.raw_os_error().map_or_else(
            || {
                Record::Refused(LaunchFailure::Launcher(
                    LauncherFailure::NonNativeExecError(
                        crate::fact::LauncherFailureNonNativeExecError {
                            subject,
                            cause: Box::new(crate::io::failure(e)),
                        },
                    ),
                ))
            },
            Record::Unstarted,
        ));
    }

    /// Hand the parent a pidfd on this process's group, then wait for its
    /// acknowledgement: nothing starts before ral holds the group.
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
            &[io::IoSlice::new(&Record::Group.bytes())],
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
    #[cfg(target_os = "linux")]
    pub(crate) fn started(mut self) -> Running {
        self.say(&Record::Started);
        Running(self)
    }
}

/// Linux: the report once its program runs.
#[cfg(target_os = "linux")]
pub(crate) struct Running(Witness);

#[cfg(target_os = "linux")]
impl Running {
    pub(crate) fn ended(mut self, status: ExitStatus) {
        self.0.say(&Record::Ended(status));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(record: &Record) -> Option<Record> {
        Record::read(&mut record.bytes().as_slice()).expect("a written record reads")
    }

    #[test]
    fn every_record_reads_back_as_written() {
        for record in [
            Record::Refused(LaunchFailure::Warrant(crate::fact::WarrantFailure::Magic)),
            Record::Unstarted(libc::ENOENT),
            Record::Group,
            Record::Started,
            Record::Ended(ExitStatus::from_raw(139 << 8)),
            Record::Ended(ExitStatus::from_raw(libc::SIGSEGV)),
        ] {
            assert_eq!(round_trip(&record).as_ref(), Some(&record));
        }
        assert_eq!(Record::read(&mut [].as_slice()).unwrap(), None);
    }

    #[test]
    fn a_cut_or_unknown_record_is_an_error_not_an_end() {
        let ended = Record::Ended(ExitStatus::from_raw(0)).bytes();
        for bytes in [&ended[..3], &[9][..], &[REFUSED, 4, 0][..]] {
            assert!(Record::read(&mut &bytes[..]).is_err(), "{bytes:?}");
        }
    }

    /// A program can stop its supervisor before `started`, leaving the
    /// report open and silent: the scope's stop ends the wait.
    #[test]
    fn a_stop_ends_the_wait_on_an_open_silent_report() {
        use crate::process::{CancelCause, DurableRoot, POLL_SLICE};
        let (reader, _writer) = crate::process::cloexec_socketpair().expect("socketpair");
        let scope = DurableRoot::default().child();
        let stopper = scope.clone();
        let stop = std::thread::spawn(move || {
            std::thread::sleep(3 * POLL_SLICE);
            stopper.cancel(CancelCause::Interrupted);
        });
        let heard = Testimony(reader).first(&scope, || {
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
    fn said(record: &Record, fds: &[BorrowedFd<'_>]) -> (Testimony, UnixStream) {
        use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags};
        let (reader, writer) = crate::process::cloexec_socketpair().expect("socketpair");
        let mut space = vec![MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(fds.len()))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !fds.is_empty() {
            assert!(control.push(SendAncillaryMessage::ScmRights(fds)));
        }
        rustix::net::sendmsg(
            &writer,
            &[io::IoSlice::new(&record.bytes())],
            &mut control,
            SendFlags::empty(),
        )
        .expect("the record is sent");
        (Testimony(reader), writer)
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

    /// Only a group record carries a descriptor, and exactly one, whole: the
    /// group is admitted only so, and every other record refuses it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_group_is_admitted_only_as_one_descriptor_on_its_own_record() {
        use GroupHandshakeFailure::{
            DescriptorOnRecord, ExcessDescriptors, MissingDescriptor, StartedBeforeGroup,
            Truncated, Unawaited,
        };
        let scope = crate::process::DurableRoot::default().child();
        let (input, output) = crate::process::cloexec_pipe().expect("pipe");
        let one = [input.as_fd()];
        let two = [input.as_fd(), output.as_fd()];
        let five = [input.as_fd(); 5];
        for (record, fds, why) in [
            (Record::Group, &[][..], MissingDescriptor),
            (Record::Group, &two[..], ExcessDescriptors),
            (Record::Group, &five[..], Truncated),
            (Record::Started, &one[..], DescriptorOnRecord(STARTED)),
            (Record::Started, &[][..], StartedBeforeGroup),
        ] {
            let (mut testimony, _writer) = said(&record, fds);
            assert_eq!(
                refusal(testimony.group(&scope, unheard)),
                handshake(why),
                "{record:?} with {} descriptors",
                fds.len()
            );
        }
        let (mut testimony, _writer) = said(&Record::Group, &one);
        let not_a_group = refusal(testimony.group(&scope, unheard));
        assert!(
            matches!(
                &not_a_group,
                LaunchFailure::Launcher(LauncherFailure::GroupHandshake(
                    GroupHandshakeFailure::NotAGroup(_)
                ))
            ),
            "{not_a_group:?}"
        );
        let (mut testimony, _writer) = said(&Record::Started, &one);
        assert_eq!(
            refusal(testimony.first(&scope, unheard)),
            handshake(DescriptorOnRecord(STARTED))
        );
        let (mut testimony, _writer) = said(&Record::Group, &[]);
        assert_eq!(
            refusal(testimony.first(&scope, unheard)),
            handshake(Unawaited)
        );
    }

    /// Before its group, a trampoline's refusal is relayed, its envelope's
    /// end is `vanished`'s to word, and a stop ends the wait.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_wait_for_a_group_ends_as_a_wait_for_a_start_does() {
        use crate::process::{CancelCause, DurableRoot};
        let scope = DurableRoot::default().child();
        let why = LaunchFailure::Warrant(crate::fact::WarrantFailure::Magic);
        let (mut testimony, _writer) = said(&Record::Refused(why.clone()), &[]);
        assert_eq!(refusal(testimony.group(&scope, unheard)), why);

        let gone = LaunchFailure::BatchImage("the envelope".into());
        let (reader, writer) = crate::process::cloexec_socketpair().expect("socketpair");
        drop(writer);
        let vanished = Testimony(reader).group(&scope, || refused(gone.clone()));
        assert_eq!(refusal(vanished), gone);

        let (reader, _writer) = crate::process::cloexec_socketpair().expect("socketpair");
        scope.cancel(CancelCause::Interrupted);
        assert!(matches!(
            Testimony(reader).group(&scope, unheard),
            Err(Unstarted::Stopped(stop)) if stop.cause == CancelCause::Interrupted
        ));
    }

    /// The real handover, from a helper that leads its own group: the
    /// trampoline goes on only on `ACK`, never on EOF or another byte.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_trampoline_goes_on_only_once_its_group_is_acknowledged() {
        crate::isolated!(
            a_trampoline_goes_on_only_once_its_group_is_acknowledged,
            || {
                let scope = crate::process::DurableRoot::default().child();
                for answer in [Some(ACK), Some(b'x'), None] {
                    let (reader, writer) =
                        crate::process::cloexec_socketpair().expect("socketpair");
                    let trampoline = std::thread::spawn(move || {
                        Witness::new(writer.into())
                            .expect("a socket")
                            .hand_over_group()
                    });
                    let mut testimony = Testimony(reader);
                    let group = testimony
                        .group(&scope, unheard)
                        .unwrap_or_else(|e| panic!("the helper's group is refused: {e:?}"));
                    match answer {
                        Some(ACK) => testimony.acknowledge(&scope).expect("acknowledged"),
                        Some(byte) => (&testimony.0).write_all(&[byte]).expect("written"),
                        None => drop(testimony),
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
        let told = |records: &[Record]| {
            let (reader, mut writer) = crate::process::cloexec_socketpair().expect("socketpair");
            for record in records {
                writer
                    .write_all(&record.bytes())
                    .expect("a record is written");
            }
            (Testimony(reader), writer)
        };
        let bwrap = WaitOutcome::Exited(128 + libc::SIGKILL);
        let (ended, writer) = told(&[Record::Ended(ExitStatus::from_raw(3 << 8))]);
        drop(writer);
        assert_eq!(ended.amend(bwrap), WaitOutcome::Exited(3));
        let (silent, writer) = told(&[]);
        drop(writer);
        assert_eq!(
            silent.amend(bwrap),
            WaitOutcome::Signaled(Signal::new(libc::SIGKILL))
        );
        let (open, _writer) = told(&[]);
        assert_eq!(
            open.amend(bwrap),
            WaitOutcome::Signaled(Signal::new(libc::SIGKILL))
        );
        let (open, _writer) = told(&[Record::Ended(ExitStatus::from_raw(3 << 8))]);
        assert_eq!(open.amend(bwrap), WaitOutcome::Exited(3));
    }

    #[test]
    fn an_overlong_refusal_is_replaced_whole() {
        let failure = LaunchFailure::BatchImage("é".repeat(usize::from(u16::MAX)));
        let actual = to_datum_vec(&failure).len();
        assert_eq!(
            round_trip(&Record::Refused(failure)),
            Some(Record::Refused(LaunchFailure::Launcher(
                LauncherFailure::ReportEncodingTooLarge(LauncherFailureReportEncodingTooLarge {
                    actual: actual.into(),
                    limit: usize::from(u16::MAX).into(),
                })
            )))
        );
    }

    #[test]
    fn a_near_limit_whole_refusal_crosses_a_socket_with_concurrent_reading() {
        let mut failure = LaunchFailure::BatchImage(String::new());
        let overhead = to_datum_vec(&failure).len();
        let length = usize::from(u16::MAX) - overhead;
        failure = LaunchFailure::BatchImage("x".repeat(length));
        assert_eq!(to_datum_vec(&failure).len(), usize::from(u16::MAX));
        let (mut reader, writer) = crate::process::cloexec_socketpair().unwrap();
        let expected = failure.clone();
        let sender = std::thread::spawn(move || {
            Witness::new(writer.into()).unwrap().refused(&failure);
        });
        assert_eq!(
            Record::read(&mut reader).unwrap(),
            Some(Record::Refused(expected))
        );
        sender.join().unwrap();
        assert_eq!(Record::read(&mut reader).unwrap(), None);
    }

    #[test]
    fn malformed_refusals_keep_decode_evidence() {
        let bytes = [REFUSED, 1, 0, b'{'];
        assert!(matches!(
            Record::read(&mut bytes.as_slice()),
            Err(LauncherFailure::ReportDecode(_))
        ));
        assert_eq!(
            Record::read(&mut [9].as_slice()),
            Err(LauncherFailure::ReportUnknownTag(9))
        );
    }
}
