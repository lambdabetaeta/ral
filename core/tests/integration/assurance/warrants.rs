#![cfg(any(target_os = "linux", target_os = "macos"))]

//! Descriptor fixtures run before libtest can start threads or open files.

use ral_core::test_helper::confinement::{Output, admitted, probe, run};
use ral_core::test_helper::stack;
use std::io::Write;
use std::os::fd::IntoRawFd;
use std::process::Command;

const FIXTURE: &str = "RAL_WARRANT_FD_FIXTURE";
const HELD: &[i32] = &[3, 97, 200, 300];

/// Before boot, which would otherwise lose a pin it opened at one of them.
pub(crate) fn hold() {
    if std::env::var_os(FIXTURE).is_some() {
        hold_descriptors();
    }
}

/// After boot, whose pins a grant launches through.
pub(crate) fn fixture() {
    let Ok(source) = std::env::var(FIXTURE) else {
        return;
    };
    // SAFETY: this fixture precedes all threads.
    unsafe { std::env::remove_var(FIXTURE) };
    let out = run(stack([]), &source);
    std::io::stdout().write_all(out.stdout.as_bytes()).unwrap();
    std::io::stderr().write_all(out.stderr.as_bytes()).unwrap();
    std::process::exit(out.status);
}

fn hold_descriptors() {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: limit is writable.
    assert_eq!(
        unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) },
        0,
        "getrlimit(RLIMIT_NOFILE): {}",
        std::io::Error::last_os_error()
    );
    if limit.rlim_cur < 301 {
        limit.rlim_cur = 301;
        // SAFETY: only this subprocess's soft limit changes.
        assert_eq!(
            unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit) },
            0,
            "the descriptor fixture needs fd 300: {}",
            std::io::Error::last_os_error()
        );
    }
    // Never closed: under bare stdio it is itself the first held descriptor.
    let null = std::fs::File::open("/dev/null").unwrap().into_raw_fd();
    for &fd in HELD {
        // SAFETY: only this isolated fixture uses these descriptor numbers.
        assert_eq!(
            unsafe { libc::dup2(null, fd) },
            fd,
            "dup2 to fd {fd}: {}",
            std::io::Error::last_os_error()
        );
        // SAFETY: fd is open; clear CLOEXEC even when dup2 was a no-op.
        assert_eq!(unsafe { libc::fcntl(fd, libc::F_SETFD, 0) }, 0);
    }
    limit.rlim_cur = 256;
    // SAFETY: the hard limit stays unchanged, and all fixture descriptors are open.
    assert_eq!(
        unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit) },
        0
    );
    for &fd in HELD {
        // SAFETY: F_GETFD only inspects a descriptor, including above the soft limit.
        assert_eq!(unsafe { libc::fcntl(fd, libc::F_GETFD) }, 0);
    }
}

fn launch(source: &str) -> Output {
    Command::new(std::env::current_exe().unwrap())
        .env(FIXTURE, source)
        .output()
        .expect("the descriptor fixture starts")
        .into()
}

/// An fs grant reading only this binary's directory.
fn confining(body: &str) -> String {
    let exe = std::env::current_exe().unwrap();
    format!(
        "grant [allow: [read: [`absolute '{}']]] {{ {body} }}",
        exe.parent().unwrap().display()
    )
}

fn fd_probe(confined: bool) -> Output {
    let exe = std::env::current_exe().unwrap();
    let request = probe::request(&["fds", "0", "1", "2", "3", "97", "200", "300"]);
    let source = format!(
        "within [env: [:, RAL_TEST_PROBE: '{request}']] {{ {} }}",
        exe.display()
    );
    launch(&if confined { confining(&source) } else { source })
}

#[test]
fn a_confined_file_inherits_only_stdio_even_above_a_lowered_soft_limit() {
    let proof = ral_core::require_confinement!();
    let ambient = fd_probe(false);
    let confined = fd_probe(true);
    admitted(&proof, &ambient, "ok\n");
    admitted(&proof, &confined, "ok\n");
    for fd in HELD {
        let marker = format!("{fd} open\n");
        admitted(&proof, &ambient, &marker);
    }
    assert_eq!(
        confined.stdout, "0 open\n1 open\n2 open\nok\n",
        "{confined:?}"
    );
}

#[cfg(all(target_os = "linux", feature = "coreutils"))]
#[cfg_attr(
    ctor_without_argv,
    ignore = "bundled tools need std's argv, absent in musl constructors"
)]
#[test]
fn a_confined_bundled_tool_holds_only_stdio_and_its_own_directory() {
    let proof = ral_core::require_confinement!();
    let out = launch(&confining("ls -1 /proc/self/fd"));
    admitted(&proof, &out, "0\n1\n2\n");
    assert_eq!(out.stdout, "0\n1\n2\n3\n", "{out:?}");
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use ral_core::data::FOValue;
    use ral_core::data::datum::{Datum as _, record_map, tag};
    use ral_core::data::json::to_datum_vec;
    use ral_core::test_helper::confinement::denied;
    use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
    use std::ffi::OsString;
    use std::io::Seek;
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;

    fn parcel(args: &[&str], sealed: bool) -> std::os::fd::OwnedFd {
        let exe = std::env::current_exe().unwrap().into_os_string();
        let record = |fields: Vec<(&str, FOValue)>| {
            record_map(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
        };
        let image = record(vec![
            ("real", exe.encode()),
            ("arg0", OsString::from("probe").encode()),
        ]);
        let warrant = record(vec![
            ("confinement", None::<()>.encode()),
            // Kept would hand over the test runner's own group.
            ("ownership", tag("surrendered", None)),
            ("image", tag("file", Some(image))),
            (
                "args",
                args.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .encode(),
            ),
            ("env", Vec::<(OsString, OsString)>::new().encode()),
        ]);
        let mut file = std::fs::File::from(
            memfd_create(
                "warrant-fixture",
                MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
            )
            .unwrap(),
        );
        file.write_all(&to_datum_vec(warrant)).unwrap();
        file.rewind().unwrap();
        if sealed {
            fcntl_add_seals(
                &file,
                SealFlags::SHRINK | SealFlags::GROW | SealFlags::WRITE | SealFlags::SEAL,
            )
            .unwrap();
        }
        rustix::io::fcntl_dupfd_cloexec(&file, 98).unwrap()
    }

    /// The trampoline run on `parcel` and a report socket: its output, and
    /// what it said on the report.
    fn invoke(parcel: &std::os::fd::OwnedFd, extra: &[&str]) -> (Output, Vec<u8>) {
        use std::io::Read;
        let (mut said, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let writer = rustix::io::fcntl_dupfd_cloexec(&theirs, 98).unwrap();
        // Every writer held here must go, or the read below never sees EOF.
        drop(theirs);
        let (fd, report) = (parcel.as_raw_fd(), writer.as_raw_fd());
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--warrant", &fd.to_string(), &report.to_string()])
            .args(extra)
            .env("RAL_TEST_PROBE", probe::request(&["fds", "0", "1", "2"]));
        // SAFETY: both stay open through spawn; fcntl is async-signal-safe.
        unsafe {
            cmd.pre_exec(move || {
                for at in [fd, report] {
                    if libc::fcntl(at, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let out = cmd.output().expect("the warrant trampoline starts").into();
        drop(writer);
        let mut report = Vec::new();
        said.read_to_end(&mut report).unwrap();
        (out, report)
    }

    /// Whether the report holds `text`, whatever its framing.
    fn says(report: &[u8], text: &str) -> bool {
        report.windows(text.len()).any(|w| w == text.as_bytes())
    }

    #[test]
    fn malformed_live_handoffs_refuse_before_the_probe_runs() {
        let proof = ral_core::require_confinement!();
        let sealed = parcel(&[], true);
        let (control, _) = invoke(&sealed, &[]);
        admitted(&proof, &control, "ok\n");
        let (unsealed, said) = invoke(&parcel(&[], false), &[]);
        denied(&proof, &control, &unsealed, "ok\n");
        assert_eq!(unsealed.status, 126, "{unsealed:?}");
        assert!(says(&said, "missing-seals"), "{said:?}");
        assert!(unsealed.stdout.is_empty(), "{unsealed:?}");

        let (extra, _) = invoke(&sealed, &["extra"]);
        denied(&proof, &control, &extra, "ok\n");
        assert_eq!(extra.status, 126, "{extra:?}");
        assert!(
            extra
                .stderr
                .contains("expected 2 (warrant and report), or 5 under a Linux envelope"),
            "{extra:?}"
        );
        assert!(extra.stdout.is_empty(), "{extra:?}");

        let (nested, _) = invoke(&parcel(&["--warrant", "98", "99"], true), &[]);
        denied(&proof, &control, &nested, "ok\n");
        assert_eq!(nested.status, 126, "{nested:?}");
        assert!(nested.stderr.contains("fd 99"), "{nested:?}");
        assert!(nested.stdout.is_empty(), "{nested:?}");
    }
}
