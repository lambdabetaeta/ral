//! The order of every sharing change (L2): expose on the host, then mount in the guest; certify
//! the guest's unmount, then withdraw on the host. A change that cannot be confirmed ends the
//! machine, and every later call refuses.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use guest_abi::mounts::{FolderName, Mark, Reply, Request, Survivors, Tag};
use guest_abi::packet;

use crate::error::Error;
use crate::lifecycle::aside_spelling;
use crate::machine::{MAX_FOLDERS, MountError, StopEvidence, UnmountError, Withdrawn};
use crate::spec::Share;

/// Covers the guest's bulk flush, its frozen budget and a device's arrival.
const REQUEST_PATIENCE: Duration = Duration::from_secs(60);

/// Neither hypervisor bounds its half of a sharing change, so this deadline is ours; it also bounds
/// every wait on VZ's machine thread for a stop.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) const PLUG_PATIENCE: Duration = Duration::from_secs(15);

/// The tag of a backend's device with index `n`.
pub(crate) fn numbered(n: impl fmt::Display) -> Tag {
    Tag::new(format!("s{n}")).expect("`s` and a decimal index is a tag: short, with no `/` or NUL")
}

/// A stream whose blocking reads and writes give up after a timeout.
pub(crate) trait Timed: Read + Write {
    fn set_timeouts(&self, left: Option<Duration>) -> io::Result<()>;
}

#[cfg(unix)]
impl Timed for std::os::unix::net::UnixStream {
    fn set_timeouts(&self, left: Option<Duration>) -> io::Result<()> {
        self.set_read_timeout(left)
            .and_then(|()| self.set_write_timeout(left))
            .or_else(|error| {
                // XNU refuses `SO_*TIMEO` once the peer has hung up, even with a reply still
                // buffered; no read or write can then block, so the timeout is moot.
                if cfg!(target_os = "macos") && error.raw_os_error() == Some(libc::EINVAL) {
                    Ok(())
                } else {
                    Err(error)
                }
            })
    }
}

#[cfg(windows)]
impl Timed for std::net::TcpStream {
    fn set_timeouts(&self, left: Option<Duration>) -> io::Result<()> {
        self.set_read_timeout(left)?;
        self.set_write_timeout(left)
    }
}

/// A host change that did not succeed.
pub(crate) enum Outcome {
    /// Nothing changed.
    Refused(Error),
    /// A clause saying why the change may or may not have happened; terminal.
    Unknown(String),
}

/// A backend's half of a sharing change: the host side alone.
pub(crate) trait Exposure {
    /// The backend's own name for an exposed folder's device.
    type Device: Copy;
    fn tag(device: &Self::Device) -> Tag;
    fn expose(&mut self, folder: &Path, read_only: bool) -> Result<Self::Device, Outcome>;
    fn withdraw(&mut self, device: &Self::Device) -> Result<(), Outcome>;
    /// `Some` on VZ: every exposure and withdrawal is then confirmed by the guest against the mark,
    /// and a withdrawal is `Withdrawn::Vacated`; `None` (`OpenVMM`) gives `Withdrawn::Removed`.
    fn idle(&self) -> Option<&Mark>;
    /// Stops the machine at once.
    fn end(&mut self) -> StopEvidence;
}

/// Why the machine was ended, and how surely it stopped.
#[derive(Clone)]
struct Ended {
    why: String,
    stop: StopEvidence,
}

impl From<Ended> for MountError {
    fn from(Ended { why, stop }: Ended) -> Self {
        Self::Ended { why, stop }
    }
}

impl From<Ended> for UnmountError {
    fn from(Ended { why, stop }: Ended) -> Self {
        Self::Ended { why, stop }
    }
}

pub(crate) struct Shares<S, E: Exposure> {
    wire: S,
    exposure: E,
    live: BTreeMap<FolderName, E::Device>,
    /// Set once; every later call refuses with it.
    ended: Option<Ended>,
}

impl<S: Timed, E: Exposure> Shares<S, E> {
    pub(crate) const fn new(wire: S, exposure: E) -> Self {
        Self {
            wire,
            exposure,
            live: BTreeMap::new(),
            ended: None,
        }
    }

    /// The backend, for its own stop; never a sharing change.
    #[cfg(windows)]
    pub(crate) fn exposure(&mut self) -> &mut E {
        &mut self.exposure
    }

    pub(crate) fn mount(&mut self, name: &FolderName, share: &Share) -> Result<(), MountError> {
        self.alive()?;
        let root = share.resolve().map_err(MountError::Refused)?;
        if self.live.contains_key(name) {
            return Err(MountError::Refused(Error::MountRefused {
                folder: root,
                name: name.clone(),
                why: "a folder of that name is already shared".to_owned(),
            }));
        }
        if self.live.len() >= MAX_FOLDERS {
            return Err(MountError::Refused(Error::TooManyFolders {
                max: MAX_FOLDERS,
            }));
        }
        let device = match self.exposure.expose(&root, share.read_only) {
            Ok(device) => device,
            Err(Outcome::Refused(error)) => return Err(MountError::Refused(error)),
            Err(Outcome::Unknown(why)) => {
                return Err(self
                    .end(format!(
                        "while exposing {} to the machine as \u{201c}{}\u{201d}, {why}",
                        aside_spelling(&root),
                        name.as_str()
                    ))
                    .into());
            }
        };
        let request = Request::Mount {
            tag: E::tag(&device),
            name: name.clone(),
            read_only: share.read_only,
            idle: self.exposure.idle().cloned(),
        };
        match self.ask(&request)? {
            Reply::Done => {
                self.live.insert(name.clone(), device);
                Ok(())
            }
            Reply::Failed(why) => {
                self.retract(&device)?;
                Err(MountError::Refused(Error::MountRefused {
                    folder: root,
                    name: name.clone(),
                    why,
                }))
            }
            reply @ (Reply::Busy(_) | Reply::InDoubt(_)) => {
                Err(self.unexpected(&request, reply).into())
            }
        }
    }

    pub(crate) fn unmount(
        &mut self,
        name: &FolderName,
        survivors: Survivors,
    ) -> Result<Withdrawn, UnmountError> {
        self.alive()?;
        let Some(&device) = self.live.get(name) else {
            return Err(UnmountError::Refused(Error::UnmountRefused {
                name: name.clone(),
                why: "no folder of that name is shared".to_owned(),
            }));
        };
        let request = Request::Unmount {
            name: name.clone(),
            survivors,
        };
        match (self.ask(&request)?, survivors) {
            (Reply::Done, _) => {
                self.live.remove(name);
                self.retract(&device)?;
                Ok(self
                    .exposure
                    .idle()
                    .map_or(Withdrawn::Removed, |_| Withdrawn::Vacated))
            }
            (Reply::Busy(holders), Survivors::Spare) => Err(UnmountError::Busy(holders)),
            (Reply::Failed(why), _) => Err(UnmountError::Refused(Error::UnmountRefused {
                name: name.clone(),
                why,
            })),
            (reply @ (Reply::Busy(_) | Reply::InDoubt(_)), _) => {
                Err(self.unexpected(&request, reply).into())
            }
        }
    }

    /// Withdraws `device` on the host; on VZ the guest must then see its slot idle.
    fn retract(&mut self, device: &E::Device) -> Result<(), Ended> {
        let tag = E::tag(device);
        self.exposure.withdraw(device).map_err(|outcome| {
            let why = match outcome {
                Outcome::Refused(error) => error.worded(aside_spelling).to_string(),
                Outcome::Unknown(why) => why,
            };
            self.end(format!(
                "while withdrawing tag `{}` on the host, {why}",
                tag.as_str()
            ))
        })?;
        let Some(idle) = self.exposure.idle().cloned() else {
            return Ok(());
        };
        let request = Request::Vacated { tag, idle };
        match self.ask(&request)? {
            Reply::Done => Ok(()),
            reply @ (Reply::Busy(_) | Reply::Failed(_) | Reply::InDoubt(_)) => {
                Err(self.unexpected(&request, reply))
            }
        }
    }

    fn ask(&mut self, request: &Request) -> Result<Reply, Ended> {
        exchange(&mut self.wire, request)
            .map_err(|why| self.end(format!("while {}, {why}", doing(request))))
    }

    fn unexpected(&mut self, request: &Request, reply: Reply) -> Ended {
        let why = match reply {
            Reply::InDoubt(why) => {
                format!("the guest could not tell what had happened, and powers off: {why}")
            }
            Reply::Done => "the guest answered Done, which it never sends here".to_owned(),
            Reply::Busy(text) => {
                format!("the guest answered Busy, which it never sends here: {text}")
            }
            Reply::Failed(text) => {
                format!("the guest answered Failed, which it never sends here: {text}")
            }
        };
        self.end(format!("while {}, {why}", doing(request)))
    }

    fn end(&mut self, why: String) -> Ended {
        let ended = Ended {
            why,
            stop: self.exposure.end(),
        };
        self.ended = Some(ended.clone());
        ended
    }

    fn alive(&self) -> Result<(), Ended> {
        self.ended.clone().map_or(Ok(()), Err)
    }
}

/// Never names the mark.
fn doing(request: &Request) -> String {
    match request {
        Request::Mount { tag, name, .. } => format!(
            "mounting \u{201c}{}\u{201d} from tag `{}` in the guest",
            name.as_str(),
            tag.as_str()
        ),
        Request::Unmount { name, .. } => {
            format!("unmounting \u{201c}{}\u{201d} in the guest", name.as_str())
        }
        Request::Vacated { tag, .. } => format!(
            "having the guest confirm that tag `{}` no longer serves a folder",
            tag.as_str()
        ),
    }
}

/// One request and its reply, both within `REQUEST_PATIENCE`.
fn exchange<S: Timed>(wire: &mut S, request: &Request) -> Result<Reply, String> {
    let mut wire = Bounded {
        stream: wire,
        deadline: Instant::now() + REQUEST_PATIENCE,
    };
    packet::write_frame(&mut wire, &request.encode()).map_err(lost)?;
    let frame = packet::read_frame(&mut wire).map_err(lost)?;
    Reply::decode(&frame).map_err(|why| format!("the guest's reply was malformed: {why}"))
}

fn lost(error: packet::Error) -> String {
    match error {
        packet::Error::Empty => "an empty frame crossed the mounts wire".to_owned(),
        packet::Error::Oversize { len, limit } => {
            format!("a {len}-byte frame crossed the mounts wire, over its {limit}-byte limit")
        }
        packet::Error::Io(cause) => match cause.kind() {
            ErrorKind::WouldBlock | ErrorKind::TimedOut => format!(
                "the guest did not answer within {}s",
                REQUEST_PATIENCE.as_secs()
            ),
            ErrorKind::UnexpectedEof => "the guest closed the mounts wire".to_owned(),
            _ => format!("the mounts wire failed: {cause}"),
        },
    }
}

/// Every read and write gives up at `deadline`, however the guest paces its bytes.
struct Bounded<'a, S> {
    stream: &'a mut S,
    deadline: Instant,
}

impl<S: Timed> Bounded<'_, S> {
    fn arm(&self) -> io::Result<()> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        self.stream.set_timeouts(Some(left))
    }
}

impl<S: Timed> Read for Bounded<'_, S> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.arm()?;
        self.stream.read(buffer)
    }
}

impl<S: Timed> Write for Bounded<'_, S> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.arm()?;
        self.stream.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::thread::{self, JoinHandle};

    const MARK: &str = "0123456789abcdef0123456789abcdef";

    #[derive(Default)]
    struct Fake {
        idle: Option<Mark>,
        next: u32,
        log: Vec<String>,
        expose: Option<fn() -> Outcome>,
        withdraw: Option<fn() -> Outcome>,
    }

    impl Exposure for Fake {
        type Device = u32;

        fn tag(device: &u32) -> Tag {
            numbered(device)
        }

        fn expose(&mut self, _folder: &Path, _read_only: bool) -> Result<u32, Outcome> {
            if let Some(outcome) = self.expose {
                return Err(outcome());
            }
            let device = self.next;
            self.next += 1;
            self.log
                .push(format!("expose {}", Self::tag(&device).as_str()));
            Ok(device)
        }

        fn withdraw(&mut self, device: &u32) -> Result<(), Outcome> {
            if let Some(outcome) = self.withdraw {
                return Err(outcome());
            }
            self.log
                .push(format!("withdraw {}", Self::tag(device).as_str()));
            Ok(())
        }

        fn idle(&self) -> Option<&Mark> {
            self.idle.as_ref()
        }

        fn end(&mut self) -> StopEvidence {
            self.log.push("end".to_owned());
            StopEvidence::Confirmed
        }
    }

    fn vz() -> Fake {
        Fake {
            idle: Some(Mark::new(MARK.to_owned()).unwrap()),
            ..Fake::default()
        }
    }

    /// Answers each request with the next frame, then hangs up.
    fn guest(frames: Vec<Vec<u8>>) -> (UnixStream, JoinHandle<Vec<Request>>) {
        let (host, mut guest) = UnixStream::pair().unwrap();
        let seen = thread::spawn(move || {
            let mut seen = Vec::new();
            for frame in frames {
                let Ok(request) = packet::read_frame(&mut guest) else {
                    break;
                };
                seen.push(Request::decode(&request).unwrap());
                packet::write_frame(&mut guest, &frame).unwrap();
            }
            seen
        });
        (host, seen)
    }

    fn replies(replies: &[Reply]) -> Vec<Vec<u8>> {
        replies.iter().map(Reply::encode).collect()
    }

    fn name(text: &str) -> FolderName {
        FolderName::new(text.to_owned()).unwrap()
    }

    fn tag(text: &str) -> Tag {
        Tag::new(text.to_owned()).unwrap()
    }

    fn folder() -> (tempfile::TempDir, Share) {
        let dir = tempfile::tempdir().unwrap();
        let share = Share {
            folder: dir.path().to_path_buf(),
            read_only: false,
        };
        (dir, share)
    }

    fn mount(name: &FolderName, tag: Tag, idle: Option<&str>) -> Request {
        Request::Mount {
            tag,
            name: name.clone(),
            read_only: false,
            idle: idle.map(|mark| Mark::new(mark.to_owned()).unwrap()),
        }
    }

    fn mount_ended(result: Result<(), MountError>) -> String {
        match result {
            Err(MountError::Ended {
                why,
                stop: StopEvidence::Confirmed,
            }) => why,
            other => panic!("expected the machine to end, got {other:?}"),
        }
    }

    fn unmount_ended(result: Result<Withdrawn, UnmountError>) -> String {
        match result {
            Err(UnmountError::Ended {
                why,
                stop: StopEvidence::Confirmed,
            }) => why,
            other => panic!("expected the machine to end, got {other:?}"),
        }
    }

    #[test]
    fn openvmm_exposes_before_mounting_and_unmounts_before_withdrawing() {
        let (_dir, share) = folder();
        let a = name("A");
        let (wire, seen) = guest(replies(&[Reply::Done, Reply::Done]));
        let mut shares = Shares::new(wire, Fake::default());
        shares.mount(&a, &share).unwrap();
        assert_eq!(shares.exposure.log, ["expose s0"]);
        assert_eq!(
            shares.unmount(&a, Survivors::Spare).unwrap(),
            Withdrawn::Removed
        );
        assert_eq!(shares.exposure.log, ["expose s0", "withdraw s0"]);
        drop(shares);
        assert_eq!(
            seen.join().unwrap(),
            [
                mount(&a, tag("s0"), None),
                Request::Unmount {
                    name: a,
                    survivors: Survivors::Spare
                }
            ]
        );
    }

    #[test]
    fn vz_sends_the_mark_and_confirms_every_withdrawal() {
        let (_dir, share) = folder();
        let a = name("A");
        let (wire, seen) = guest(replies(&[Reply::Done, Reply::Done, Reply::Done]));
        let mut shares = Shares::new(wire, vz());
        shares.mount(&a, &share).unwrap();
        assert_eq!(
            shares.unmount(&a, Survivors::Stop).unwrap(),
            Withdrawn::Vacated
        );
        drop(shares);
        assert_eq!(
            seen.join().unwrap(),
            [
                mount(&a, tag("s0"), Some(MARK)),
                Request::Unmount {
                    name: a,
                    survivors: Survivors::Stop
                },
                Request::Vacated {
                    tag: tag("s0"),
                    idle: Mark::new(MARK.to_owned()).unwrap()
                }
            ]
        );
    }

    #[test]
    fn a_refused_mount_is_rolled_back_and_confirmed_before_it_is_reported() {
        let (_dir, share) = folder();
        let a = name("A");
        let (wire, seen) = guest(replies(&[
            Reply::Failed("the hypervisor did not apply the share".to_owned()),
            Reply::Done,
        ]));
        let mut shares = Shares::new(wire, vz());
        assert!(matches!(
            shares.mount(&a, &share),
            Err(MountError::Refused(Error::MountRefused { why, .. }))
                if why == "the hypervisor did not apply the share"
        ));
        assert_eq!(shares.exposure.log, ["expose s0", "withdraw s0"]);
        assert!(shares.live.is_empty());
        drop(shares);
        assert!(matches!(
            seen.join().unwrap().as_slice(),
            [Request::Mount { .. }, Request::Vacated { .. }]
        ));
    }

    #[test]
    fn busy_under_spare_changes_nothing() {
        let (_dir, share) = folder();
        let a = name("A");
        let (wire, _seen) = guest(replies(&[
            Reply::Done,
            Reply::Busy("sleep (pid 7)".to_owned()),
        ]));
        let mut shares = Shares::new(wire, Fake::default());
        shares.mount(&a, &share).unwrap();
        assert!(matches!(
            shares.unmount(&a, Survivors::Spare),
            Err(UnmountError::Busy(holders)) if holders == "sleep (pid 7)"
        ));
        assert_eq!(shares.exposure.log, ["expose s0"]);
        assert!(shares.live.contains_key(&a));
    }

    #[test]
    fn busy_under_stop_breaks_the_contract_and_ends_the_machine() {
        let (_dir, share) = folder();
        let a = name("A");
        let (wire, _seen) = guest(replies(&[
            Reply::Done,
            Reply::Busy("sleep (pid 7)".to_owned()),
        ]));
        let mut shares = Shares::new(wire, Fake::default());
        shares.mount(&a, &share).unwrap();
        unmount_ended(shares.unmount(&a, Survivors::Stop));
        assert_eq!(shares.exposure.log, ["expose s0", "end"]);
    }

    #[test]
    fn a_failed_unmount_leaves_the_folder_shared() {
        let (_dir, share) = folder();
        let a = name("A");
        let (wire, _seen) = guest(replies(&[
            Reply::Done,
            Reply::Failed("engine 12 holds it".to_owned()),
        ]));
        let mut shares = Shares::new(wire, Fake::default());
        shares.mount(&a, &share).unwrap();
        assert!(matches!(
            shares.unmount(&a, Survivors::Stop),
            Err(UnmountError::Refused(Error::UnmountRefused { .. }))
        ));
        assert!(shares.live.contains_key(&a));
        assert_eq!(shares.exposure.log, ["expose s0"]);
    }

    #[test]
    fn in_doubt_ends_the_machine_and_every_later_call_refuses_untouched() {
        let (_dir, share) = folder();
        let a = name("A");
        let (wire, seen) = guest(replies(&[
            Reply::Done,
            Reply::InDoubt("thaw failed".to_owned()),
        ]));
        let mut shares = Shares::new(wire, Fake::default());
        shares.mount(&a, &share).unwrap();
        let why = unmount_ended(shares.unmount(&a, Survivors::Spare));
        assert!(why.contains("thaw failed"), "{why}");
        assert_eq!(mount_ended(shares.mount(&name("B"), &share)), why);
        assert_eq!(unmount_ended(shares.unmount(&a, Survivors::Stop)), why);
        assert_eq!(shares.exposure.log, ["expose s0", "end"]);
        drop(shares);
        assert_eq!(seen.join().unwrap().len(), 2);
    }

    #[test]
    fn a_malformed_reply_ends_the_machine() {
        let (_dir, share) = folder();
        let (wire, _seen) = guest(vec![vec![9]]);
        let mut shares = Shares::new(wire, Fake::default());
        let why = mount_ended(shares.mount(&name("A"), &share));
        assert!(why.contains("malformed"), "{why}");
        assert_eq!(shares.exposure.log, ["expose s0", "end"]);
    }

    #[test]
    fn a_guest_that_hangs_up_ends_the_machine() {
        let (_dir, share) = folder();
        let (wire, _seen) = guest(Vec::new());
        let mut shares = Shares::new(wire, vz());
        mount_ended(shares.mount(&name("A"), &share));
        assert_eq!(shares.exposure.log, ["expose s0", "end"]);
    }

    #[test]
    fn a_slot_left_serving_a_folder_ends_the_machine() {
        let (_dir, share) = folder();
        let (wire, _seen) = guest(replies(&[
            Reply::Failed("no such tag".to_owned()),
            Reply::InDoubt("the mark is not there".to_owned()),
        ]));
        let mut shares = Shares::new(wire, vz());
        mount_ended(shares.mount(&name("A"), &share));
        assert_eq!(shares.exposure.log, ["expose s0", "withdraw s0", "end"]);
    }

    #[test]
    fn the_ninth_folder_is_refused_before_it_is_exposed() {
        let dirs: Vec<_> = (0..=MAX_FOLDERS).map(|_| folder()).collect();
        let (wire, _seen) = guest(replies(&vec![Reply::Done; MAX_FOLDERS]));
        let mut shares = Shares::new(wire, Fake::default());
        for (n, (_, share)) in dirs.iter().enumerate().take(MAX_FOLDERS) {
            shares.mount(&name(&format!("F{n}")), share).unwrap();
        }
        assert!(matches!(
            shares.mount(&name("one too many"), &dirs[MAX_FOLDERS].1),
            Err(MountError::Refused(Error::TooManyFolders {
                max: MAX_FOLDERS
            }))
        ));
        assert_eq!(shares.exposure.log.len(), MAX_FOLDERS);
    }

    #[test]
    fn names_are_checked_before_anything_changes() {
        let (_dir, share) = folder();
        let a = name("A");
        let (wire, seen) = guest(replies(&[Reply::Done]));
        let mut shares = Shares::new(wire, Fake::default());
        assert!(matches!(
            shares.unmount(&a, Survivors::Spare),
            Err(UnmountError::Refused(Error::UnmountRefused { .. }))
        ));
        shares.mount(&a, &share).unwrap();
        assert!(matches!(
            shares.mount(&a, &share),
            Err(MountError::Refused(Error::MountRefused { .. }))
        ));
        assert_eq!(shares.exposure.log, ["expose s0"]);
        drop(shares);
        assert_eq!(seen.join().unwrap().len(), 1);
    }

    #[test]
    fn a_missing_folder_is_refused_before_it_is_exposed() {
        let missing = tempfile::tempdir().unwrap().path().join("nowhere");
        let (wire, _seen) = guest(Vec::new());
        let mut shares = Shares::new(wire, Fake::default());
        let share = Share {
            folder: missing.clone(),
            read_only: true,
        };
        assert!(matches!(
            shares.mount(&name("A"), &share),
            Err(MountError::Refused(Error::NoSuchFolder(path))) if path == missing
        ));
        assert_eq!(shares.exposure.log, Vec::<String>::new());
    }

    #[test]
    fn a_refused_exposure_changes_nothing_and_an_unknown_one_ends_the_machine() {
        let (_dir, share) = folder();
        let (wire, _seen) = guest(Vec::new());
        let mut shares = Shares::new(
            wire,
            Fake {
                expose: Some(|| Outcome::Refused(Error::NotAFileUrl(PathBuf::new()))),
                ..Fake::default()
            },
        );
        assert!(matches!(
            shares.mount(&name("A"), &share),
            Err(MountError::Refused(Error::NotAFileUrl(_)))
        ));
        shares.exposure.expose = Some(|| Outcome::Unknown("the worker vanished".to_owned()));
        let why = mount_ended(shares.mount(&name("A"), &share));
        assert!(why.contains("the worker vanished"), "{why}");
    }

    #[test]
    fn a_withdrawal_the_host_refuses_ends_the_machine() {
        let (_dir, share) = folder();
        let a = name("A");
        let (wire, _seen) = guest(replies(&[Reply::Done, Reply::Done]));
        let mut shares = Shares::new(wire, Fake::default());
        shares.mount(&a, &share).unwrap();
        shares.exposure.withdraw = Some(|| Outcome::Refused(Error::NoBackend));
        let why = unmount_ended(shares.unmount(&a, Survivors::Spare));
        assert!(why.contains("withdrawing tag `s0`"), "{why}");
    }
}
