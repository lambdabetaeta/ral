//! The jail's Linux edge: cgroups, network isolation, identity and seccomp.

use super::{Count, JailCgroup, JailPlan, Seq, exhausted};
#[cfg(seccomp)]
use crate::authority::{policy::Net, sandbox::Programs};
use crate::error::Error;
use crate::fact::{
    CgroupLimitFile, IoOperation, IoSubject, JailFailure, JailFailureCreate, JailFailureDelegate,
    JailFailureLimit, JailFailureMembership, LaunchFailure, MembershipStep, OsFailure,
    SequenceFailure,
};
use crate::process::Ownership;
use crate::process::site::Silent;
use crate::site::site;
use guest_abi::layout::EXEC_CONTROLLERS;
#[cfg(seccomp)]
use guest_abi::layout::GUEST_ID;
use std::io;
use std::mem::ManuallyDrop;
use std::os::fd::OwnedFd;
#[cfg(seccomp)]
use std::os::fd::{AsRawFd, RawFd};
use std::path::Path;
use std::time::{Duration, Instant};

#[cfg(seccomp)]
#[allow(clippy::cast_possible_wrap, reason = "ASCII fits c_char")]
const LO: [libc::c_char; 2] = [b'l' as libc::c_char, b'o' as libc::c_char];
#[cfg(seccomp)]
#[allow(clippy::cast_possible_truncation, reason = "IFF_UP is 1")]
const IFF_UP: libc::c_short = libc::IFF_UP as libc::c_short;
#[cfg(seccomp)]
#[allow(
    clippy::cast_possible_truncation,
    reason = "0x8914 fits the ioctl request type"
)]
const SIOCSIFFLAGS: libc::Ioctl = libc::SIOCSIFFLAGS as libc::Ioctl;

/// `EEXIST` is the ordinary case: the jail root outlives any one exec, and a
/// sibling exec may have raced this one.
fn mkdir_if_missing(path: &Path) -> io::Result<()> {
    match site!(Silent::JailCgroupMake, std::fs::create_dir(path)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

/// Read-increment-write the guest-global jail sequence counter under an
/// exclusive `flock` on the file itself, so every booted engine's
/// [`super::GuestJail`] mints off the one number line and two never collide
/// on a cgroup name. `O_CREAT` makes the file's first open its
/// birth; the lock is released when `file` drops at the end of this call.
///
/// # Errors
/// Returns the kernel's error for the parent directory's creation, or the
/// file's open, lock, read, or write.
pub(crate) fn next_guest_seq(path: &Path) -> Result<Seq, SequenceFailure> {
    use std::io::Read;
    use std::os::unix::fs::FileExt;

    if let Some(dir) = crate::path::spelled_parent(path) {
        mkdir_if_missing(dir)
            .map_err(|e| SequenceFailure::CreateParent(Box::new(crate::io::failure(&e))))?;
    }
    let mut file = site!(
        Silent::JailSeqFile,
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true) => open(path)
    )
    .map_err(|e| SequenceFailure::Open(Box::new(crate::io::failure(&e))))?;
    rustix::io::retry_on_intr(|| {
        rustix::fs::flock(&file, rustix::fs::FlockOperation::LockExclusive)
    })
    .map_err(|e| SequenceFailure::Lock(OsFailure::from(&io::Error::from(e))))?;
    let mut contents = Vec::new();
    file.read_to_end(&mut contents)
        .map_err(|e| SequenceFailure::Read(Box::new(crate::io::failure(&e))))?;
    let count = Count::decode(&contents).ok_or(SequenceFailure::Malformed(contents))?;
    let (seq, next) = count.take().ok_or_else(exhausted)?;
    file.write_all_at(&next.encode(), 0)
        .map_err(|e| SequenceFailure::Write(Box::new(crate::io::failure(&e))))?;
    Ok(seq)
}

fn write_control(cgroup: &Path, file: &str, value: &str) -> io::Result<()> {
    site!(
        Silent::JailCgroupWrite,
        std::fs::write(cgroup.join(file), value)
    )
}

fn write_cpu_max(cgroup: &Path, quota_pct: u32) -> io::Result<()> {
    const PERIOD_US: u64 = 100_000;
    let quota_us = PERIOD_US * u64::from(quota_pct) / 100;
    write_control(cgroup, "cpu.max", &format!("{quota_us} {PERIOD_US}"))
}

/// Create `cgroup` and every ancestor it lacks, delegating [`EXEC_CONTROLLERS`] into
/// each parent before making the child beneath it.
///
/// A controller's files appear in a child only once the parent's
/// `cgroup.subtree_control` enables it, so the chain from the cgroup2 mount
/// down to the leaf must be unbroken: a directory made under a parent that has
/// not delegated yet is a directory with no `memory.max` to write.  Hence the
/// descent — the recursion climbs to the first ancestor that already exists,
/// the mount root at the latest, and enables on the way back down.
///
/// # Errors
/// Returns the kernel's error for any mkdir, and refuses outright when a parent
/// will not delegate: a jail that cannot be given its limits must not run the
/// command uncapped instead.
fn make_delegated(cgroup: &Path) -> Result<(), JailFailure> {
    if site!(Silent::JailCgroupProbe, cgroup => exists()) {
        return Ok(());
    }
    let parent = crate::path::spelled_parent(cgroup)
        .ok_or_else(|| JailFailure::NoParent(crate::path::shown(cgroup)))?;
    make_delegated(parent)?;
    write_control(parent, "cgroup.subtree_control", EXEC_CONTROLLERS).map_err(|e| {
        JailFailure::Delegate(JailFailureDelegate {
            parent: crate::path::shown(parent),
            cause: Box::new(crate::io::failure(&e)),
        })
    })?;
    mkdir_if_missing(cgroup).map_err(|e| {
        JailFailure::Create(JailFailureCreate {
            cgroup: crate::path::shown(cgroup),
            cause: Box::new(crate::io::failure(&e)),
        })
    })
}

/// Prepare membership and limits, opening `cgroup.procs` before pre-exec.
/// Only kept execs acquire teardown authority, before any fallible setup.
///
/// # Errors
/// Returns the kernel's error for any mkdir/write/open along the way.
pub(super) fn prepare_cgroup(
    plan: &JailPlan,
) -> Result<(Option<JailCgroup>, OwnedFd), JailFailure> {
    make_delegated(&plan.cgroup)?;
    let cgroup = match plan.ownership {
        Ownership::Kept => Some(JailCgroup {
            path: plan.cgroup.clone(),
        }),
        Ownership::Surrendered => None,
    };
    let limit = |file, e: io::Error| {
        JailFailure::Limit(JailFailureLimit {
            cgroup: crate::path::shown(&plan.cgroup),
            file,
            cause: Box::new(crate::io::failure(&e)),
        })
    };
    write_control(
        &plan.cgroup,
        "memory.max",
        &plan.limits.memory_max.to_string(),
    )
    .map_err(|e| limit(CgroupLimitFile::MemoryMax, e))?;
    write_control(&plan.cgroup, "pids.max", &plan.limits.pids_max.to_string())
        .map_err(|e| limit(CgroupLimitFile::PidsMax, e))?;
    write_cpu_max(&plan.cgroup, plan.limits.cpu_quota_pct)
        .map_err(|e| limit(CgroupLimitFile::CpuMax, e))?;
    let procs = site!(
        Silent::JailCgroupProcs,
        std::fs::OpenOptions::new().write(true) => open(plan.cgroup.join("cgroup.procs"))
    )
    .map_err(|e| {
        JailFailure::Membership(JailFailureMembership {
            cgroup: crate::path::shown(&plan.cgroup),
            step: MembershipStep::OpenProcs,
            cause: OsFailure::from(&e),
        })
    })?;
    Ok((cgroup, OwnedFd::from(procs)))
}

/// Format and write a pid without allocating: this runs in the pre-exec
/// closure, where allocation is forbidden.
#[cfg(seccomp)]
fn write_pid(fd: RawFd, pid: libc::pid_t) -> io::Result<()> {
    let mut buf = [0u8; 12];
    let mut n = pid;
    let mut i = buf.len();
    loop {
        i -= 1;
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "n % 10 is always 0..=9"
        )]
        {
            buf[i] = b'0' + (n % 10) as u8;
        }
        n /= 10;
        if n == 0 {
            break;
        }
    }
    let bytes = &buf[i..];
    let mut written = 0;
    while written < bytes.len() {
        // SAFETY: `bytes` is a valid stack slice for its own length.
        let rc =
            unsafe { libc::write(fd, bytes[written..].as_ptr().cast(), bytes.len() - written) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        #[allow(clippy::cast_sign_loss, reason = "rc >= 0 is checked above")]
        {
            written += rc as usize;
        }
    }
    Ok(())
}

/// Everything needed to enter a jail, prepared before fork.
#[cfg(seccomp)]
pub(in crate::process) struct Entry {
    net: Option<Net>,
    cgroup_procs: OwnedFd,
    deny: &'static Programs,
    cgroup: String,
}

#[cfg(seccomp)]
impl Entry {
    pub(in crate::process) fn prepare(
        plan: &JailPlan,
    ) -> Result<(Option<JailCgroup>, Self), crate::error::Error> {
        let deny = crate::authority::sandbox::Filter::ENVELOPE
            .programs()
            .map_err(|e| super::refused(LaunchFailure::Filter(e.into())))?;
        let (cgroup, cgroup_procs) =
            prepare_cgroup(plan).map_err(|e| super::refused(LaunchFailure::Jail(e)))?;
        Ok((
            cgroup,
            Self {
                net: plan.net,
                cgroup_procs,
                deny,
                cgroup: crate::path::shown(&plan.cgroup),
            },
        ))
    }

    pub(in crate::process) fn checks(
        &self,
        evidence: &mut crate::process::launch::setup::Evidence,
    ) -> [(MembershipStep, crate::process::launch::setup::Check); 10] {
        use MembershipStep::{
            DropGroups, EnableLoopback, InstallFilter, LoopbackSocket, MarkDescriptors,
            NoNewPrivileges, SetGid, SetUid, UnshareNetwork, WritePid,
        };
        [
            WritePid,
            UnshareNetwork,
            LoopbackSocket,
            EnableLoopback,
            DropGroups,
            SetGid,
            SetUid,
            NoNewPrivileges,
            MarkDescriptors,
            InstallFilter,
        ]
        .map(|step| {
            (
                step,
                evidence.check(crate::process::launch::setup::Context::Jail(
                    self.cgroup.clone(),
                    step,
                )),
            )
        })
    }

    /// Join the cgroup, isolate the network, drop identity, then confine.
    /// Gid precedes uid: an unprivileged process cannot change its gid.
    /// Only async-signal-safe work; no allocation or locks after fork.
    pub(in crate::process) fn enter_checked(
        &self,
        checks: &[(MembershipStep, crate::process::launch::setup::Check); 10],
    ) -> io::Result<()> {
        self.enter_steps().map_err(|(step, error)| {
            checks
                .iter()
                .find(|(prepared, _)| *prepared == step)
                .expect("every child membership step has a prepared check")
                .1
                .fail(error)
        })
    }

    fn enter_steps(&self) -> Result<(), (MembershipStep, io::Error)> {
        // SAFETY: each syscall uses live owned descriptors or stack data.
        unsafe {
            write_pid(self.cgroup_procs.as_raw_fd(), libc::getpid())
                .map_err(|e| (MembershipStep::WritePid, e))?;
            match self.net {
                Some(Net::Offline) => isolate_network()?,
                None => (),
            }
            if libc::setgroups(0, std::ptr::null()) < 0 {
                return Err((MembershipStep::DropGroups, io::Error::last_os_error()));
            }
            if libc::setresgid(GUEST_ID, GUEST_ID, GUEST_ID) < 0 {
                return Err((MembershipStep::SetGid, io::Error::last_os_error()));
            }
            if libc::setresuid(GUEST_ID, GUEST_ID, GUEST_ID) < 0 {
                return Err((MembershipStep::SetUid, io::Error::last_os_error()));
            }
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0 {
                return Err((MembershipStep::NoNewPrivileges, io::Error::last_os_error()));
            }
            mark_descriptors().map_err(|e| (MembershipStep::MarkDescriptors, e))?;
            self.deny
                .install()
                .map_err(|e| (MembershipStep::InstallFilter, e))
        }
    }
}

#[cfg(seccomp)]
fn isolate_network() -> Result<(), (MembershipStep, io::Error)> {
    // SAFETY: all storage is on the stack; the socket belongs to this call.
    unsafe {
        if libc::unshare(libc::CLONE_NEWNET) < 0 {
            return Err((MembershipStep::UnshareNetwork, io::Error::last_os_error()));
        }
        let socket = site!(
            Silent::JailLoopbackSocket,
            libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0)
        );
        if socket < 0 {
            return Err((MembershipStep::LoopbackSocket, io::Error::last_os_error()));
        }
        let mut interface: libc::ifreq = std::mem::zeroed();
        interface.ifr_name[..LO.len()].copy_from_slice(&LO);
        interface.ifr_ifru.ifru_flags = IFF_UP;
        let result = libc::ioctl(socket, SIOCSIFFLAGS, &raw const interface);
        let error = (result < 0).then(io::Error::last_os_error);
        libc::close(socket);
        error.map_or(Ok(()), |e| Err((MembershipStep::EnableLoopback, e)))
    }
}

#[cfg(seccomp)]
fn mark_descriptors() -> io::Result<()> {
    // SAFETY: close_range marks descriptors without accessing userspace memory.
    let result = unsafe {
        site!(
            Silent::JailDescriptorMark,
            libc::syscall(
                libc::SYS_close_range,
                3 as libc::c_uint,
                libc::c_uint::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            )
        )
    };
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn subject(cgroup: &Path) -> IoSubject {
    IoSubject::JailCgroup(crate::text::quote_native(cgroup.as_os_str()))
}

/// `ENOENT` is success: the cgroup is already gone.
pub(super) fn kill(cgroup: &Path) -> Result<(), Error> {
    match write_control(cgroup, "cgroup.kill", "1") {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            Err(Error::io(IoOperation::Write, subject(cgroup), &e)
                .with_hint("commands left in it may still be running"))
        }
        _ => Ok(()),
    }
}

/// How long `rmdir` may keep answering `EBUSY`: `cgroup.kill` returns before
/// its members die.
const REMOVAL_GRACE: Duration = Duration::from_millis(500);

/// `ENOENT` is success: the cgroup is already gone.
pub(super) fn remove(cgroup: &Path) -> Result<(), Error> {
    let deadline = Instant::now() + REMOVAL_GRACE;
    let removing = |e: &io::Error| Error::io(IoOperation::RemoveDirectory, subject(cgroup), e);
    loop {
        match site!(Silent::JailCgroupRemove, std::fs::remove_dir(cgroup)) {
            Err(e) if e.raw_os_error() == Some(libc::EBUSY) => {
                if Instant::now() >= deadline {
                    return Err(removing(&e).with_hint(format!(
                        "it still held processes {} ms after `cgroup.kill`",
                        REMOVAL_GRACE.as_millis()
                    )));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            result => return result.map_err(|e| removing(&e)),
        }
    }
}

/// The `ManuallyDrop` keeps `Drop` from tearing down a second time.  The
/// removal is attempted even after a failed kill, whose error comes first.
pub(super) fn finish(cgroup: JailCgroup) -> Result<(), Error> {
    let path = std::mem::take(&mut ManuallyDrop::new(cgroup).path);
    let (killed, removed) = (kill(&path), remove(&path));
    killed.and(removed)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    #[test]
    fn the_sequence_file_keeps_its_width_and_refuses_corruption() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("seq");
        std::fs::write(&path, b"0000000009").unwrap();
        assert_eq!(next_guest_seq(&path).unwrap(), Seq::new(9).unwrap());
        assert_eq!(next_guest_seq(&path).unwrap(), Seq::new(10).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), b"0000000011");
        std::fs::write(&path, b"abc").unwrap();
        let error = next_guest_seq(&path).unwrap_err();
        assert_eq!(error, SequenceFailure::Malformed(b"abc".to_vec()));
        assert_eq!(std::fs::read(&path).unwrap(), b"abc");
        std::fs::write(&path, Count(u32::MAX).encode()).unwrap();
        assert_eq!(
            next_guest_seq(&path).unwrap_err(),
            SequenceFailure::Exhausted
        );
        assert_eq!(std::fs::read(&path).unwrap(), Count(u32::MAX).encode());
    }

    #[test]
    fn removal_takes_a_missing_cgroup_as_removed_and_reports_any_other_refusal() {
        let root = tempfile::tempdir().unwrap();
        remove(&root.path().join("gone")).unwrap();
        std::fs::write(root.path().join("cgroup.kill"), "1").unwrap();
        let error = remove(root.path()).unwrap_err();
        assert!(
            error.describe().starts_with(&format!(
                "could not remove jail cgroup {}: ",
                crate::text::quote_native(root.path().as_os_str())
            )),
            "{}",
            error.describe()
        );
        assert!(
            error.hints().is_empty(),
            "only EBUSY blames live members: {:?}",
            error.hints()
        );
    }

    #[cfg(seccomp)]
    mod confinement {
        use super::*;
        use crate::authority::sandbox::in_child;
        use std::os::unix::process::CommandExt;

        fn checked(result: libc::c_int) -> io::Result<libc::c_int> {
            if result < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(result)
            }
        }

        #[test]
        fn descriptors_above_stdio_are_marked_close_on_exec() {
            use std::os::fd::FromRawFd;

            // SAFETY: the path is static; the returned descriptor is owned here.
            let fd = checked(unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_RDONLY) }).unwrap();
            // SAFETY: open returned this fresh descriptor.
            let file = unsafe { OwnedFd::from_raw_fd(fd) };
            let fd = file.as_raw_fd();
            assert!(fd > 2);
            in_child(move || {
                mark_descriptors()?;
                // SAFETY: fd is inherited from the parent.
                let flags = checked(unsafe { libc::fcntl(fd, libc::F_GETFD) })?;
                if flags & libc::FD_CLOEXEC == 0 {
                    return Err(io::Error::from_raw_os_error(libc::EINVAL));
                }
                Ok(())
            })
            .unwrap();
        }

        fn loopback_and_unreachable_peer() -> io::Result<()> {
            // SAFETY: all socket addresses and output buffers are stack-owned.
            unsafe {
                let listener = checked(libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0))?;
                let mut address = libc::sockaddr_in {
                    sin_family: libc::sa_family_t::try_from(libc::AF_INET).unwrap(),
                    sin_port: 0,
                    sin_addr: libc::in_addr {
                        s_addr: u32::from_ne_bytes([127, 0, 0, 1]),
                    },
                    sin_zero: [0; 8],
                };
                let mut len = libc::socklen_t::try_from(size_of::<libc::sockaddr_in>()).unwrap();
                checked(libc::bind(listener, (&raw const address).cast(), len))?;
                checked(libc::listen(listener, 1))?;
                checked(libc::getsockname(
                    listener,
                    (&raw mut address).cast(),
                    &raw mut len,
                ))?;
                let client = checked(libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0))?;
                checked(libc::connect(client, (&raw const address).cast(), len))?;
                let accepted = checked(libc::accept(
                    listener,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ))?;
                libc::close(accepted);
                libc::close(client);
                libc::close(listener);
                let remote = checked(libc::socket(
                    libc::AF_INET,
                    libc::SOCK_STREAM | libc::SOCK_NONBLOCK,
                    0,
                ))?;
                address.sin_addr.s_addr = u32::from_ne_bytes([192, 0, 2, 1]);
                address.sin_port = 80_u16.to_be();
                let result = libc::connect(remote, (&raw const address).cast(), len);
                let errno = io::Error::last_os_error().raw_os_error();
                libc::close(remote);
                if result != -1 || errno != Some(libc::ENETUNREACH) {
                    return Err(io::Error::from_raw_os_error(libc::EINVAL));
                }
                Ok(())
            }
        }

        #[test]
        fn an_offline_namespace_has_loopback_and_no_route_out() {
            let user_namespace = || {
                // SAFETY: unshare affects only this child.
                checked(unsafe { libc::unshare(libc::CLONE_NEWUSER) }).map(|_| ())
            };
            if let Err(error) = in_child(move || {
                user_namespace()?;
                // SAFETY: unshare affects only this child.
                checked(unsafe { libc::unshare(libc::CLONE_NEWNET) }).map(|_| ())
            }) {
                if matches!(
                    error.raw_os_error(),
                    Some(libc::EPERM | libc::EINVAL | libc::ENOSPC | libc::EUSERS)
                ) {
                    eprintln!(
                        "skipping network isolation: an unprivileged user namespace is refused or \
                         has no capabilities (kernel.apparmor_restrict_unprivileged_userns?): {error}"
                    );
                    return;
                }
                panic!("create user and network namespaces: {error}");
            }
            in_child(move || {
                user_namespace()?;
                isolate_network().map_err(|(_, e)| e)?;
                loopback_and_unreachable_peer()
            })
            .unwrap();
        }

        /// Opt in with an empty cgroup2 directory delegated memory, pids and
        /// cpu to this root process. No guest-global jail or counter is used.
        #[test]
        fn failed_and_abandoned_launches_spare_shared_members_but_clean_kept_jails() {
            use crate::process::jail::JailLimits;
            use std::io::{Read, Write};
            use std::path::PathBuf;
            use std::process::{Command, Stdio};

            let Some(root) = std::env::var_os("RAL_TEST_CGROUP_ROOT").map(PathBuf::from) else {
                eprintln!(
                    "skipping delegated cgroup regression: set RAL_TEST_CGROUP_ROOT to an empty \
                     delegated cgroup2 directory and run as root"
                );
                return;
            };
            // SAFETY: geteuid has no preconditions.
            assert_eq!(
                unsafe { libc::geteuid() },
                0,
                "the guest jail requires root"
            );
            let path = root.join(format!("ral-jail-test-{}", std::process::id()));
            let unstopped = crate::process::DurableRoot::default().child();
            std::fs::create_dir(&path).unwrap();
            let _tree = JailCgroup::at(path.clone());
            let mut shared = JailPlan {
                ownership: Ownership::Surrendered,
                seq: Seq::new(0).unwrap(),
                net: None,
                cgroup: path.join("detached"),
                limits: JailLimits::default(),
            };
            drop(prepare_cgroup(&shared).unwrap());
            let _shared_cleanup = JailCgroup::at(shared.cgroup.clone());

            struct Member(std::process::Child);
            impl Drop for Member {
                fn drop(&mut self) {
                    let _ = self.0.kill();
                    let _ = self.0.wait();
                }
            }
            let mut member = Member(
                Command::new("/bin/cat")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()
                    .unwrap(),
            );
            std::fs::write(
                shared.cgroup.join("cgroup.procs"),
                member.0.id().to_string(),
            )
            .unwrap();
            let mut round_trip = || {
                member
                    .0
                    .stdin
                    .as_mut()
                    .unwrap()
                    .write_all(b"alive\n")
                    .unwrap();
                let mut reply = [0; 6];
                member
                    .0
                    .stdout
                    .as_mut()
                    .unwrap()
                    .read_exact(&mut reply)
                    .unwrap();
                assert_eq!(&reply, b"alive\n");
            };

            shared.limits.cpu_quota_pct = 0;
            assert_eq!(
                prepare_cgroup(&shared).err().unwrap(),
                JailFailure::Limit(JailFailureLimit {
                    cgroup: crate::path::shown(&shared.cgroup),
                    file: CgroupLimitFile::CpuMax,
                    cause: Box::new(crate::io::failure(&io::Error::from_raw_os_error(
                        libc::EINVAL
                    ))),
                }),
                "zero CPU quota must fail after earlier setup succeeds"
            );
            round_trip();
            shared.limits = JailLimits::default();
            let mut failed = crate::process::Launch::new("/nonexistent/ral-jail-test");
            failed.apply_guest_jail(&shared).unwrap();
            let Err(crate::process::Unstarted::Program(e)) = failed.spawn_detached(&unstopped)
            else {
                panic!("a program that does not exist is not born");
            };
            assert_eq!(e.kind(), io::ErrorKind::NotFound);
            round_trip();
            let mut abandoned = crate::process::Launch::new("/bin/true");
            abandoned.apply_guest_jail(&shared).unwrap();
            drop(abandoned);
            round_trip();
            assert!(
                shared.cgroup.is_dir(),
                "shared membership must not remove the leaf"
            );

            let mut kept = JailPlan {
                ownership: Ownership::Kept,
                cgroup: path.join("exec-kept"),
                ..shared
            };
            kept.limits.cpu_quota_pct = 0;
            assert_eq!(
                prepare_cgroup(&kept).err().unwrap(),
                JailFailure::Limit(JailFailureLimit {
                    cgroup: crate::path::shown(&kept.cgroup),
                    file: CgroupLimitFile::CpuMax,
                    cause: Box::new(crate::io::failure(&io::Error::from_raw_os_error(
                        libc::EINVAL
                    ))),
                })
            );
            assert!(
                !kept.cgroup.exists(),
                "failed kept preparation must remove its leaf"
            );
            kept.limits = JailLimits::default();
            let mut failed = crate::process::Launch::new("/nonexistent/ral-jail-test");
            failed.apply_guest_jail(&kept).unwrap();
            let Err(crate::process::Unstarted::Program(e)) = failed.spawn_leader(&unstopped) else {
                panic!("a program that does not exist is not born");
            };
            assert_eq!(e.kind(), io::ErrorKind::NotFound);
            assert!(
                !kept.cgroup.exists(),
                "failed kept spawn must remove its leaf"
            );
            let mut abandoned = crate::process::Launch::new("/bin/true");
            abandoned.apply_guest_jail(&kept).unwrap();
            std::fs::write(kept.cgroup.join("cgroup.procs"), member.0.id().to_string()).unwrap();
            drop(abandoned);
            assert!(
                !kept.cgroup.exists(),
                "abandoned kept launch must remove its leaf"
            );
            assert!(
                !member.0.wait().unwrap().success(),
                "kept teardown must kill its member"
            );
        }

        #[test]
        fn the_whole_jail_drops_identity_and_installs_the_deny_set() {
            use crate::process::jail::JailLimits;
            // SAFETY: geteuid has no preconditions.
            if unsafe { libc::geteuid() } != 0 {
                eprintln!("skipping whole guest jail: it requires euid 0");
                return;
            }
            let mapped = std::fs::read_to_string("/proc/self/uid_map")
                .unwrap()
                .lines()
                .any(|line| {
                    let fields = line
                        .split_whitespace()
                        .map(|n| n.parse::<u64>().unwrap())
                        .collect::<Vec<_>>();
                    fields[0] <= u64::from(GUEST_ID) && u64::from(GUEST_ID) < fields[0] + fields[2]
                });
            if !mapped {
                eprintln!(
                    "skipping whole guest jail: GUEST_ID {GUEST_ID} is outside /proc/self/uid_map"
                );
                return;
            }
            let root = tempfile::tempdir().unwrap();
            std::fs::write(root.path().join("cgroup.procs"), b"").unwrap();
            let plan = JailPlan {
                ownership: Ownership::Kept,
                seq: Seq::new(0).unwrap(),
                net: None,
                cgroup: root.path().to_owned(),
                limits: JailLimits::default(),
            };
            let mut launch = crate::process::Launch::new("/bin/true");
            launch.apply_guest_jail(&plan).unwrap();
            let (mut cmd, _jail) = launch.installed();
            // SAFETY: the probe only makes raw syscalls after the installed setup.
            unsafe {
                cmd.pre_exec(move || {
                    if libc::getuid() != GUEST_ID {
                        return Err(io::Error::from_raw_os_error(libc::EINVAL));
                    }
                    let vsock = libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM, 0);
                    let errno = io::Error::last_os_error().raw_os_error();
                    if vsock != -1 || errno != Some(libc::EPERM) {
                        return Err(io::Error::from_raw_os_error(libc::EINVAL));
                    }
                    let inet = checked(libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0))?;
                    libc::close(inet);
                    Ok(())
                });
            }
            assert!(cmd.spawn().unwrap().wait().unwrap().success());
        }
    }
}
