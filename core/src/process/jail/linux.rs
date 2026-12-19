//! The jail's Linux edge: budgets, network isolation, identity, Landlock and seccomp.

use super::{GuestJail, JailLimits, Network};
use crate::fact::{CgroupLimitFile, JailFailure, LaunchFailure, MembershipStep, OsFailure};
use crate::process::Ownership;
use crate::process::domain::{Admission, Domain, cgroup_dir, cgroup_name, write_control};
use crate::process::launch::refused;
use crate::process::seccomp::Programs;
use crate::process::site::Silent;
use crate::site::site;
use guest_abi::layout::GUEST_ID;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};

#[allow(clippy::cast_possible_wrap, reason = "ASCII fits c_char")]
const LO: [libc::c_char; 2] = [b'l' as libc::c_char, b'o' as libc::c_char];
#[allow(clippy::cast_possible_truncation, reason = "IFF_UP is 1")]
const IFF_UP: libc::c_short = libc::IFF_UP as libc::c_short;
#[allow(
    clippy::cast_possible_truncation,
    reason = "0x8914 fits the ioctl request type"
)]
const SIOCSIFFLAGS: libc::Ioctl = libc::SIOCSIFFLAGS as libc::Ioctl;

/// Set budgets in `dir`. Refuse launch if any limit cannot be set.
fn budget(dir: BorrowedFd<'_>, cgroup: &str, limits: JailLimits) -> Result<(), JailFailure> {
    const PERIOD_US: u64 = 100_000;
    let quota_us = PERIOD_US * u64::from(limits.cpu_quota_pct) / 100;
    [
        (
            CgroupLimitFile::MemoryMax,
            "memory.max",
            limits.memory_max.to_string(),
        ),
        (
            CgroupLimitFile::PidsMax,
            "pids.max",
            limits.pids_max.to_string(),
        ),
        (
            CgroupLimitFile::CpuMax,
            "cpu.max",
            format!("{quota_us} {PERIOD_US}"),
        ),
    ]
    .into_iter()
    .try_for_each(|(file, name, value)| {
        write_control(dir, name, &value).map_err(|e| JailFailure::Limit {
            cgroup: cgroup.to_owned(),
            file,
            cause: Box::new(crate::io::failure(&e)),
        })
    })
}

/// Admit `command` to the cgroup `ownership` picks, with its budgets: the
/// named admission a child joins by. Only a kept command gets a domain,
/// abandoned if its budgets fail.
fn admit(
    jail: GuestJail,
    ownership: Ownership,
    command: String,
) -> Result<(Option<Domain>, Admission, String), LaunchFailure> {
    match ownership {
        Ownership::Kept => {
            let (domain, admission) = jail.session.admit(command).map_err(LaunchFailure::Domain)?;
            let cgroup = domain.name();
            match budget(domain.controls(), &cgroup, jail.limits) {
                Ok(()) => Ok((Some(domain), admission, cgroup)),
                Err(failure) => {
                    domain.abandon();
                    Err(LaunchFailure::Jail(failure))
                }
            }
        }
        Ownership::Surrendered => {
            let cgroup = cgroup_name(jail.detached);
            let membership = |e: io::Error| {
                LaunchFailure::Jail(JailFailure::Membership {
                    cgroup: cgroup.clone(),
                    step: MembershipStep::OpenProcs,
                    cause: OsFailure::from(&e),
                })
            };
            let dir = cgroup_dir(jail.detached).map_err(membership)?;
            budget(dir.as_fd(), &cgroup, jail.limits).map_err(LaunchFailure::Jail)?;
            let admission = Admission::of(dir.as_fd()).map_err(membership)?;
            Ok((None, admission, cgroup))
        }
    }
}

/// Format and write a pid without allocating: this runs in the pre-exec
/// closure, where allocation is forbidden.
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
pub(in crate::process) struct Entry {
    network: Network,
    deny: &'static Programs,
    /// Whether the jail execs the program and marks its inherited descriptors.
    /// The trampoline otherwise sweeps them itself.
    execs_program: bool,
    admission: Admission,
    /// The cgroup's name, for a membership step's failure.
    cgroup: String,
}

impl Entry {
    /// The kept command's domain, if any, and its entry.
    pub(in crate::process) fn prepare(
        jail: GuestJail,
        ownership: Ownership,
        network: Network,
        deny: &'static Programs,
        execs_program: bool,
        command: String,
    ) -> Result<(Option<Domain>, Self), crate::error::Error> {
        let (domain, admission, cgroup) = admit(jail, ownership, command).map_err(refused)?;
        Ok((
            domain,
            Self {
                network,
                deny,
                execs_program,
                admission,
                cgroup,
            },
        ))
    }

    pub(in crate::process) fn checks(
        &self,
        evidence: &mut crate::process::launch::setup::Evidence,
    ) -> [(MembershipStep, crate::process::launch::setup::Check); 11] {
        use MembershipStep::{
            DropGroups, EnableLoopback, EnterScope, InstallFilter, LoopbackSocket, MarkDescriptors,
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
            EnterScope,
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
        checks: &[(MembershipStep, crate::process::launch::setup::Check); 11],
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
            write_pid(self.admission.as_fd().as_raw_fd(), libc::getpid())
                .map_err(|e| (MembershipStep::WritePid, e))?;
            match self.network {
                Network::Isolated => isolate_network()?,
                Network::Shared => (),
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
            enter_scope().map_err(|e| (MembershipStep::EnterScope, e))?;
            if self.execs_program {
                mark_descriptors().map_err(|e| (MembershipStep::MarkDescriptors, e))?;
            }
            self.deny
                .install()
                .map_err(|e| (MembershipStep::InstallFilter, e))
        }
    }
}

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

fn enter_scope() -> io::Result<()> {
    // landlock_ruleset_attr at ABI 6.
    #[repr(C)]
    struct RulesetAttr {
        handled_access_fs: u64,
        handled_access_net: u64,
        scoped: u64,
    }

    #[repr(C, packed)]
    struct PathBeneathAttr {
        allowed_access: u64,
        parent_fd: libc::c_int,
    }
    const _: () = assert!(size_of::<PathBeneathAttr>() == 12);

    const REFER: u64 = 1_u64 << 13;
    const RULE_PATH_BENEATH: libc::c_uint = 1;
    const ABSTRACT_UNIX_SOCKET: u64 = 1 << 0;
    const SIGNAL: u64 = 1 << 1;
    let attr = RulesetAttr {
        // Even an unhandled REFER is denied by default and cannot be restored by a later layer.
        handled_access_fs: REFER,
        handled_access_net: 0,
        scoped: SIGNAL | ABSTRACT_UNIX_SOCKET,
    };
    // SAFETY: the attribute is live stack data of the size passed.
    let fd = unsafe {
        site!(
            crate::site::Silent::LandlockCreate,
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                &raw const attr,
                size_of::<RulesetAttr>(),
                0 as libc::c_uint,
            )
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "success returns a Linux fd"
    )]
    let ruleset = fd as RawFd;
    // SAFETY: the path is static, the rule is live stack data, and both fds are owned here.
    unsafe {
        let result = 'install: {
            let root = site!(
                Silent::JailScopeRoot,
                libc::open(
                    c"/".as_ptr(),
                    libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
                )
            );
            if root < 0 {
                break 'install Err(io::Error::last_os_error());
            }
            let rule = PathBeneathAttr {
                allowed_access: REFER,
                parent_fd: root,
            };
            let added = site!(
                crate::site::Silent::LandlockAdmit,
                libc::syscall(
                    libc::SYS_landlock_add_rule,
                    ruleset,
                    RULE_PATH_BENEATH,
                    &raw const rule,
                    0 as libc::c_uint,
                )
            );
            let error = (added < 0).then(io::Error::last_os_error);
            libc::close(root);
            if let Some(error) = error {
                break 'install Err(error);
            }
            let restricted = site!(
                crate::site::Silent::LandlockRestrict,
                libc::syscall(libc::SYS_landlock_restrict_self, ruleset, 0 as libc::c_uint)
            );
            (restricted < 0)
                .then(io::Error::last_os_error)
                .map_or(Ok(()), Err)
        };
        libc::close(ruleset);
        result
    }
}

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

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    fn deny() -> &'static Programs {
        crate::authority::sandbox::confinement_programs().expect("the deny-set compiles")
    }

    mod confinement {
        use super::*;
        use crate::authority::sandbox::in_child;
        use std::os::fd::OwnedFd;
        use std::os::unix::process::CommandExt;

        fn checked(result: libc::c_int) -> io::Result<libc::c_int> {
            if result < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(result)
            }
        }

        #[test]
        fn the_scope_refuses_a_signal_outside_its_domain() {
            use std::process::Command;

            crate::require_landlock!(6);
            let run = |script: &str| {
                let mut command = Command::new("/bin/sh");
                // SAFETY: the hook uses only stack data and raw syscalls.
                unsafe {
                    command.pre_exec(|| {
                        let on: libc::c_ulong = 1;
                        let off: libc::c_ulong = 0;
                        checked(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, on, off, off, off))?;
                        enter_scope()
                    });
                }
                command
                    .args(["-c", script])
                    .status()
                    .expect("spawn a shell in the Landlock scope")
            };
            assert!(run("kill -0 $PPID").code().is_some_and(|code| code != 0));
            assert!(run("kill -0 $$").success());
        }

        #[test]
        fn the_scope_allows_renaming_between_sibling_directories() {
            use std::ffi::CString;
            use std::fs;
            use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};

            crate::require_landlock!(6);
            let tree = tempfile::tempdir().expect("create a rename fixture");
            let from = tree.path().join("from");
            let to = tree.path().join("to");
            fs::create_dir(&from).expect("create source directory");
            fs::create_dir(&to).expect("create destination directory");
            let source = from.join("file");
            let destination = to.join("file");
            fs::write(&source, b"").expect("create source file");
            let before = source.symlink_metadata().expect("stat source file");
            let identity = (before.dev(), before.ino());
            let [source_c, destination_c] = [&source, &destination].map(|path| {
                CString::new(path.as_os_str().as_bytes()).expect("fixture path has no NUL")
            });

            // SAFETY: prctl affects only the child; both paths are live C strings.
            in_child(move || unsafe {
                let on: libc::c_ulong = 1;
                let off: libc::c_ulong = 0;
                checked(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, on, off, off, off))?;
                enter_scope()?;
                checked(libc::rename(source_c.as_ptr(), destination_c.as_ptr())).map(|_| ())
            })
            .expect("rename between sibling directories under the jail scope alone");

            let missing = source.symlink_metadata().expect_err("source must be gone");
            assert_eq!(missing.kind(), io::ErrorKind::NotFound);
            let after = destination.symlink_metadata().expect("stat renamed file");
            assert_eq!((after.dev(), after.ino()), identity);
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
        /// cpu to this root process. It stands in for `ral-exec`: the test
        /// makes a session and its `detached` beneath it, as init does.
        #[test]
        fn failed_and_abandoned_launches_spare_shared_members_but_clean_kept_jails() {
            use crate::process::domain::tests::Delegated;
            use std::io::{Read, Write};
            use std::process::{Command, Stdio};

            let Some(tree) = Delegated::open("jail") else {
                return;
            };
            let unstopped = crate::process::SessionScope::default().child();
            let detached = tree.detached();
            let mut jail = tree.jail(JailLimits::default());
            let zero_cpu = |cgroup: String| {
                LaunchFailure::Jail(JailFailure::Limit {
                    cgroup,
                    file: CgroupLimitFile::CpuMax,
                    cause: Box::new(crate::io::failure(&io::Error::from_raw_os_error(
                        libc::EINVAL,
                    ))),
                })
            };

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
            std::fs::write(detached.join("cgroup.procs"), member.0.id().to_string()).unwrap();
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

            jail.limits.cpu_quota_pct = 0;
            assert_eq!(
                admit(jail, Ownership::Surrendered, "test".into())
                    .err()
                    .unwrap(),
                zero_cpu(cgroup_name(jail.detached)),
                "zero CPU quota must fail after earlier setup succeeds"
            );
            round_trip();
            jail.limits = JailLimits::default();
            let mut failed = crate::process::Launch::new("/nonexistent/ral-jail-test");
            failed
                .apply_guest_jail(
                    jail,
                    Ownership::Surrendered,
                    Network::Shared,
                    deny(),
                    "/nonexistent/ral-jail-test".into(),
                )
                .unwrap();
            let Err(crate::process::Unstarted::Program(e)) = failed.spawn_detached(&unstopped)
            else {
                panic!("a program that does not exist is not born");
            };
            assert_eq!(e.kind(), io::ErrorKind::NotFound);
            round_trip();
            let mut abandoned = crate::process::Launch::new("/bin/true");
            abandoned
                .apply_guest_jail(
                    jail,
                    Ownership::Surrendered,
                    Network::Shared,
                    deny(),
                    "/bin/true".into(),
                )
                .unwrap();
            drop(abandoned);
            round_trip();
            assert!(
                detached.is_dir(),
                "shared membership must not remove the leaf"
            );

            // Leaves are numbered from 0 within the session.
            jail.limits.cpu_quota_pct = 0;
            assert_eq!(
                admit(jail, Ownership::Kept, "test".into()).err().unwrap(),
                zero_cpu(cgroup_name(&crate::path::shown(tree.leaf(0))))
            );
            assert!(
                !tree.leaf(0).exists(),
                "failed kept preparation must remove its leaf"
            );
            jail.limits = JailLimits::default();
            let mut failed = crate::process::Launch::new("/nonexistent/ral-jail-test");
            failed
                .apply_guest_jail(
                    jail,
                    Ownership::Kept,
                    Network::Shared,
                    deny(),
                    "/nonexistent/ral-jail-test".into(),
                )
                .unwrap();
            let Err(crate::process::Unstarted::Program(e)) = failed.spawn_leader(&unstopped) else {
                panic!("a program that does not exist is not born");
            };
            assert_eq!(e.kind(), io::ErrorKind::NotFound);
            assert!(
                !tree.leaf(1).exists(),
                "failed kept spawn must remove its leaf"
            );
            let mut abandoned = crate::process::Launch::new("/bin/true");
            abandoned
                .apply_guest_jail(
                    jail,
                    Ownership::Kept,
                    Network::Shared,
                    deny(),
                    "/bin/true".into(),
                )
                .unwrap();
            std::fs::write(tree.leaf(2).join("cgroup.procs"), member.0.id().to_string()).unwrap();
            drop(abandoned);
            assert!(
                !member.0.wait().unwrap().success(),
                "a dropped kept launch must kill its member"
            );
        }

        /// A leaf distributing a domain controller rejects admission with EBUSY.
        /// The launch refuses and removes the leaf.
        #[test]
        fn a_child_that_cannot_join_its_domain_runs_nothing_and_leaves_no_leaf() {
            use crate::process::domain::tests::{Delegated, control, ended};
            use crate::process::{Launch, StdioSpec};

            let Some(tree) = Delegated::open("write-pid") else {
                return;
            };
            let (mut ours, theirs) = control();
            let mut launch = Launch::new("/bin/sh");
            launch
                .args(["-c", "echo ran >&0"])
                .stdin(StdioSpec::from_owned(theirs));
            launch
                .apply_guest_jail(
                    tree.jail(JailLimits::default()),
                    Ownership::Kept,
                    Network::Shared,
                    deny(),
                    "never runs".into(),
                )
                .unwrap();
            std::fs::write(tree.leaf(0).join("cgroup.subtree_control"), "+memory").unwrap();
            let Err(why) = launch.spawn_leader(&crate::process::SessionScope::default().child())
            else {
                panic!("a child that cannot join its domain is not born");
            };
            assert!(
                matches!(
                    crate::test_helper::refusal(why),
                    LaunchFailure::Jail(JailFailure::Membership {
                        step: MembershipStep::WritePid,
                        ..
                    })
                ),
                "the refusal names the failed join"
            );
            assert!(!tree.leaf(0).exists(), "the failed birth removes its leaf");
            assert_eq!(ended(&mut ours), "", "nothing ran");
        }

        /// A survivor in `detached` outlives the session's teardown.
        #[test]
        fn a_detached_survivor_outlives_its_sessions_end() {
            use crate::process::domain::tests::{Delegated, control, ended, pid, populated};
            use crate::process::group::Survivor;
            use crate::process::{Launch, StdioSpec};

            let Some(tree) = Delegated::open("detach") else {
                return;
            };
            let jail = tree.jail(JailLimits::default());
            let scope = crate::process::SessionScope::default().child();
            let waiter = |stdin: std::os::fd::OwnedFd, ownership: Ownership, command: &str| {
                let mut launch = Launch::new("/usr/bin/timeout");
                launch
                    .args(["60", "/bin/sh", "-c", "echo $PPID >&0; exec cat >/dev/null"])
                    .stdin(StdioSpec::from_owned(stdin))
                    .stdout(StdioSpec::Null)
                    .stderr(StdioSpec::Null);
                launch
                    .apply_guest_jail(jail, ownership, Network::Shared, deny(), command.into())
                    .unwrap();
                launch
            };
            let (mut kept_ours, kept_theirs) = control();
            let mut kept = waiter(kept_theirs, Ownership::Kept, "kept")
                .spawn_leader(&scope)
                .unwrap_or_else(|why| panic!("spawn the kept command: {why:?}"));
            assert_eq!(pid(&mut kept_ours), kept.child.id());
            let (mut survivor_ours, survivor_theirs) = control();
            let Survivor::Named(survivor) =
                waiter(survivor_theirs, Ownership::Surrendered, "survivor")
                    .spawn_detached(&scope)
                    .unwrap_or_else(|why| panic!("detach the survivor: {why:?}"))
            else {
                panic!("the survivor's pid is named");
            };
            assert_eq!(pid(&mut survivor_ours), survivor);

            tree.end();
            ended(&mut kept_ours);
            assert!(!kept.child.reap().unwrap().success());
            assert!(
                populated(&tree.detached()),
                "the survivor outlives its session"
            );
            assert!(
                std::fs::read_to_string(tree.detached().join("cgroup.procs"))
                    .unwrap()
                    .lines()
                    .any(|line| line == survivor.to_string())
            );
            drop(tree);
            ended(&mut survivor_ours);
        }

        #[test]
        fn the_whole_jail_drops_identity_and_installs_the_deny_set() {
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
            // A plain directory stands in for `detached`, with the files the
            // jail writes.
            let root = tempfile::tempdir().unwrap();
            for file in ["cgroup.procs", "memory.max", "pids.max", "cpu.max"] {
                std::fs::write(root.path().join(file), b"").unwrap();
            }
            let jail = GuestJail {
                session: crate::process::domain::Session::stand_in(root.path()),
                detached: crate::path::shown(root.path()).leak(),
                limits: JailLimits::default(),
            };
            let mut launch = crate::process::Launch::new("/bin/true");
            launch
                .apply_guest_jail(
                    jail,
                    Ownership::Surrendered,
                    Network::Shared,
                    deny(),
                    "/bin/true".into(),
                )
                .unwrap();
            let (mut cmd, _domain) = launch.installed();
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
