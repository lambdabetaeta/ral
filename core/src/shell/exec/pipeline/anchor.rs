//! The anchor keeps the pipeline's process group joinable between stage launches.

/// Wait for EOF on the release pipe. Report caught signals on stdout, leave
/// SIGPIPE at its default, and ignore terminal stop signals.
#[cfg(unix)]
pub(crate) fn serve() -> u8 {
    use crate::process::signal::{Disposition, catch, install};
    use std::io::Write;

    let piped = install(libc::SIGPIPE, Disposition::Default);
    let caught = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT]
        .into_iter()
        .try_for_each(|sig| catch(sig, report_signal));
    let ignored = [libc::SIGTSTP, libc::SIGTTIN, libc::SIGTTOU]
        .into_iter()
        .try_for_each(|sig| install(sig, Disposition::Ignore));
    if piped.and(caught).and(ignored).is_err() {
        return crate::fact::OWN_FAILURE.get();
    }
    // Terminal handover waits for this byte.
    let mut report = std::io::stdout().lock();
    if report
        .write_all(&[0])
        .and_then(|()| report.flush())
        .is_err()
    {
        return crate::fact::OWN_FAILURE.get();
    }
    drop(report);
    let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
    0
}

/// Async-signal-safe: one `write(2)` of the signal number to stdout.
#[cfg(unix)]
extern "C" fn report_signal(sig: libc::c_int) {
    let byte = [u8::try_from(sig).unwrap_or(0)];
    unsafe {
        libc::write(libc::STDOUT_FILENO, byte.as_ptr().cast(), 1);
    }
}

/// Wait for EOF on the release pipe, ignoring console events including Ctrl-Break.
#[cfg(windows)]
pub(crate) fn serve() -> u8 {
    extern "system" fn swallow(_: u32) -> windows_sys::core::BOOL {
        windows_sys::Win32::Foundation::TRUE
    }
    // SAFETY: `swallow` has `PHANDLER_ROUTINE`'s signature; `TRUE` adds it.
    unsafe {
        windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(swallow), 1);
    }
    let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
    0
}
