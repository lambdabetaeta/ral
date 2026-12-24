//! Cgroup access relative to held directories. Every change is made
//! [`as_root`], so payloads running as `GUEST_ID` with `NO_NEW_PRIVS` cannot
//! migrate through root-owned cgroupfs, nor can root's, whose Landlock layer
//! admits no write there. A leaf observed at `populated 0` stays empty;
//! `ENOENT` means it is gone.

use super::{CgroupNotice, RetainedCgroupRow};
use crate::fact::{Count, DomainFailure, DomainStep, OsFailure, StandardStream};
use crate::process::jail::Identity;
use crate::process::root::as_root;
use crate::process::site::Silent;
use crate::site::site;
use crate::sync::LockExt;
use guest_abi::layout::{CGROUP_MOUNT, DETACHED_CGROUP, EXEC_TREE};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{AtFlags, Mode, OFlags};
use rustix::io::Errno;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// `ral-exec/session-<n>`, made by init; held for the engine's life.
pub(crate) struct Session {
    dir: OwnedFd,
    name: String,
    next: AtomicU64,
    retained: Mutex<Vec<RetainedCgroup>>,
    notices: Mutex<Vec<CgroupNotice>>,
}

/// One launch's `exec-<k>`: only its command may kill it.
pub(crate) struct Domain {
    session: &'static Session,
    dir: OwnedFd,
    leaf: u64,
    /// The command line it was admitted for, as typed: what names it in the
    /// ledger and the notices.
    command: String,
    identity: Identity,
}

/// A cgroup's `cgroup.procs`, spent by the child's pre-exec write.
pub(crate) struct Admission(OwnedFd);

/// A leaf the session holds after its command: adopted, or left populated
/// by a kill.
struct RetainedCgroup {
    domain: Domain,
    reason: RetentionReason,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RetentionReason {
    Adopted,
    TeardownFailed,
}

const DIRECTORY: OFlags = OFlags::DIRECTORY.union(OFlags::CLOEXEC);

impl Session {
    /// Open the session init made at `path`.
    ///
    /// # Errors
    /// The directory's open.
    pub(crate) fn open(path: &Path) -> Result<Self, DomainFailure> {
        let name = cgroup_name(&crate::path::shown(path));
        match cgroup_dir(path) {
            Ok(dir) => Ok(Self {
                dir,
                name,
                next: AtomicU64::new(0),
                retained: Mutex::default(),
                notices: Mutex::default(),
            }),
            Err(e) => Err(failure(name, DomainStep::Open, &e)),
        }
    }

    /// A fresh leaf for `command`, and the admission a child joins it by.
    ///
    /// # Errors
    /// The leaf's creation, or the open of it or its `cgroup.procs`.
    pub(crate) fn admit(
        &'static self,
        command: String,
        identity: Identity,
    ) -> Result<(Domain, Admission), DomainFailure> {
        let domain = self.leaf(command, identity)?;
        match Admission::of(domain.controls()) {
            Ok(admission) => Ok((domain, admission)),
            Err(e) => {
                let failure = domain.failure(DomainStep::Open, &e);
                domain.abandon();
                Err(failure)
            }
        }
    }

    /// Number `exec-<k>` from the session counter.
    fn leaf(&'static self, command: String, identity: Identity) -> Result<Domain, DomainFailure> {
        let leaf = self.next.fetch_add(1, Ordering::Relaxed);
        let named = leaf_name(leaf);
        let shown = || format!("{}/{named}", self.name);
        as_root(|| {
            site!(
                Silent::DomainMake,
                rustix::fs::mkdirat(&self.dir, &named, Mode::from_raw_mode(0o755))
            )
        })
        .map_err(|e| failure(shown(), DomainStep::Create, &e.into()))?;
        match open_at(self.dir.as_fd(), &named, DIRECTORY) {
            Ok(dir) => Ok(Domain {
                session: self,
                dir,
                leaf,
                command,
                identity,
            }),
            Err(e) => {
                // Empty, as nobody was admitted.
                let _ = self.unlink(leaf);
                Err(failure(shown(), DomainStep::Open, &e))
            }
        }
    }

    /// `ENOENT` is success: the leaf is already gone.
    fn unlink(&self, leaf: u64) -> io::Result<()> {
        let named = leaf_name(leaf);
        match as_root(|| {
            site!(
                Silent::DomainRemove,
                rustix::fs::unlinkat(&self.dir, &named, AtFlags::REMOVEDIR)
            )
        }) {
            Err(Errno::NOENT) => Ok(()),
            result => Ok(result?),
        }
    }

    pub(crate) fn take_notices(&self) -> Vec<CgroupNotice> {
        std::mem::take(&mut *self.notices.lock_ignore_poison())
    }

    /// Queue a cleanup failure outranked by the command's ending.
    pub(crate) fn queue_cleanup_failure(&self, command: String, failure: DomainFailure) {
        self.notices
            .lock_ignore_poison()
            .push(CgroupNotice::CleanupFailed { command, failure });
    }

    /// Read task counts for populated retained cgroups without pruning.
    pub(crate) fn retained_cgroups(&self) -> Vec<RetainedCgroupRow> {
        self.retained
            .lock_ignore_poison()
            .iter()
            .filter_map(|RetainedCgroup { domain, reason }| {
                let tasks = tasks(domain.controls()).ok().filter(|&n| n > 0)?;
                Some(RetainedCgroupRow {
                    command: domain.command.clone(),
                    tasks,
                    unkilled: *reason == RetentionReason::TeardownFailed,
                })
            })
            .collect()
    }

    fn retain(&self, domain: Domain, reason: RetentionReason) {
        self.retained
            .lock_ignore_poison()
            .push(RetainedCgroup { domain, reason });
    }

    /// Release only cgroups observed empty.
    fn prune(&self) {
        let emptied: Vec<RetainedCgroup> = self
            .retained
            .lock_ignore_poison()
            .extract_if(.., |retained| {
                matches!(retained.domain.populated(), Ok(false))
            })
            .collect();
        for RetainedCgroup { domain, .. } in emptied {
            let command = domain.command.clone();
            if let Err(failure) = domain.release() {
                self.queue_cleanup_failure(command, failure);
            }
        }
    }
}

impl Domain {
    /// The leaf's directory, for the jail's budget files.
    pub(crate) fn controls(&self) -> BorrowedFd<'_> {
        self.dir.as_fd()
    }

    /// The session this domain belongs to.
    pub(crate) fn session(&self) -> &'static Session {
        self.session
    }

    /// As `ral-exec/session-3/exec-17`.
    pub(crate) fn name(&self) -> String {
        format!("{}/{}", self.session.name, leaf_name(self.leaf))
    }

    /// The command line it was admitted for.
    pub(crate) fn command(&self) -> &str {
        &self.command
    }

    /// Whom the command ran as.
    pub(crate) fn identity(&self) -> Identity {
        self.identity
    }

    fn failure(&self, step: DomainStep, e: &io::Error) -> DomainFailure {
        failure(self.name(), step, e)
    }

    /// Request the kill of everything inside (`cgroup.kill`).
    ///
    /// # Errors
    /// The write's failure.
    pub(crate) fn kill(&self) -> Result<(), DomainFailure> {
        kill(self.controls()).map_err(|e| self.failure(DomainStep::Kill, &e))
    }

    /// Whether anything still runs inside.
    ///
    /// # Errors
    /// `cgroup.events`' open or read.
    pub(crate) fn populated(&self) -> Result<bool, DomainFailure> {
        match self.events() {
            Ok(Some(events)) => emptied(events.as_fd()).map(|empty| !empty),
            Ok(None) => Ok(false),
            Err(e) => Err(e),
        }
        .map_err(|e| self.failure(DomainStep::Observe, &e))
    }

    /// `cgroup.events`, or `None` for a leaf already gone.
    fn events(&self) -> io::Result<Option<OwnedFd>> {
        match open_at(self.controls(), "cgroup.events", OFlags::RDONLY) {
            Err(e) if gone(&e) => Ok(None),
            result => result.map(Some),
        }
    }

    /// Kill until empty within `grace`, then remove. A leaf left populated,
    /// or whose kill or observation failed, joins the ledger as unkilled.
    ///
    /// # Errors
    /// The kill's or the observation's failure, a domain still populated
    /// after `grace`, or the removal's failure.
    pub(crate) fn finish(self, grace: Duration) -> Result<(), DomainFailure> {
        match self.settle(grace) {
            Ok(()) => self.release(),
            Err(failure) => {
                self.session.retain(self, RetentionReason::TeardownFailed);
                Err(failure)
            }
        }
    }

    /// Retry kill while populated until `grace` ends. `POLLPRI` wakes the wait;
    /// reread `cgroup.events` to determine emptiness.
    fn settle(&self, grace: Duration) -> Result<(), DomainFailure> {
        let deadline = Instant::now() + grace;
        self.kill()?;
        let observe = |e: io::Error| self.failure(DomainStep::Observe, &e);
        let Some(events) = self.events().map_err(observe)? else {
            return Ok(());
        };
        while !emptied(events.as_fd()).map_err(observe)? {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(self.outlived(grace));
            }
            self.kill()?;
            wake(events.as_fd(), left).map_err(observe)?;
        }
        Ok(())
    }

    fn outlived(&self, grace: Duration) -> DomainFailure {
        DomainFailure::Outlived {
            domain: self.name(),
            grace_ms: Count::from_u64(u64::try_from(grace.as_millis()).unwrap_or(u64::MAX)),
            pids: self.pids().unwrap_or_default(),
        }
    }

    /// The processes inside, from `cgroup.procs`.
    fn pids(&self) -> io::Result<Vec<u32>> {
        match read(self.controls(), "cgroup.procs") {
            Ok(text) => Ok(text.lines().filter_map(|pid| pid.parse().ok()).collect()),
            Err(e) if gone(&e) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    /// Remove a domain observed empty, with one checked `unlinkat`. A failure
    /// leaves the empty directory to the session's end.
    ///
    /// # Errors
    /// The removal's failure.
    pub(crate) fn release(self) -> Result<(), DomainFailure> {
        self.session
            .unlink(self.leaf)
            .map_err(|e| self.failure(DomainStep::Remove, &e))
    }

    /// Prunes emptied entries, then takes this leaf; one with no processes
    /// left is finished.
    ///
    /// # Errors
    /// The observation's failure, which still adopts the leaf, or the
    /// finish's.
    pub(crate) fn adopt(self, held: Vec<StandardStream>) -> Result<(), DomainFailure> {
        let session = self.session;
        session.prune();
        let pids = match self.pids() {
            // Exited tasks alone may keep it populated until their unlink.
            Ok(pids) if pids.is_empty() => return self.finish(crate::process::TEARDOWN_GRACE),
            Ok(pids) => pids,
            Err(e) => {
                let failure = self.failure(DomainStep::Observe, &e);
                session.retain(self, RetentionReason::Adopted);
                return Err(failure);
            }
        };
        let processes = pids
            .iter()
            .filter_map(|&pid| comm(pid).map(|comm| (pid, comm)))
            .take(3)
            .collect();
        session
            .notices
            .lock_ignore_poison()
            .push(CgroupNotice::Adopted {
                command: self.command.clone(),
                processes,
                total: u64::try_from(pids.len()).expect("a pid count fits in u64"),
                held,
            });
        session.retain(self, RetentionReason::Adopted);
        Ok(())
    }

    /// A failed birth's rollback: finish within the teardown grace, ral's
    /// cleanup failure reaching the session's notices.
    pub(crate) fn abandon(self) {
        let (session, command) = (self.session, self.command.clone());
        if let Err(failure) = self.finish(crate::process::TEARDOWN_GRACE) {
            session.queue_cleanup_failure(command, failure);
        }
    }
}

/// An emergency request for unwinds; it certifies nothing, and the session's
/// end removes the leaf.
impl Drop for Domain {
    fn drop(&mut self) {
        let _ = kill(self.controls());
    }
}

impl Admission {
    /// The cgroup `dir`'s `cgroup.procs`.
    pub(in crate::process) fn of(dir: BorrowedFd<'_>) -> io::Result<Self> {
        open_control(dir, "cgroup.procs").map(Self)
    }
}

impl AsFd for Admission {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

#[cfg(test)]
impl Session {
    /// A session over a plain directory, leaked as an engine's is.
    pub(crate) fn stand_in(path: &Path) -> &'static Self {
        Box::leak(Box::new(Self::open(path).expect("open a stand-in session")))
    }

    /// A plain `exec-<k>` with no control files: an empty domain, as far as
    /// it can tell.
    pub(crate) fn stand_in_leaf(&'static self) -> Domain {
        self.stand_in_leaf_of(Identity::Work)
    }

    pub(crate) fn stand_in_leaf_of(&'static self, identity: Identity) -> Domain {
        self.leaf("stand-in".into(), identity)
            .expect("make a stand-in leaf")
    }
}

/// The domain this ral runs in, as `ral-exec/session-3/exec-17`: below
/// `ral-exec/`, outside `detached`.
pub(crate) fn enclosing() -> Option<String> {
    let text = site!(
        Silent::DomainProc,
        std::fs::read_to_string("/proc/self/cgroup")
    )
    .ok()?;
    enclosed(&text)
}

/// The domain a `/proc/<pid>/cgroup` text places its process in.
pub(super) fn enclosed(text: &str) -> Option<String> {
    let path = text.lines().find_map(|line| line.strip_prefix("0::"))?;
    let detached = &DETACHED_CGROUP[CGROUP_MOUNT.len()..];
    (below(path, EXEC_TREE) && path != detached && !below(path, detached))
        .then(|| path[1..].to_owned())
}

fn below(path: &str, root: &str) -> bool {
    path.strip_prefix(root)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// A cgroup's name relative to the mount, as `ral-exec/session-3`.
pub(in crate::process) fn cgroup_name(path: &str) -> String {
    path.strip_prefix(CGROUP_MOUNT)
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(path)
        .to_owned()
}

/// A cgroup directory by the path init made it at.
pub(in crate::process) fn cgroup_dir(path: impl rustix::path::Arg) -> io::Result<OwnedFd> {
    Ok(site!(
        Silent::DomainOpen,
        rustix::fs::open(path, DIRECTORY, Mode::empty())
    )?)
}

/// Write `value` to the control file `name` of the cgroup `dir`.
pub(in crate::process) fn write_control(
    dir: BorrowedFd<'_>,
    name: &str,
    value: &str,
) -> io::Result<()> {
    File::from(open_control(dir, name)?).write_all(value.as_bytes())
}

/// The kernel judges a write to a control file by whoever opened it.
fn open_control(dir: BorrowedFd<'_>, name: &str) -> io::Result<OwnedFd> {
    as_root(|| open_at(dir, name, OFlags::WRONLY))
}

fn open_at(dir: BorrowedFd<'_>, name: &str, flags: OFlags) -> io::Result<OwnedFd> {
    Ok(site!(
        Silent::DomainOpen,
        rustix::fs::openat(dir, name, flags | OFlags::CLOEXEC, Mode::empty())
    )?)
}

fn read(dir: BorrowedFd<'_>, name: &str) -> io::Result<String> {
    let mut text = String::new();
    File::from(open_at(dir, name, OFlags::RDONLY)?).read_to_string(&mut text)?;
    Ok(text)
}

fn leaf_name(leaf: u64) -> String {
    format!("exec-{leaf}")
}

fn failure(domain: String, step: DomainStep, e: &io::Error) -> DomainFailure {
    DomainFailure::Os {
        domain,
        step,
        cause: OsFailure::from(e),
    }
}

fn gone(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound
}

fn kill(dir: BorrowedFd<'_>) -> io::Result<()> {
    match write_control(dir, "cgroup.kill", "1") {
        Err(e) if gone(&e) => Ok(()),
        result => result,
    }
}

/// Whether `cgroup.events`, re-read from its start, says `populated 0`;
/// anything else counts as populated.
fn emptied(events: BorrowedFd<'_>) -> io::Result<bool> {
    let mut text = [0; 128];
    let n = rustix::io::pread(events, &mut text, 0)?;
    Ok(text[..n]
        .split(|&b| b == b'\n')
        .any(|line| line == b"populated 0"))
}

/// Sleep until `cgroup.events` changes or `left` passes.
fn wake(events: BorrowedFd<'_>, left: Duration) -> io::Result<()> {
    let timeout = Timespec::try_from(left).expect("a grace fits a timespec");
    match poll(&mut [PollFd::new(&events, PollFlags::PRI)], Some(&timeout)) {
        Ok(_) | Err(Errno::INTR) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// `pids.current`: tasks, threads included.
fn tasks(dir: BorrowedFd<'_>) -> io::Result<u64> {
    read(dir, "pids.current")?
        .trim()
        .parse()
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))
}

/// For display only: the pid may have been reused since.
fn comm(pid: u32) -> Option<String> {
    let comm = site!(
        Silent::DomainProc,
        std::fs::read_to_string(format!("/proc/{pid}/comm"))
    )
    .ok()?;
    Some(comm.trim_end_matches('\n').to_owned())
}
