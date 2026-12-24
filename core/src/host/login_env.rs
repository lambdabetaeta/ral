//! The POSIX login helper's environment report, written and read here.

use super::site::Silent;
use crate::data::json::{from_datum_slice, to_datum_vec};
use crate::site::site;
use nix::sys::signal::{self, SigAction, SigHandler, Signal};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::mem::ManuallyDrop;
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::Command;

const REPORT_FD: RawFd = 3;

type Vars = Vec<(OsString, OsString)>;

pub(crate) fn serve_report() -> u8 {
    // SAFETY: REPORT_FD is borrowed; ManuallyDrop keeps it open.
    let mut report = ManuallyDrop::new(unsafe { File::from_raw_fd(REPORT_FD) });
    match report.write_all(&to_datum_vec(super::vars_os().collect::<Vars>())) {
        Ok(()) => 0,
        Err(e) => {
            crate::errln!("ral: cannot write the login environment report: {e}");
            crate::fact::OWN_FAILURE.get()
        }
    }
}

/// Collect the environment reported after `/bin/sh -l` reads the profiles.
///
/// # Errors
/// The helper failed, or did not leave a complete environment report.
pub fn collect() -> Result<Vars, String> {
    let mut report =
        tempfile::tempfile().map_err(|e| format!("cannot create the environment report: {e}"))?;
    // Canonical, so a `ral-sh` link cannot intercept the reporter.
    let exe = std::env::current_exe()
        .and_then(|exe| site!(Silent::ReporterPath, std::fs::canonicalize(exe)))
        .map_err(|e| format!("cannot locate the environment reporter: {e}"))?;
    let mut command = site!(Silent::LoginCommand, Command::new("/bin/sh"));
    command
        .args(["-l", "-c", r#"exec "$0" "$1""#])
        .arg(exe)
        .arg(crate::Role::EnvReport.flag());
    let report_fd = report.as_raw_fd();
    // SAFETY: the child calls only async-signal-safe descriptor/signal operations.
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(report_fd, REPORT_FD) == -1 {
                return Err(io::Error::last_os_error());
            }
            // dup2 leaves CLOEXEC intact when both descriptors are equal.
            if libc::fcntl(REPORT_FD, libc::F_SETFD, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            for signal in [Signal::SIGINT, Signal::SIGQUIT] {
                signal::signal(signal, SigHandler::SigDfl)?;
            }
            Ok(())
        });
    }
    let status = {
        let _interrupt = Ignored::new(Signal::SIGINT)?;
        let _quit = Ignored::new(Signal::SIGQUIT)?;
        let child = site!(Silent::LoginSpawn, &mut command => spawn())
            .map_err(|e| format!("/bin/sh could not be started: {e}"))?;
        crate::process::spawn_lock::wait(child)
            .map_err(|e| format!("cannot wait for /bin/sh: {e}"))?
    };
    if let Some(signal) = status.signal() {
        return Err(format!("/bin/sh was killed by signal {signal}"));
    }
    if !status.success() {
        return Err(format!(
            "/bin/sh exited with status {}",
            status.code().unwrap_or(1)
        ));
    }
    report
        .rewind()
        .map_err(|e| format!("cannot rewind the environment report: {e}"))?;
    let mut bytes = Vec::new();
    report
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read the environment report: {e}"))?;
    if bytes.is_empty() {
        return Err("/bin/sh finished without reporting an environment; does ~/.profile exec another program? Start it from the rc's startup: block instead".into());
    }
    from_datum_slice(&bytes)
        .ok()
        .filter(|vars: &Vars| vars.iter().all(|(name, _)| settable(name)))
        .ok_or_else(|| "the environment report was malformed".into())
}

/// Whether `set_var` takes `name`: a stray `=x=y` in an environment has none.
fn settable(name: &OsStr) -> bool {
    !name.is_empty() && !name.as_bytes().contains(&b'=')
}

struct Ignored(Signal, SigAction);

impl Ignored {
    fn new(signal: Signal) -> Result<Self, String> {
        let ignore = SigAction::new(
            SigHandler::SigIgn,
            signal::SaFlags::empty(),
            signal::SigSet::empty(),
        );
        // SAFETY: no handler is installed; the prior disposition is restored on drop.
        let previous = unsafe { signal::sigaction(signal, &ignore) }.map_err(|e| {
            format!("cannot ignore {signal} while reading the login environment: {e}")
        })?;
        Ok(Self(signal, previous))
    }
}

impl Drop for Ignored {
    fn drop(&mut self) {
        // SAFETY: restore the disposition saved for this signal.
        let _ = unsafe { signal::sigaction(self.0, &self.1) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn a_report_keeps_os_bytes_and_is_refused_unless_whole() {
        let env: Vars = vec![
            ("A".into(), OsString::from_vec(b"a=b\n\xff".to_vec())),
            ("B".into(), OsString::new()),
        ];
        let bytes = to_datum_vec(env.clone());
        assert_eq!(from_datum_slice(&bytes), Ok(env));
        for end in 0..bytes.len() {
            assert!(from_datum_slice::<Vars>(&bytes[..end]).is_err());
        }
        for (name, ok) in [("A", true), ("", false), ("=x", false)] {
            assert_eq!(settable(name.as_ref()), ok, "{name:?}");
        }
    }
}
