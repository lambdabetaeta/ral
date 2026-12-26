use super::ral_command;
use rustix::event::{PollFd, PollFlags, Timespec};
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

/// A pseudo-terminal: its nonblocking master and its slave.
fn open() -> std::io::Result<(File, File)> {
    let fd = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let master = unsafe { OwnedFd::from_raw_fd(fd) };
    rustix::pty::grantpt(&master)?;
    rustix::pty::unlockpt(&master)?;
    let slave = rustix::fs::open(
        rustix::pty::ptsname(&master, Vec::new())?,
        rustix::fs::OFlags::RDWR | rustix::fs::OFlags::NOCTTY | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )?;
    let flags = rustix::fs::fcntl_getfl(&master)?;
    rustix::fs::fcntl_setfl(&master, flags | rustix::fs::OFlags::NONBLOCK)?;
    Ok((master.into(), slave.into()))
}

/// A program leading a session of its own on a pseudo-terminal, killed on drop.
pub struct PtySession {
    pub child: Child,
    master: File,
    /// Held so that the terminal outlives the child; `None` once drained.
    slave: Option<File>,
    bytes: Vec<u8>,
}

impl PtySession {
    /// A minimal-surface REPL without an rc.
    pub fn spawn() -> Self {
        let mut cmd = ral_command();
        cmd.args(["-i", "--norc"])
            .env("RAL_INTERACTIVE_MODE", "minimal");
        Self::spawn_command(cmd)
    }

    pub fn spawn_command(mut cmd: Command) -> Self {
        let (master, slave) =
            open().unwrap_or_else(|e| panic!("no terminal; is a sandbox refusing /dev/ptmx? {e}"));
        let stdio = || slave.try_clone().unwrap();
        cmd.stdin(stdio()).stdout(stdio()).stderr(stdio());
        unsafe {
            cmd.pre_exec(|| {
                #[allow(clippy::cast_lossless, reason = "per-platform request type")]
                if libc::setsid() < 0
                    || libc::ioctl(libc::STDIN_FILENO, libc::TIOCSCTTY as _, 0) < 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Self {
            child: cmd.spawn().expect("spawn under a terminal"),
            master,
            slave: Some(slave),
            bytes: Vec::new(),
        }
    }

    pub fn send(&mut self, bytes: impl AsRef<[u8]>) {
        self.master.write_all(bytes.as_ref()).unwrap();
    }

    /// Type `bytes` as fast as they are taken, the terminal drained meanwhile.
    pub fn paste(&mut self, mut bytes: &[u8]) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !bytes.is_empty() {
            match self.master.write(bytes) {
                Ok(n) => bytes = &bytes[n..],
                Err(e) if e.kind() == ErrorKind::WouldBlock => self.tick(),
                Err(e) => panic!("typing: {e}"),
            }
            self.drain();
            assert!(Instant::now() < deadline, "nobody takes the paste");
        }
    }

    pub fn send_line(&mut self, line: &str) {
        self.send(format!("{line}\r"));
    }

    /// The terminal's device name.
    pub fn name(&self) -> String {
        let name = rustix::pty::ptsname(&self.master, Vec::new()).expect("the terminal's name");
        name.into_string().unwrap()
    }

    pub fn pid(&self) -> i32 {
        self.child.id().cast_signed()
    }

    /// Close the terminal, as a closed window does.
    pub fn hang_up(&mut self) {
        self.master = File::open("/dev/null").expect("open /dev/null");
        self.slave = None;
    }

    pub fn signal(&self, signal: i32) {
        assert_eq!(unsafe { libc::kill(self.pid(), signal) }, 0);
    }

    /// Read what is there; whether the terminal is at its end.
    fn drain(&mut self) -> bool {
        let mut chunk = [0u8; 4096];
        // A continuously writing child must not starve the caller's deadline.
        for _ in 0..64 {
            match self.master.read(&mut chunk) {
                Ok(0) => return true,
                Ok(n) => self.bytes.extend_from_slice(&chunk[..n]),
                Err(e) => return e.kind() != ErrorKind::WouldBlock,
            }
        }
        false
    }

    /// Wait for output, but at most the tick at which anything else is looked at.
    fn tick(&self) {
        let tick = Timespec {
            tv_sec: 0,
            tv_nsec: 5_000_000,
        };
        let _ = rustix::event::poll(&mut [PollFd::new(&self.master, PollFlags::IN)], Some(&tick));
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }

    /// Whether `ready` came to hold before the child exited and `timeout` ran
    /// out, the terminal drained throughout.
    pub fn poll_until(&mut self, timeout: Duration, mut ready: impl FnMut(&Self) -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            let ended = matches!(self.child.try_wait(), Ok(Some(_)));
            self.drain();
            if ready(self) {
                return true;
            }
            if ended || Instant::now() > deadline {
                return false;
            }
            self.tick();
        }
    }

    /// [`Self::poll_until`], over the output so far.
    pub fn wait_until(&mut self, timeout: Duration, done: impl Fn(&str) -> bool) -> bool {
        self.poll_until(timeout, |s| done(&s.text()))
    }

    pub fn termios(&self) -> rustix::termios::Termios {
        rustix::termios::tcgetattr(&self.master).expect("read the terminal's modes")
    }

    /// The terminal's foreground group, which its master may ask for.
    pub fn foreground_pgid(&self) -> Option<i32> {
        rustix::termios::tcgetpgrp(&self.master)
            .ok()
            .map(|pgid| pgid.as_raw_nonzero().get())
    }

    /// Wait until the shell lends the terminal to a job, the one sign that the
    /// job is up: the echoed line is the terminal's doing, not the shell's.
    pub fn wait_for_lent_terminal(&mut self, timeout: Duration) {
        // `setsid` made the shell's group its pid.
        let shell = self.pid();
        let lent = self.poll_until(timeout, |s| {
            s.foreground_pgid().is_some_and(|pgid| pgid != shell)
        });
        assert!(lent, "the terminal was never lent: {}", self.text());
    }

    /// Wait until ral carries the keys to a confined command's own terminal: a
    /// command without modes of its own leaves this one cooked otherwise.
    pub fn wait_for_carried_keys(&mut self, timeout: Duration) {
        let carried = self.poll_until(timeout, |s| {
            let modes = s.termios().local_modes;
            !modes.contains(rustix::termios::LocalModes::ICANON)
        });
        assert!(carried, "no private terminal was lent: {}", self.text());
    }

    /// Wait until what was typed is no longer the terminal's.
    pub fn wait_for_taken_keys(&mut self, timeout: Duration) {
        let taken = self.poll_until(timeout, |s| {
            let slave = s.slave.as_ref().expect("a terminal not hung up");
            rustix::io::ioctl_fionread(slave).unwrap() == 0
        });
        assert!(taken, "nobody took the keys: {}", self.text());
    }

    pub fn resize(&self, rows: u16, columns: u16) {
        let mut size = rustix::termios::tcgetwinsize(&self.master).unwrap();
        (size.ws_row, size.ws_col) = (rows, columns);
        rustix::termios::tcsetwinsize(&self.master, size).unwrap();
    }

    /// The child's exit, the terminal drained meanwhile: on macOS, undrained
    /// output can hold even a killed child.
    #[track_caller]
    pub fn wait_for_exit(&mut self, timeout: Duration) -> ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            let status = self.child.try_wait().unwrap();
            self.drain();
            if let Some(status) = status {
                return status;
            }
            assert!(Instant::now() < deadline, "no exit: {}", self.text());
            self.tick();
        }
    }

    /// Kill the child and return everything the terminal showed.
    pub fn finish(mut self) -> String {
        let _ = self.child.kill();
        self.wait_for_exit(Duration::from_secs(5));
        self.slave = None;
        // A surviving job may hold the terminal open.
        let deadline = Instant::now() + Duration::from_millis(200);
        while !self.drain() && Instant::now() < deadline {
            self.tick();
        }
        self.text()
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let deadline = Instant::now() + Duration::from_secs(5);
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
            self.drain();
            self.tick();
        }
    }
}
