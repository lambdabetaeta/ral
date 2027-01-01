//! The POSIX login helper's environment report, written and read here.

use super::site::Silent;
use crate::data::json::{from_datum_slice, to_datum_vec};
use crate::process::{Disposition, install};
use crate::site::site;
use nix::sys::signal::{self, SigHandler, Signal};
use std::collections::HashMap;
use std::ffi::OsString;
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

/// What the profiles that `/bin/sh -l` reads change in this process's
/// environment: a variable's new value, or `None` for one they unset.
///
/// SIGINT and SIGQUIT are ignored from here until `hear_signals` takes them, so
/// that an impatient second Ctrl-C does not end the login.
///
/// # Errors
/// The helper failed, or did not leave a complete environment report.
pub fn changes() -> Result<Vec<(OsString, Option<OsString>)>, String> {
    for signal in [libc::SIGINT, libc::SIGQUIT] {
        install(signal, Disposition::Ignore).map_err(|e| {
            format!("cannot ignore signal {signal} while reading the login environment: {e}")
        })?;
    }
    Ok(diff(super::vars_os().collect(), collect()?))
}

/// Passes over the helper shell's own bookkeeping, and names that std refuses to
/// set. `sh` may drop a variable whose name is no identifier, so the absence of
/// such a one says nothing.
fn diff(before: Vars, after: Vars) -> Vec<(OsString, Option<OsString>)> {
    let identifier = |name: &OsString| {
        let name = name.as_bytes();
        name.first().is_some_and(|first| !first.is_ascii_digit())
            && (name.iter()).all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
    };
    let mut before: HashMap<_, _> = before.into_iter().collect();
    let mut changes: Vec<_> = after
        .into_iter()
        .filter(|(name, value)| before.remove(name).as_ref() != Some(value))
        .filter(|(name, _)| !name.is_empty() && !name.as_bytes().contains(&b'='))
        .map(|(name, value)| (name, Some(value)))
        .collect();
    let unset = before.into_keys().filter(identifier);
    changes.extend(unset.map(|name| (name, None)));
    changes.retain(|(name, _)| {
        !["SHLVL", "PWD", "OLDPWD", "_"]
            .iter()
            .any(|own| name == *own)
    });
    changes
}

/// The environment reported after `/bin/sh -l` reads the profiles.
fn collect() -> Result<Vars, String> {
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
    let child = site!(Silent::LoginSpawn, &mut command => spawn())
        .map_err(|e| format!("/bin/sh could not be started: {e}"))?;
    let status = crate::process::spawn_lock::wait(child)
        .map_err(|e| format!("cannot wait for /bin/sh: {e}"))?;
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
    from_datum_slice(&bytes).map_err(|_| "the environment report was malformed".into())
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
    }

    #[test]
    fn a_diff_is_what_std_can_set_and_the_profiles_changed() {
        let vars = |pairs: &[(&str, &str)]| -> Vars {
            (pairs.iter().map(|(n, v)| (n.into(), v.into()))).collect()
        };
        let before = [
            ("KEPT", "1"),
            ("NEW", "1"),
            ("GONE", "1"),
            ("a.b", "1"),
            ("=x", "y"),
            ("PWD", "/"),
        ];
        let after = [
            ("KEPT", "1"),
            ("NEW", "2"),
            ("ADDED", "3"),
            ("f%%", "()"),
            ("=z", "y"),
            ("_", "sh"),
        ];
        let set = |name: &str, value: &str| (name.into(), Some(value.into()));
        assert_eq!(
            diff(vars(&before), vars(&after)),
            [
                set("NEW", "2"),
                set("ADDED", "3"),
                set("f%%", "()"),
                ("GONE".into(), None)
            ]
        );
    }
}
