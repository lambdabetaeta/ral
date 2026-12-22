use super::*;
use std::io;

fn probe_errno(result: io::Result<()>) -> Option<i32> {
    result.err().map(|error| {
        error
            .raw_os_error()
            .expect("a syscall probe returns an OS error")
    })
}

fn compare_probe(
    name: &str,
    refused: bool,
    probe: impl Fn() -> io::Result<()> + Copy + Send + Sync + 'static,
) {
    let deny = confinement_programs().expect("the deny-set compiles");
    let unfiltered = probe_errno(in_child(probe));
    let filtered = probe_errno(in_child(move || {
        deny.install()?;
        probe()
    }));
    if refused && unfiltered == Some(libc::EPERM) {
        eprintln!(
            "skipping {name}: the unfiltered call returns EPERM; host policy, missing \
             CAP_NET_RAW or kernel.io_uring_disabled may already refuse it"
        );
        return;
    }
    if refused {
        assert_eq!(filtered, Some(libc::EPERM), "{name}: filtered errno");
    } else {
        assert_eq!(filtered, unfiltered, "{name}: the deny-set must admit it");
    }
}

fn socket(family: u64, kind: i32, protocol: i32) -> io::Result<()> {
    // SAFETY: socket takes integer arguments; its result belongs to this child.
    let fd = unsafe { libc::syscall(libc::SYS_socket, family, kind, protocol) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd was just opened by this probe.
    unsafe { libc::syscall(libc::SYS_close, fd) };
    Ok(())
}

fn socketpair(family: i32) -> io::Result<()> {
    let mut fds = [-1; 2];
    // SAFETY: fds has space for both descriptors.
    let result = unsafe { libc::socketpair(family, libc::SOCK_STREAM, 0, fds.as_mut_ptr()) };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    for fd in fds {
        // SAFETY: both descriptors were just opened by this probe.
        unsafe { libc::close(fd) };
    }
    Ok(())
}

fn io_uring(nr: i64, first: i64) -> io::Result<()> {
    // SAFETY: null buffers and fd -1 cannot access memory or an existing ring.
    let result = unsafe { libc::syscall(nr, first, 0_i64, 0_i64, 0_i64, 0_i64, 0_i64) };
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[test]
fn socket_families_outside_the_grant_model_are_refused() {
    for (name, family, kind, protocol) in [
        ("AF_VSOCK", libc::AF_VSOCK, libc::SOCK_STREAM, 0),
        ("AF_PACKET", libc::AF_PACKET, libc::SOCK_RAW, 0),
        ("AF_ALG", libc::AF_ALG, libc::SOCK_SEQPACKET, 0),
        (
            "NETLINK_SOCK_DIAG",
            libc::AF_NETLINK,
            libc::SOCK_RAW,
            libc::NETLINK_SOCK_DIAG,
        ),
        (
            "NETLINK_KOBJECT_UEVENT",
            libc::AF_NETLINK,
            libc::SOCK_DGRAM,
            libc::NETLINK_KOBJECT_UEVENT,
        ),
    ] {
        compare_probe(name, true, move || {
            socket(u64::from(family.cast_unsigned()), kind, protocol)
        });
    }
    compare_probe("AF_TIPC socketpair", true, || socketpair(libc::AF_TIPC));
    compare_probe("AF_VSOCK with high bits", true, || {
        socket(
            (1_u64 << 32) | u64::from(libc::AF_VSOCK.cast_unsigned()),
            libc::SOCK_STREAM,
            0,
        )
    });
}

#[test]
fn internet_routing_and_unix_sockets_remain_admitted() {
    for (name, family, kind, protocol) in [
        ("AF_INET stream", libc::AF_INET, libc::SOCK_STREAM, 0),
        ("AF_INET datagram", libc::AF_INET, libc::SOCK_DGRAM, 0),
        ("AF_INET6 stream", libc::AF_INET6, libc::SOCK_STREAM, 0),
        ("AF_INET6 datagram", libc::AF_INET6, libc::SOCK_DGRAM, 0),
        (
            "NETLINK_ROUTE",
            libc::AF_NETLINK,
            libc::SOCK_RAW,
            libc::NETLINK_ROUTE,
        ),
        ("AF_UNIX", libc::AF_UNIX, libc::SOCK_STREAM, 0),
    ] {
        compare_probe(name, false, move || {
            socket(u64::from(family.cast_unsigned()), kind, protocol)
        });
    }
    compare_probe("AF_UNIX socketpair", false, || socketpair(libc::AF_UNIX));
    compare_probe("AF_INET with high bits", false, || {
        socket(
            (1_u64 << 32) | u64::from(libc::AF_INET.cast_unsigned()),
            libc::SOCK_STREAM,
            0,
        )
    });
}

#[test]
fn io_uring_cannot_bypass_the_socket_rules() {
    for (name, nr, first) in [
        ("io_uring_setup", libc::SYS_io_uring_setup, 0),
        ("io_uring_enter", libc::SYS_io_uring_enter, -1),
        ("io_uring_register", libc::SYS_io_uring_register, -1),
    ] {
        compare_probe(name, true, move || io_uring(nr, first));
    }
}

/// The null device answers every terminal request `ENOTTY` where admitted.
#[test]
fn terminal_injection_is_refused() {
    use std::os::fd::AsRawFd;
    let null = std::fs::File::open("/dev/null").unwrap();
    let fd = null.as_raw_fd();
    for (name, request, refused) in [
        ("TIOCGWINSZ", libc::TIOCGWINSZ, false),
        ("TIOCSTI", libc::TIOCSTI, true),
        ("TIOCLINUX", libc::TIOCLINUX, true),
    ] {
        compare_probe(name, refused, move || {
            let mut size = [0_u16; 4];
            // SAFETY: `size` covers a winsize, the most any request writes.
            match unsafe { libc::ioctl(fd, request, size.as_mut_ptr()) } {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            }
        });
    }
}

/// Reach into another process is killed, naming and signalling one is not.
#[cfg(seccomp)]
#[test]
fn process_reach_is_killed_by_installed_programs() {
    use std::os::unix::process::ExitStatusExt;
    let deny = confinement_programs().expect("the deny-set compiles");
    let ended = |nr| {
        let status = status_of(move || {
            deny.install()?;
            // SAFETY: zero arguments provide no memory or process authority.
            unsafe { libc::syscall(nr, 0_i64, 0_i64, 0_i64, 0_i64, 0_i64, 0_i64) };
            Ok(())
        });
        status.expect("a probe spawns").signal()
    };
    for call in [
        syscall!(SYS_pidfd_getfd),
        syscall!(SYS_process_madvise),
        syscall!(SYS_process_mrelease),
        syscall!(SYS_kcmp),
        #[cfg(target_arch = "x86_64")]
        syscall!(SYS_modify_ldt),
    ] {
        assert_eq!(ended(call.nr), Some(libc::SIGSYS), "{}", call.name);
    }
    for nr in [
        libc::SYS_getpid,
        libc::SYS_kill,
        libc::SYS_pidfd_open,
        libc::SYS_pidfd_send_signal,
    ] {
        assert_eq!(ended(nr), None, "syscall {nr}");
    }
}

#[cfg(seccomp)]
#[test]
fn killed_names_every_killed_call_and_no_errno_call() {
    let lines: Vec<_> = killed().collect();
    let mut names = std::collections::BTreeSet::new();
    for line in &lines {
        let (calls, reason) = line.split_once(": ").expect("calls and a reason");
        assert!(
            !reason.contains("envelope") && !reason.contains("mask"),
            "{line}"
        );
        for call in calls.split(", ") {
            let name = call
                .strip_prefix('`')
                .and_then(|name| name.strip_suffix('`'))
                .expect("a syscall name in backticks");
            assert!(names.insert(name), "duplicate syscall name: {name}");
        }
    }
    let mut kill_rules = 0;
    for rule in DENY_RULES {
        let kills = matches!(rule.verdict, Verdict::Kill(_));
        kill_rules += usize::from(kills);
        for call in rule.calls {
            assert_eq!(names.remove(call.name), kills, "{}", call.name);
        }
    }
    assert!(names.is_empty(), "unknown calls: {names:?}");
    assert_eq!(lines.len(), kill_rules);
}
