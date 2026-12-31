//! An exarchate in a process of its own: this binary again with `--serve`, whose
//! stdin and stdout are its first window.

use super::{Ends, Opening, Window, WindowEvent};
use crate::app::STDOUT_LOG;
use crate::boot;
use crate::child_stderr::{StderrCapture, ended};
use crate::failure::one_line;
use crate::place::carry;
use crate::provider::credential::CredentialStore;
use crate::record::AgentId;
use crate::redirect::Standard;
use crate::site::{Silent, site};
use ral_core::own::OwnDir;
use ral_core::path::open_discard;
use ral_core::process::{CancelCause, Scope, ScopeNode, until_a_signal};
use ral_core::sync::LockExt as _;
use ral_core::syntax::printable;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, PipeReader, Read, Write as _};
use std::process::{ChildStdout, Command, Stdio};
use std::sync::Mutex;

/// The child's stdout.
struct ChildOutput {
    stdout: ChildStdout,
    /// Until the first byte: only a child that ends before it has said why on stderr.
    kept: Option<StderrCapture>,
}

impl Read for ChildOutput {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match (self.stdout.read(buffer)?, self.kept.take()) {
            (0, Some(kept)) => ended(kept.last_words().trim_end()),
            (read, _) => Ok(read),
        }
    }
}

/// Start an exarchate with `flags` and return its first window's stream.
pub(crate) fn start(flags: &[OsString], store: &CredentialStore) -> io::Result<Ends> {
    // After an update `current_exe` names a file that is gone.
    let pinned = ral_core::authority::sandbox::pinned_arg0();
    let exe = pinned.map_or_else(std::env::current_exe, |pinned| Ok(pinned.to_owned()))?;
    let mut command = site!(Silent::Start, Command::new(exe));
    command
        .arg(crate::SERVE)
        .args(flags)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    store.hand_on(&mut command);
    #[cfg(unix)]
    keep_to_ourselves()?;
    let (mut child, kept) = StderrCapture::spawn(&mut command)?;
    let stdout = child.stdout.take().expect("stdout was piped");
    let stdin = child.stdin.take().expect("stdin was piped");
    // So that none stays a zombie in a window that lives long.
    std::thread::Builder::new().spawn(move || {
        let mut child = child;
        let child = &mut child;
        let _ = site!(Silent::Start, child => wait());
    })?;
    let kept = Some(kept);
    Ok((Box::new(ChildOutput { stdout, kept }), Box::new(stdin)))
}

/// The served one lives on, and is to hold nothing that this process's caller left open: every
/// descriptor past stderr closes at exec.
#[cfg(unix)]
fn keep_to_ourselves() -> io::Result<()> {
    // Not every Linux has `/dev/fd`, and macOS has no `/proc`.
    let open = if cfg!(target_os = "linux") {
        "/proc/self/fd"
    } else {
        "/dev/fd"
    };
    for entry in site!(Silent::Start, std::fs::read_dir(open))? {
        let name = entry?.file_name();
        if let Some(fd @ 3..) = ral_core::path::utf8(name.as_ref())
            .ok()
            .and_then(|name| name.parse::<i32>().ok())
        {
            // The one failure is a number that has closed meanwhile.
            // SAFETY: only a flag of the number is set; no memory is touched.
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        }
    }
    Ok(())
}

/// Begin an exarchate by `flags` in a process of its own, whose failure to begin comes with
/// [`Opening::poll`]; for the rest as [`Opening::on`].
///
/// # Errors
/// This program cannot be started again.
pub fn begin(
    flags: &[OsString],
    store: &Mutex<CredentialStore>,
    notify: impl Fn() + Send + 'static,
) -> io::Result<Opening> {
    let ends = start(flags, &store.lock_ignore_poison())?;
    Opening::on(ends, None, notify)
}

/// The first window on an exarchate started by `flags`. `stop` ends the wait for its greeting.
pub(crate) fn opened(
    flags: &[OsString],
    store: &CredentialStore,
    stop: &Scope,
) -> Result<Window, String> {
    let _slow = boot::unless_soon("still waiting for the exarchate to begin".into());
    let ends = start(flags, store).map_err(|why| format!("could not begin an exarchate: {why}"))?;
    boot::unless_stopped(stop, move || Window::on(ends, None))
        .map_err(|why| format!("could not wait for the exarchate: {why}"))?
        .ok_or("stopped: the exarchate did not begin")?
        .map_err(|why| format!("the exarchate did not begin:\n{why}"))
}

/// `exarch --detach`: start an exarchate, say `words` to it, and end once they are in its log.
pub(crate) fn detach(
    flags: &[OsString],
    store: &CredentialStore,
    words: Option<String>,
) -> Result<(), String> {
    let mut window = opened(flags, store, &until_a_signal())?;
    if let Some(why) = &window.run_info().alone {
        return Err(format!(
            "no window could ever come to a detached exarchate: {why}"
        ));
    }
    for why in &window.run_info().told {
        ral_core::errln!("{}", printable(why));
    }
    if let Some(words) = words {
        first_words(&mut window, words)?;
    }
    let run_info = window.run_info();
    let (folder, run) = (named(&run_info.folder), named(&run_info.run));
    writeln!(io::stdout(), "{folder} {run}").map_err(|why| {
        format!("the exarchate {run} lives, but could not be named on stdout: {why}")
    })?;
    warn_of_logout();
    Ok(())
}

/// Say so where logging out would end an exarchate that has been left.
pub(crate) fn warn_of_logout() {
    #[cfg(target_os = "linux")]
    if logout_ends_processes() {
        ral_core::errln!(
            "warning: this machine ends a user's processes when they log out (KillUserProcesses=yes \
             in logind.conf), and this exarchate with them. One that lives on is begun by `loginctl \
             enable-linger` and `systemd-run --user --scope exarch --detach`"
        );
    }
}

/// The last name in `path`, as it is shown.
pub(crate) fn named(path: &str) -> String {
    one_line(ral_core::path::basename(path))
}

/// Say `words` to the first open agent, and wait until they are in the log. Where they are refused,
/// the exarchate is ended, since nothing would come of it.
fn first_words(window: &mut Window, words: String) -> Result<(), String> {
    let name = named(&window.run_info().run);
    // Of one resumed, the first that is still open: an agent comes after those above it.
    let first = window.run_info().resumed.keys().next().copied();
    let agent = first.unwrap_or(AgentId::new(0));
    let (mut refused, mut fault) = (None, None);
    window.post(agent, words);
    loop {
        match window.wait() {
            WindowEvent::Declined { why, .. } => {
                window.quit();
                refused = Some(why);
            }
            WindowEvent::Fault(_, why) => fault = Some(why),
            WindowEvent::Trouble(why) if !window.run_info().told.contains(&why) => {
                ral_core::errln!("{}", printable(&why));
            }
            WindowEvent::Certified if refused.is_none() && window.unsettled().is_empty() => {
                return Ok(());
            }
            WindowEvent::Ended => {
                let unsure = fault.is_some() || !window.moving(agent);
                return Err(match refused {
                    None if unsure => format!(
                        "the exarchate {name} has ended, and your message may or may not be in its log{}",
                        fault.map_or_default(|why| format!(": {why}"))
                    ),
                    refused => format!(
                        "the exarchate {name} did not take your message and has ended: {}",
                        refused.unwrap_or_else(|| "it was ended meanwhile".into())
                    ),
                });
            }
            WindowEvent::Lost(why) => {
                return Err(format!(
                    "{why}\n`exarch list` says whether the exarchate {name} lives"
                ));
            }
            _ => {}
        }
    }
}

/// Take the pipe ends from stdin and stdout and redirect both to the null device.
/// Closing the window's end cancels `stop`. Do not read or write the descriptors concurrently.
pub(crate) fn aside(stop: ScopeNode) -> io::Result<(PipeReader, File)> {
    let taken = |stream: Standard| {
        let original = stream.point(open_discard)?;
        original.ok_or_else(|| io::Error::other("there is no standard stream to speak on"))
    };
    let (from, to) = (taken(Standard::In)?, taken(Standard::Out)?);
    let (heard, carried) = io::pipe()?;
    std::thread::Builder::new().spawn(move || {
        carry(from, carried);
        stop.cancel(CancelCause::Cancelled);
    })?;
    Ok((heard, to))
}

/// Send fd 1 to the log in `run`, for what a guest's console says.
pub(crate) fn console(run: &OwnDir) -> io::Result<()> {
    let log = || run.append(STDOUT_LOG).map_err(io::Error::from);
    Standard::Out.point(log).map(drop)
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

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;
    use crate::record::Cursor;
    use crate::window::messages::{Greeting, RunInfo, SHAPE, ToWindow, send};
    use ral_core::path::XdgKind;
    use ral_core::test_helper::eventually;
    use ral_core::test_helper::subprocess::exact_name;
    use std::collections::BTreeMap;
    use std::io::Write;
    use std::time::Duration;

    #[cfg(unix)]
    #[test]
    fn early_words_on_stderr_count_only_where_no_byte_came() {
        let heard = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]).stdout(Stdio::piped());
            let (mut child, kept) = StderrCapture::spawn(&mut command).unwrap();
            let stdout = child.stdout.take().unwrap();
            let kept = Some(kept);
            let heard = io::read_to_string(ChildOutput { stdout, kept });
            child.wait().unwrap();
            heard.map_err(|why| why.to_string())
        };
        assert_eq!(heard("echo why >&2; echo line"), Ok("line\n".into()));
        assert_eq!(heard("echo why >&2"), Err("why".into()));
    }

    #[test]
    fn a_stream_that_ends_ungreeted_says_where_to_look() {
        let ends: Ends = (Box::new(io::empty()), Box::new(io::sink()));
        let why = Window::on(ends, None).map(drop).unwrap_err();
        assert!(why.to_string().contains("exarch list"), "{why}");
    }

    #[test]
    fn an_exarchate_that_does_not_take_the_first_words_is_ended() {
        let (from_window, out) = io::pipe().unwrap();
        let (input, mut to_window) = io::pipe().unwrap();
        let greeting = Greeting {
            shape: SHAPE,
            now: 1,
            run_info: RunInfo::for_test(BTreeMap::new()),
            session: None,
            written: Cursor::start(),
            certified: 0,
            open: std::collections::BTreeSet::new(),
            troubles: 0,
            agreed: false,
        };
        let declined = ToWindow::Declined {
            action: 1,
            why: "it is closed".into(),
        };
        for word in [ToWindow::Greeting(greeting), declined, ToWindow::Ended {}] {
            send(&mut to_window, &word).unwrap();
        }
        let ends: Ends = (Box::new(input), Box::new(out));
        let mut window = Window::on(ends, None).unwrap();
        let why = first_words(&mut window, "hi".into()).unwrap_err();
        for said in ["a-run", "it is closed", "has ended"] {
            assert!(why.contains(said), "{why}");
        }
        drop(window);
        let said = io::read_to_string(from_window).unwrap();
        assert!(said.lines().last().unwrap().contains("quit"), "{said}");
    }

    /// The child writes this before redirecting its streams.
    const MARK: &[u8] = b"<aside>";

    /// Simulate the two ways a guest writes to stdout.
    fn console_writes() {
        let mut out = io::stdout();
        out.write_all(b"booted\n").unwrap();
        out.flush().unwrap();
        #[cfg(unix)]
        rustix::io::write(rustix::stdio::stdout(), b"raw\n").unwrap();
    }

    #[test]
    fn a_console_that_talks_is_no_part_of_the_stream() {
        const STATE: &str = "XDG_STATE_HOME";
        const CHILD: &str = "EXARCH_ASIDE_TEST";
        if std::env::var_os(CHILD).is_some() {
            let run = crate::app::EXARCH.own(XdgKind::State).unwrap();
            let mut out = io::stdout();
            out.write_all(MARK).unwrap();
            out.flush().unwrap();
            let stop = ral_core::process::SessionScope::default().child();
            let (mut heard, mut to) = aside(stop.clone()).unwrap();
            console_writes();
            console(&run).unwrap();
            console_writes();
            let mut from_window = String::new();
            heard.read_to_string(&mut from_window).unwrap();
            eventually(Duration::from_secs(10), || {
                stop.is_cancelled().then_some(())
            })
            .unwrap();
            write!(to, "heard {from_window}").unwrap();
            return;
        }
        let state = tempfile::tempdir().unwrap();
        let test = exact_name(
            module_path!(),
            "a_console_that_talks_is_no_part_of_the_stream",
        );
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test])
            .env(CHILD, "1")
            .env(STATE, state.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut window = child.stdin.take().unwrap();
        window.write_all(b"from the window").unwrap();
        drop(window);
        let done = child.wait_with_output().unwrap();
        assert!(done.status.success(), "{done:?}");
        let at = done.stdout.windows(MARK.len()).position(|at| at == MARK);
        let stream = &done.stdout[at.expect("the mark") + MARK.len()..];
        assert_eq!(String::from_utf8_lossy(stream), "heard from the window");
        let talk = std::fs::read_to_string(state.path().join("exarch/stdout.log")).unwrap();
        assert_eq!(talk.matches("booted").count(), 1, "{talk}");
        #[cfg(unix)]
        assert_eq!(talk.matches("raw").count(), 1, "{talk}");
    }
}
