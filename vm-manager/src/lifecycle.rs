#![allow(
    clippy::disallowed_macros,
    reason = "[silent:vm-host] a host aside with no ral shell to print through"
)]

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use guest_abi::mounts::Mark;

use crate::error::{Act, Error, GuestConsole, HostFile, Wire};
use crate::machine::{Socket, Wires};
use crate::site::{Silent, site};

pub(crate) const BOOT_TIMEOUT: Duration = Duration::from_mins(1);
/// How often a wait that cannot block on its event looks again.
pub(crate) const PULSE: Duration = Duration::from_millis(50);
#[cfg(any(target_os = "macos", windows))]
pub(crate) const GUEST_DIAL_PATIENCE: Duration = Duration::from_secs(5);
/// The guest formats it on every boot; it is sparse, so only written blocks occupy the host.
#[cfg(any(target_os = "macos", windows))]
pub(crate) const SESSION_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// `OpenVMM`'s RPC socket, bound relative to the session directory.
pub(crate) const RPC_SOCKET: &str = "r.sock";
/// `OpenVMM`'s hybrid vsock relay; a guest→host listener for port `n` is `v.sock_n`.
pub(crate) const VSOCK: &str = "v.sock";
pub(crate) const STOP_GRACE: Duration = Duration::from_secs(5);
const REMOVE_GRACE: Duration = Duration::from_secs(2);
const REMOVE_PULSE: Duration = Duration::from_millis(100);
const ORPHAN_AGE: Duration = Duration::from_hours(1);
const LEASE: &str = "lease";
const DISK: &str = "session.img";
/// VZ's idle share: a directory holding one empty file, named by the boot's mark.
const IDLE: &str = "idle";

pub(crate) fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

pub(crate) fn aside_spelling(path: &Path) -> String {
    site!(Silent::AsideSpelling, path => display()).to_string()
}

pub(crate) enum Missed {
    Timeout,
    /// The guest ended its machine first; only `OpenVMM` reports it.
    #[cfg(any(windows, test))]
    Ended(crate::error::PowerEvent),
    Failed(Error),
}

pub(crate) fn await_dials(
    hypervisor: &'static str,
    mut accept: impl FnMut(Wire, Duration) -> Result<Socket, Missed>,
    console: impl FnOnce() -> Option<GuestConsole>,
    hypervisor_log: Option<&Path>,
) -> Result<Wires, Error> {
    let deadline = Instant::now() + BOOT_TIMEOUT;
    let mut dial = |wire| {
        accept(wire, deadline.saturating_duration_since(Instant::now()))
            .map_err(|missed| Box::new((wire, missed)))
    };
    let outcome =
        dial(Wire::Control).and_then(|control| dial(Wire::Net).map(|net| Wires { control, net }));
    outcome.map_err(|failure| match *failure {
        (wire, Missed::Timeout) => Error::Undialled {
            hypervisor,
            wire,
            within_secs: BOOT_TIMEOUT.as_secs(),
            console: console(),
            hypervisor_log: hypervisor_log.map(Path::to_path_buf),
        },
        #[cfg(any(windows, test))]
        (wire, Missed::Ended(how)) => Error::EndedBeforeDial {
            hypervisor,
            wire,
            how,
            console: console(),
            hypervisor_log: hypervisor_log.map(Path::to_path_buf),
        },
        (_, Missed::Failed(error)) => error,
    })
}

/// # Errors
/// Returns the state or force refusal, or [`Error::ForcedStop`] once a forced stop succeeds.
pub(crate) fn stop_within(
    hypervisor: &'static str,
    request: impl FnOnce(),
    mut stopped: impl FnMut() -> Result<bool, Error>,
    force: impl FnOnce() -> Result<(), Error>,
) -> Result<(), Error> {
    request();
    let deadline = Instant::now() + STOP_GRACE;
    loop {
        if stopped()? {
            return Ok(());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            force()?;
            return Err(Error::ForcedStop {
                hypervisor,
                grace_secs: STOP_GRACE.as_secs(),
            });
        }
        thread::sleep(PULSE.min(left));
    }
}

pub(crate) struct SessionDisk {
    dir: PathBuf,
    disk: PathBuf,
    lease: Option<File>,
}

impl SessionDisk {
    /// The one place a session directory is made, private from its creation.
    pub(crate) fn create(
        parent: &Path,
        make: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> Result<Self, Error> {
        site!(Silent::SessionDiskCreate, fs::create_dir_all(parent)).map_err(Error::host_file(
            HostFile::SessionDirectory,
            Act::Make,
            parent,
        ))?;
        // tempfile names and retries on collision; the directory is ours to keep.
        let dir = tempfile::Builder::new()
            .prefix(&format!(
                "ral-vm-session-{}-{}-",
                unix_seconds(),
                std::process::id()
            ))
            .disable_cleanup(true)
            .make_in(parent, |dir| {
                private_directory(dir).map(|()| dir.to_path_buf())
            })
            .map_err(Error::host_file(
                HostFile::SessionDirectory,
                Act::Create,
                parent,
            ))?
            .into_file();
        let mut session = Self {
            disk: dir.join(DISK),
            dir,
            lease: None,
        };
        let lease_path = session.dir.join(LEASE);
        let lease = site!(Silent::SessionDiskCreate, OpenOptions::new().read(true).write(true).create_new(true) => open(&lease_path))
            .map_err(Error::host_file(HostFile::SessionDirectory, Act::Create, &lease_path))?;
        lease
            .try_lock()
            .map_err(io::Error::from)
            .map_err(Error::host_file(
                HostFile::SessionDirectory,
                Act::Create,
                &lease_path,
            ))?;
        session.lease = Some(lease);
        let mut disk = site!(Silent::SessionDiskCreate, OpenOptions::new().write(true).create_new(true) => open(&session.disk))
            .map_err(Error::host_file(HostFile::SessionDisk, Act::Create, &session.disk))?;
        make(&mut disk).map_err(Error::host_file(
            HostFile::SessionDisk,
            Act::Write,
            &session.disk,
        ))?;
        Ok(session)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.disk
    }

    /// Makes the idle share; its errors name the directory, never the mark.
    #[cfg(any(test, target_os = "macos"))]
    pub(crate) fn idle(&self, mark: &Mark) -> Result<PathBuf, Error> {
        let idle = self.dir.join(IDLE);
        let refused = || Error::host_file(HostFile::SessionDirectory, Act::Create, &idle);
        private_directory(&idle).map_err(refused())?;
        site!(Silent::IdleShare, OpenOptions::new().write(true).create_new(true) => open(&idle.join(mark.as_str())))
            .map_err(refused())?;
        Ok(idle)
    }

    #[cfg(windows)]
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }
}

impl Drop for SessionDisk {
    /// The lease goes only with everything else, so a sweep can still reclaim what stays behind.
    fn drop(&mut self) {
        let sockets = remove_sockets(&self.dir);
        let outcome = remove_disk(&self.disk);
        let disk_removed = outcome.is_ok();
        drop(self.lease.take());
        let outcome = sockets
            .and(outcome)
            .and_then(|()| remove_idle(&self.dir.join(IDLE)))
            .and_then(|()| remove_file(&self.dir.join(LEASE)))
            .and_then(|()| site!(Silent::SessionDiskRelease, fs::remove_dir(&self.dir)));
        if let Err(why) = outcome {
            if disk_removed {
                eprintln!(
                    "vm-manager: the session directory {} could not be deleted: {why}. The session \
                     disk is gone; you may delete the directory yourself",
                    aside_spelling(&self.dir),
                );
                return;
            }
            let bytes = site!(Silent::SessionDiskMeasure, fs::metadata(&self.disk))
                .map_or(0, |file| file.len());
            eprintln!(
                "vm-manager: the session disk {} could not be deleted after {}s: {why}. It is {} MiB that \
                 nothing will ever read again; the next backend to start sweeps up disks \
                 like it once they are an hour old, or you may delete it yourself",
                aside_spelling(&self.disk),
                REMOVE_GRACE.as_secs(),
                bytes / (1024 * 1024),
            );
        }
    }
}

#[cfg(unix)]
fn private_directory(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    site!(Silent::SessionDiskCreate, fs::DirBuilder::new().mode(0o700) => create(dir))
}

#[cfg(windows)]
use crate::openvmm::win::private_directory;

fn remove_file(path: &Path) -> io::Result<()> {
    match site!(Silent::SessionDiskRelease, fs::remove_file(path)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn remove_sockets(dir: &Path) -> io::Result<()> {
    site!(Silent::SessionDiskRelease, fs::read_dir(dir))?
        .filter_map(Result::ok)
        .filter(is_socket)
        .try_for_each(|entry| remove_file(&entry.path()))
}

/// Anything but mark files keeps the idle share.
fn remove_idle(idle: &Path) -> io::Result<()> {
    let marks = match idle_marks(idle) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        marks => marks?,
    };
    marks
        .iter()
        .try_for_each(|mark| site!(Silent::IdleShare, fs::remove_file(mark)))?;
    site!(Silent::IdleShare, fs::remove_dir(idle))
}

fn idle_marks(idle: &Path) -> io::Result<Vec<PathBuf>> {
    site!(Silent::IdleShare, fs::read_dir(idle))?
        .map(|entry| {
            let entry = entry?;
            let name = entry.file_name();
            let marked = site!(Silent::IdleShare, &name => to_str())
                .is_some_and(|name| Mark::new(name.to_owned()).is_ok());
            if marked && entry.file_type()?.is_file() && !is_reparse(&entry) {
                Ok(entry.path())
            } else {
                Err(io::Error::other("the idle share holds an unknown entry"))
            }
        })
        .collect()
}

fn remove_disk(path: &Path) -> io::Result<()> {
    let deadline = Instant::now() + REMOVE_GRACE;
    loop {
        match remove_file(path) {
            Ok(()) => return Ok(()),
            Err(error) if Instant::now() >= deadline => return Err(error),
            Err(_) => thread::sleep(REMOVE_PULSE),
        }
    }
}

pub(crate) fn sweep(parent: &Path) {
    let Ok(entries) = site!(Silent::SessionDiskSweep, fs::read_dir(parent)) else {
        return;
    };
    let (mut swept, mut reclaimed) = (0, 0);
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_dir() || is_reparse(&entry) {
            continue;
        }
        let name = entry.file_name();
        let Some(born) = site!(Silent::SessionDiskSweep, &name => to_str()).and_then(session_epoch)
        else {
            continue;
        };
        if unix_seconds().saturating_sub(born) < ORPHAN_AGE.as_secs() {
            continue;
        }
        if let Ok(bytes) = sweep_directory(&entry.path()) {
            swept += 1;
            reclaimed += bytes;
        }
    }
    if swept > 0 {
        eprintln!(
            "vm-manager: {swept} session disk(s) from earlier runs were still in {}; deleted, {} MiB back",
            aside_spelling(parent),
            reclaimed / (1024 * 1024),
        );
    }
}

fn session_epoch(name: &str) -> Option<u64> {
    let mut parts = name.strip_prefix("ral-vm-session-")?.splitn(3, '-');
    let epoch = parts.next()?.parse().ok()?;
    parts.next()?.parse::<u32>().ok()?;
    (!parts.next()?.is_empty()).then_some(epoch)
}

fn sweep_directory(dir: &Path) -> io::Result<u64> {
    let mut disk = None;
    let mut lease = None;
    let mut idle = None;
    let mut sockets = Vec::new();
    let mut empty = true;
    for entry in site!(Silent::SessionDiskSweep, fs::read_dir(dir))? {
        let entry = entry?;
        empty = false;
        if is_socket(&entry) {
            sockets.push(entry.path());
            continue;
        }
        let kind = entry.file_type()?;
        let name = entry.file_name();
        if name == IDLE && kind.is_dir() && !is_reparse(&entry) {
            idle_marks(&entry.path())?;
            idle = Some(entry.path());
            continue;
        }
        if !kind.is_file() || is_reparse(&entry) {
            return Err(io::Error::other(
                "session directory contains a link or non-file entry",
            ));
        }
        if name == LEASE {
            lease = Some(entry.path());
        } else if name == DISK && disk.is_none() {
            disk = Some(entry.path());
        } else {
            return Err(io::Error::other(
                "session directory contains an unknown entry",
            ));
        }
    }
    if empty {
        site!(Silent::SessionDiskSweep, fs::remove_dir(dir))?;
        return Ok(0);
    }
    let lease = lease.ok_or_else(|| io::Error::other("session directory has no lease"))?;
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let probe = site!(Silent::SessionDiskSweep, options => open(&lease))?;
    if !probe.metadata()?.is_file() {
        return Err(io::Error::other("session lease is not a regular file"));
    }
    probe.try_lock().map_err(io::Error::from)?;
    drop(probe);
    for socket in sockets {
        site!(Silent::SessionDiskSweep, fs::remove_file(&socket))?;
    }
    if let Some(idle) = idle {
        remove_idle(&idle)?;
    }
    let bytes = if let Some(disk) = disk {
        let bytes = site!(Silent::SessionDiskMeasure, fs::metadata(&disk))?.len();
        site!(Silent::SessionDiskSweep, fs::remove_file(&disk))?;
        bytes
    } else {
        0
    };
    site!(Silent::SessionDiskSweep, fs::remove_file(&lease))?;
    site!(Silent::SessionDiskSweep, fs::remove_dir(dir))?;
    Ok(bytes)
}

/// Ours alone: named `r.sock`, `v.sock` or `v.sock_<digits>`, and an `AF_UNIX` socket,
/// never a link or a file.
fn is_socket(entry: &fs::DirEntry) -> bool {
    let name = entry.file_name();
    let name = name.as_encoded_bytes();
    let ours = name == RPC_SOCKET.as_bytes()
        || name == VSOCK.as_bytes()
        || name
            .strip_prefix(VSOCK.as_bytes())
            .and_then(|rest| rest.strip_prefix(b"_"))
            .is_some_and(|port| !port.is_empty() && port.iter().all(u8::is_ascii_digit));
    ours && is_af_unix(entry)
}

#[cfg(unix)]
fn is_af_unix(entry: &fs::DirEntry) -> bool {
    use std::os::unix::fs::FileTypeExt;
    entry.file_type().is_ok_and(|kind| kind.is_socket())
}

/// Windows marks an `AF_UNIX` socket only by its reparse tag.
#[cfg(windows)]
fn is_af_unix(entry: &fs::DirEntry) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FileAttributeTagInfo,
        GetFileInformationByHandleEx,
    };
    /// `afunix.h`; the bindings carry it only in a feature this crate does not otherwise need.
    const IO_REPARSE_TAG_AF_UNIX: u32 = 0x8000_0023;

    let path = entry.path();
    let mut options = OpenOptions::new();
    options
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
    let Ok(file) = site!(Silent::SessionSocketProbe, options => open(&path)) else {
        return false;
    };
    let mut tag = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: a live handle and a writable buffer of exactly the size given.
    let read = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileAttributeTagInfo,
            (&raw mut tag).cast(),
            u32::try_from(size_of::<FILE_ATTRIBUTE_TAG_INFO>()).expect("a small struct"),
        )
    };
    read != 0
        && tag.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        && tag.ReparseTag == IO_REPARSE_TAG_AF_UNIX
}

fn is_reparse(entry: &fs::DirEntry) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        entry.metadata().map_or(true, |meta| {
            meta.file_attributes()
                & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                != 0
        })
    }
    #[cfg(not(windows))]
    {
        let _ = entry;
        false
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::error::PowerEvent;
    use std::cell::Cell;

    fn abandoned(parent: &Path, name: &str) -> PathBuf {
        let dir = parent.join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(LEASE), b"").unwrap();
        fs::write(dir.join(DISK), b"disk").unwrap();
        dir
    }

    #[test]
    fn a_live_lease_keeps_an_aged_directory() {
        let parent = tempfile::tempdir().unwrap();
        let dir = abandoned(parent.path(), "ral-vm-session-0-123-live");
        let lease = OpenOptions::new()
            .read(true)
            .write(true)
            .open(dir.join(LEASE))
            .unwrap();
        lease.try_lock().unwrap();
        sweep(parent.path());
        assert!(dir.join(DISK).exists());
        drop(lease);
    }

    #[test]
    fn an_abandoned_directory_and_an_empty_one_are_reclaimed() {
        let parent = tempfile::tempdir().unwrap();
        let dir = abandoned(parent.path(), "ral-vm-session-0-123-abandoned");
        let empty = parent.path().join("ral-vm-session-0-123-empty");
        fs::create_dir(&empty).unwrap();
        sweep(parent.path());
        assert!(!dir.exists());
        assert!(!empty.exists());
    }

    #[test]
    fn a_young_directory_is_kept() {
        let parent = tempfile::tempdir().unwrap();
        let dir = abandoned(
            parent.path(),
            &format!("ral-vm-session-{}-123-young", unix_seconds()),
        );
        sweep(parent.path());
        assert!(dir.join(DISK).exists());
    }

    #[test]
    fn unknown_contents_and_malformed_names_are_kept() {
        let parent = tempfile::tempdir().unwrap();
        let dir = abandoned(parent.path(), "ral-vm-session-0-123-unknown");
        fs::write(dir.join("unknown"), b"keep").unwrap();
        let malformed = abandoned(parent.path(), "ral-vm-session-0-abc-malformed");
        sweep(parent.path());
        for dir in [&dir, &malformed] {
            assert!(dir.join(DISK).exists());
            assert!(dir.join(LEASE).exists());
        }
        assert!(dir.join("unknown").exists());
        for name in [
            "ral-vm-session-0-123",
            "ral-vm-session-0-123-",
            "ral-vm-session-later-123-suffix",
        ] {
            assert_eq!(session_epoch(name), None);
        }
    }

    #[test]
    fn a_linked_directory_and_its_target_are_kept() {
        let parent = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        fs::write(target.path().join("precious"), b"keep").unwrap();
        let link = parent.path().join("ral-vm-session-0-123-link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(target.path(), &link).unwrap();
        #[cfg(windows)]
        if let Err(error) = std::os::windows::fs::symlink_dir(target.path(), &link) {
            assert_eq!(
                error.raw_os_error(),
                Some(1314),
                "unexpected symlink refusal: {error}"
            );
            return;
        }
        sweep(parent.path());
        assert!(fs::symlink_metadata(link).is_ok());
        assert_eq!(fs::read(target.path().join("precious")).unwrap(), b"keep");
    }

    #[cfg(unix)]
    #[test]
    fn linked_leases_and_disks_are_kept() {
        let parent = tempfile::tempdir().unwrap();
        let target = parent.path().join("target");
        fs::write(&target, b"keep").unwrap();
        for leaf in [LEASE, DISK] {
            let dir = parent.path().join(format!("ral-vm-session-0-123-{leaf}"));
            fs::create_dir(&dir).unwrap();
            std::os::unix::fs::symlink(&target, dir.join(leaf)).unwrap();
        }
        sweep(parent.path());
        assert_eq!(fs::read(target).unwrap(), b"keep");
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 3);
    }

    #[cfg(unix)]
    #[test]
    fn our_sockets_are_reclaimed_and_any_other_keeps_the_directory() {
        use std::os::unix::net::UnixListener;
        let parent = tempfile::tempdir().unwrap();
        let ours = abandoned(parent.path(), "ral-vm-session-0-123-ours");
        let listeners: Vec<_> = [RPC_SOCKET, VSOCK, "v.sock_1729"]
            .into_iter()
            .map(|name| UnixListener::bind(ours.join(name)).unwrap())
            .collect();
        let stranger = abandoned(parent.path(), "ral-vm-session-0-123-stranger");
        let _stranger = UnixListener::bind(stranger.join("v.sock_")).unwrap();
        let impostor = abandoned(parent.path(), "ral-vm-session-0-123-impostor");
        fs::write(impostor.join(VSOCK), b"a file, not a socket").unwrap();
        sweep(parent.path());
        assert!(!ours.exists());
        assert!(stranger.join(DISK).exists());
        assert!(impostor.join(VSOCK).exists());
        drop(listeners);
    }

    #[cfg(unix)]
    #[test]
    fn a_dropped_session_takes_its_sockets_with_it() {
        // macOS's `$TMPDIR` leaves no room in `sun_path` for the session's name.
        let parent = tempfile::tempdir_in("/tmp").unwrap();
        let session = SessionDisk::create(parent.path(), |disk| disk.set_len(8)).unwrap();
        let dir = session.path().parent().unwrap().to_path_buf();
        let _listener = std::os::unix::net::UnixListener::bind(dir.join("v.sock_1730")).unwrap();
        drop(session);
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
    }

    const MARK: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn a_dropped_session_takes_its_idle_share_with_it() {
        let parent = tempfile::tempdir().unwrap();
        let session = SessionDisk::create(parent.path(), |disk| disk.set_len(8)).unwrap();
        let idle = session.idle(&Mark::new(MARK.to_owned()).unwrap()).unwrap();
        assert_eq!(fs::read(idle.join(MARK)).unwrap(), b"");
        drop(session);
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
    }

    #[test]
    fn an_abandoned_idle_share_is_reclaimed_and_one_holding_more_is_kept() {
        let parent = tempfile::tempdir().unwrap();
        let ours = abandoned(parent.path(), "ral-vm-session-0-123-ours");
        fs::create_dir(ours.join(IDLE)).unwrap();
        fs::write(ours.join(IDLE).join(MARK), b"").unwrap();
        let stranger = abandoned(parent.path(), "ral-vm-session-0-123-stranger");
        fs::create_dir(stranger.join(IDLE)).unwrap();
        fs::write(stranger.join(IDLE).join(MARK), b"").unwrap();
        fs::write(stranger.join(IDLE).join("precious"), b"keep").unwrap();
        sweep(parent.path());
        assert!(!ours.exists());
        assert!(stranger.join(DISK).exists());
        assert_eq!(
            fs::read(stranger.join(IDLE).join("precious")).unwrap(),
            b"keep"
        );
    }

    #[test]
    fn two_creates_have_distinct_directories_and_release_them() {
        let parent = tempfile::tempdir().unwrap();
        let first = SessionDisk::create(parent.path(), |disk| disk.set_len(8)).unwrap();
        let second = SessionDisk::create(parent.path(), |disk| disk.set_len(8)).unwrap();
        assert_ne!(first.path().parent(), second.path().parent());
        assert_eq!(first.path().metadata().unwrap().len(), 8);
        drop((first, second));
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_failed_writer_leaves_no_directory() {
        let parent = tempfile::tempdir().unwrap();
        let result = SessionDisk::create(parent.path(), |_| Err(io::Error::other("writer failed")));
        assert!(matches!(
            result,
            Err(Error::HostFile {
                act: Act::Write,
                ..
            })
        ));
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_timeout_carries_the_wire_and_console() {
        let result = await_dials(
            "test",
            |wire, patience| {
                assert!(matches!(wire, Wire::Control));
                assert!(patience <= BOOT_TIMEOUT);
                Err(Missed::Timeout)
            },
            || Some(GuestConsole::Unkept),
            None,
        );
        assert!(matches!(
            result,
            Err(Error::Undialled {
                wire: Wire::Control,
                within_secs: 60,
                console: Some(GuestConsole::Unkept),
                ..
            })
        ));
    }

    #[test]
    fn a_failed_dial_preserves_its_error() {
        let result = await_dials(
            "test",
            |_, _| Err(Missed::Failed(Error::NoBackend)),
            || panic!("no console for a backend error"),
            None,
        );
        assert!(matches!(result, Err(Error::NoBackend)));
    }

    #[cfg(unix)]
    #[test]
    fn both_dials_share_one_deadline_and_the_net_timeout_names_net() {
        let mut first_patience = None;
        let result = await_dials(
            "test",
            |wire, patience| match wire {
                Wire::Control => {
                    first_patience = Some(patience);
                    Ok(std::os::unix::net::UnixStream::pair().unwrap().0.into())
                }
                Wire::Net => {
                    assert!(patience <= first_patience.unwrap());
                    Err(Missed::Timeout)
                }
            },
            || None,
            None,
        );
        assert!(matches!(
            result,
            Err(Error::Undialled {
                wire: Wire::Net,
                ..
            })
        ));
    }

    #[test]
    fn stopping_requests_before_polling_and_never_forces_a_stopped_machine() {
        let requested = Cell::new(false);
        stop_within(
            "test",
            || requested.set(true),
            || {
                assert!(requested.get());
                Ok(true)
            },
            || panic!("already stopped"),
        )
        .unwrap();
        let result = stop_within(
            "test",
            || {},
            || Err(Error::NoBackend),
            || panic!("a state error must not force"),
        );
        assert!(matches!(result, Err(Error::NoBackend)));
    }

    #[cfg(windows)]
    #[test]
    fn a_held_disk_is_released_after_the_worker_closes_it() {
        use std::os::windows::fs::OpenOptionsExt;
        let parent = tempfile::tempdir().unwrap();
        let session = SessionDisk::create(parent.path(), |_| Ok(())).unwrap();
        let held = OpenOptions::new()
            .read(true)
            .share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ)
            .open(session.path())
            .unwrap();
        let worker = thread::spawn(move || {
            thread::sleep(REMOVE_PULSE * 3);
            drop(held);
        });
        drop(session);
        worker.join().unwrap();
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_stop_deadline_forces_once_and_reports_the_grace() {
        let forced = Cell::new(0);
        let result = stop_within(
            "test",
            || {},
            || Ok(false),
            || {
                forced.set(forced.get() + 1);
                Ok(())
            },
        );
        assert_eq!(forced.get(), 1);
        assert!(matches!(
            result,
            Err(Error::ForcedStop {
                hypervisor,
                grace_secs: 5,
            }) if hypervisor == "test"
        ));
    }

    #[test]
    fn a_failed_force_is_reported_rather_than_a_forced_stop() {
        let result = stop_within("test", || {}, || Ok(false), || Err(Error::NoBackend));
        assert!(matches!(result, Err(Error::NoBackend)));
    }

    #[test]
    fn a_machine_that_ends_first_is_not_reported_as_a_timeout() {
        let result = await_dials(
            "test",
            |_, _| Err(Missed::Ended(PowerEvent::Reset)),
            || None,
            Some(Path::new("vmm.log")),
        );
        assert!(matches!(
            result,
            Err(Error::EndedBeforeDial {
                wire: Wire::Control,
                how: PowerEvent::Reset,
                hypervisor_log: Some(log),
                ..
            }) if log == Path::new("vmm.log")
        ));
    }
}
