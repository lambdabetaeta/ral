//! A child in a session of its own, the end of whose stderr is kept.

use ral_core::sync::LockExt as _;
use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

/// How many bytes of its stderr are kept.
const ROOM: usize = 4096;

/// What the child has said on stderr. Dropping it ends nothing.
pub(crate) struct Kept {
    said: Arc<Mutex<Vec<u8>>>,
    /// Closed once nobody can say more.
    done: Mutex<mpsc::Receiver<()>>,
}

impl Kept {
    /// Start `command` without a terminal, so that nothing in it can ask a question over a window.
    pub(crate) fn spawn(command: &mut Command) -> io::Result<(Child, Self)> {
        command.stderr(Stdio::piped());
        // SAFETY: `setsid` alone runs between fork and exec, and is async-signal-safe.
        unsafe {
            command.pre_exec(|| Ok(rustix::process::setsid().map(drop)?));
        }
        let mut child = ral_core::process::spawn(command)?;
        let mut stderr = child.stderr.take().expect("stderr was piped");
        let said = Arc::new(Mutex::new(Vec::new()));
        let (open, done) = mpsc::channel();
        let kept = Arc::clone(&said);
        std::thread::spawn(move || {
            let _open: mpsc::Sender<()> = open;
            let mut buffer = [0; ROOM];
            while let Ok(n @ 1..) = stderr.read(&mut buffer) {
                let mut kept = kept.lock_ignore_poison();
                kept.extend_from_slice(&buffer[..n]);
                let excess = kept.len().saturating_sub(ROOM);
                kept.drain(..excess);
            }
        });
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
