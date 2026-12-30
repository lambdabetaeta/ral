//! A child without the terminal, the end of whose stderr is kept.

use ral_core::sync::LockExt as _;
use std::io::{self, Read};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

/// How many bytes of its stderr are kept.
const ROOM: usize = 4096;

/// Captured child stderr. Dropping it does not stop the child.
pub(crate) struct StderrCapture {
    said: Arc<Mutex<Vec<u8>>>,
    /// Closed once nobody can say more.
    done: Mutex<mpsc::Receiver<()>>,
}

impl StderrCapture {
    /// Start `command` without a terminal, so that nothing in it can ask a question over a window.
    pub(crate) fn spawn(command: &mut Command) -> io::Result<(Child, Self)> {
        command.stderr(Stdio::piped());
        apart(command);
        let mut child = ral_core::process::spawn(command)?;
        let mut stderr = child.stderr.take().expect("stderr was piped");
        let said = Arc::new(Mutex::new(Vec::new()));
        let (open, done) = mpsc::channel();
        let kept = Arc::clone(&said);
        let draining = std::thread::Builder::new().spawn(move || {
            let _open: mpsc::Sender<()> = open;
            let mut buffer = [0; ROOM];
            loop {
                let n = match stderr.read(&mut buffer) {
                    Ok(n @ 1..) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    _ => break,
                };
                let mut kept = kept.lock_ignore_poison();
                kept.extend_from_slice(&buffer[..n]);
                let excess = kept.len().saturating_sub(ROOM);
                kept.drain(..excess);
            }
        });
        if let Err(refused) = draining {
            let _ = child.kill();
            let _ = ral_core::process::wait(child);
            return Err(refused);
        }
        let kept = Self {
            said,
            done: Mutex::new(done),
        };
        Ok((child, kept))
    }

    /// The end of what it said on stderr. A helper that it left behind may hold stderr open, so
    /// this waits for no more than a moment.
    pub(crate) fn last_words(&self) -> String {
        let _ = (self.done.lock_ignore_poison()).recv_timeout(Duration::from_secs(1));
        String::from_utf8_lossy(&self.said.lock_ignore_poison()).into_owned()
    }
}

/// The end of a stream from a child whose last `words` these are.
pub(crate) fn ended(words: &str) -> io::Result<usize> {
    if words.is_empty() {
        Ok(0)
    } else {
        Err(io::Error::other(words.to_owned()))
    }
}

/// In a session of its own, which has no terminal.
#[cfg(unix)]
fn apart(command: &mut Command) {
    use std::os::unix::process::CommandExt as _;
    // SAFETY: `setsid` alone runs between fork and exec, and is async-signal-safe.
    unsafe {
        command.pre_exec(|| Ok(rustix::process::setsid().map(drop)?));
    }
}

/// On a console of its own, which nobody sees.
#[cfg(windows)]
fn apart(command: &mut Command) {
    use std::os::windows::process::CommandExt as _;
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};

    command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    // A child inherits every inheritable handle, and would hold our own streams open.
    for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: only a flag of this process's handle is cleared; a bad one is refused.
        unsafe { SetHandleInformation(GetStdHandle(id), HANDLE_FLAG_INHERIT, 0) };
    }
}
