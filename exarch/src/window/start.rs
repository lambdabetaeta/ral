//! `exarch start`: this binary again, as a run in a session of its own that outlives the command.

use crate::site::{Silent, site};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

/// Start `exarch serve` with this command's own flags and its environment untouched, and print the
/// one line it says once its windows can come. Why it does not start it says on stderr itself.
pub(crate) fn start() -> Result<(), String> {
    let unstarted = |why: io::Error| format!("could not start a run: {why}");
    let exe = std::env::current_exe().map_err(unstarted)?;
    let mut command = site!(Silent::Start, Command::new(exe));
    command
        .arg("serve")
        // The first is the binary, and the second `start`: clap lets no flag stand before it.
        .args(std::env::args_os().skip(2))
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    // SAFETY: `setsid` alone runs between fork and exec, and is async-signal-safe.
    unsafe {
        command.pre_exec(|| Ok(rustix::process::setsid().map(drop)?));
    }
    let mut run = ral_core::process::spawn(&mut command).map_err(unstarted)?;
    let mut line = String::new();
    let ready = run.stdout.take().expect("stdout was piped");
    let _ = BufReader::new(ready)
        .read_line(&mut line)
        .map_err(unstarted)?;
    if !line.ends_with('\n') {
        return Err("the run did not start".into());
    }
    ral_core::outln!("{}", line.trim_end());
    #[cfg(target_os = "linux")]
    if logout_ends_processes() {
        ral_core::errln!(
            "warning: this machine ends a user's processes when he logs out (KillUserProcesses=yes \
             in logind.conf), and this run with them. One that lives on is begun by `loginctl \
             enable-linger` and `systemd-run --user --scope exarch start`"
        );
    }
    Ok(())
}

/// Say on stdout that windows can come, and let go of it: whoever waits is `start`.
pub(crate) fn ready(line: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{line}")?;
    out.flush()?;
    Ok(rustix::stdio::dup2_stdout(rustix::stdio::stderr())?)
}

/// logind's `KillUserProcesses`; where nobody says, not.
#[cfg(target_os = "linux")]
fn logout_ends_processes() -> bool {
    let mut ask = site!(Silent::Logind, Command::new("busctl"));
    ask.args([
        "get-property",
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
        "KillUserProcesses",
    ]);
    ral_core::process::output(&mut ask).is_ok_and(|said| said.stdout.starts_with(b"b true"))
}
