//! A private terminal for a confined command, whose bytes ral carries.

use std::fs::OpenOptions;
use std::io::{self, Write as _};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nix::sys::signal::SigSet;
use rustix::event::{
    FdSetElement, FdSetIter, Timespec, fd_set_insert, fd_set_num_elements, select,
};
use rustix::fs::OFlags;
use rustix::io::Errno;
use rustix::termios::{LocalModes, OptionalActions, OutputModes, Termios};

use crate::io::terminal::{ControllingTerminal, UNENDED, leave_line_mode};
use crate::process::{POLL_SLICE, Scope, TEARDOWN_GRACE};
use crate::site::{Silent, site};
use crate::sync::LockExt as _;

const CHUNK: usize = 16 << 10;
/// What is shown of a terminal once its command has ended: more than it can hold.
const LAST: usize = 128 << 10;
/// Return, newline, and Ctrl-C, Ctrl-D, Ctrl-Z and Ctrl-\.
const LINE_ENDED: [u8; 6] = [b'\r', b'\n', 0x03, 0x04, 0x1a, 0x1c];
/// Followed on the person's terminal, where others write lines too.
const LINE_ENDS: OutputModes = OutputModes::OPOST.union(OutputModes::ONLCR);

/// The thread that carries the bytes. Dropped, it shows the command's last ones.
#[derive(Debug)]
pub(super) struct Relay {
    /// Held so that the command may close its last one and open `/dev/tty`.
    pub(super) slave: OwnedFd,
    /// A byte lets the keys through; the close ends the thread.
    control: Option<os_pipe::PipeWriter>,
    thread: Option<JoinHandle<()>>,
}

impl Relay {
    /// A new terminal for a command to hold, with `modes`. Under a stop of `scope` its last
    /// output is waited for no longer than the grace. Its output is
    /// taken from now on: XNU holds up a session leader's end while it waits.
    pub(super) fn open(modes: Termios, scope: Scope) -> io::Result<Self> {
        let person = ControllingTerminal::open()?;
        nonblocking(&person.input)?;
        let (master, slave) = pair()?;
        rustix::termios::tcsetattr(&slave, OptionalActions::Now, &modes)?;
        let (heard, control) = crate::process::cloexec_pipe()?;
        // On XNU a call on the slave waits for its revoke, and that for this thread to take
        // a leftover's output; there the master too counts what is unread.
        let unread_end = if cfg!(target_os = "macos") {
            &master
        } else {
            &slave
        }
        .try_clone()?;
        let mut carrier = Carrier {
            person,
            master,
            home: modes,
            scope,
            raw: None,
        };
        carrier.follow(false);
        let thread = std::thread::Builder::new()
            .name("ral private terminal".into())
            .spawn(move || carrier.run(&heard, &unread_end))?;
        Ok(Self {
            slave,
            control: Some(control),
            thread: Some(thread),
        })
    }

    /// Until this nothing is shown, and a key at the person's terminal is ral's.
    pub(super) fn carry_keys(&self) {
        if let Some(mut control) = self.control.as_ref() {
            let _ = control.write_all(&[1]);
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        drop(self.control.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Carrier {
    /// A description of its own, so that `O_NONBLOCK` binds nobody else.
    person: ControllingTerminal,
    master: OwnedFd,
    home: Termios,
    /// That of the command's loan.
    scope: Scope,
    /// The line ends set with raw mode, while ral is in front.
    raw: Option<OutputModes>,
}

impl Carrier {
    /// Neither queue waits for the other: a command may write without reading.
    fn run(mut self, control: &os_pipe::PipeReader, unread_end: &OwnedFd) {
        // Out of the foreground a read is refused, and stops nobody.
        let _ = SigSet::all().thread_block();
        let line = UNENDED.lock_ignore_poison().replace(String::new());
        // An earlier command left keys unread, and nobody has been told.
        let owed = line.is_none();
        let mut line = line.map(String::into_bytes);
        let mut keys = line.clone().unwrap_or_default();
        // Line ends that ended nothing more, before the line begun.
        let mut bare = 0;
        // What the command has not read, by the last look and what went in since.
        let mut unread = 0;
        let mut shown = Vec::new();
        let look = || -> rustix::io::Result<u64> {
            // Linux may still have the last keys on their way: a poll that finds none waits.
            let _ = ready([(unread_end.as_fd(), READ, true)], Duration::ZERO);
            let unread = rustix::io::ioctl_fionread(unread_end)?;
            // XNU counts none at a revoked terminal, which has no foreground.
            if cfg!(target_os = "macos") && unread == 0 {
                rustix::termios::tcgetpgrp(unread_end)?;
            }
            Ok(unread)
        };
        let mut raw = false;
        let (mut keyed, mut end, mut left) = (false, None::<Instant>, LAST);
        loop {
            let front = keyed && self.person.in_foreground();
            let cooked = self.raw.is_none();
            self.follow(front);
            // Whoever answers what is shown must be heard by the command.
            let shows = keyed || end.is_some();
            let asked = shown.is_empty() || !shows && shown.len() < LAST;
            let (person, master) = (self.person.input.as_fd(), self.master.as_fd());
            let Some([heard, output, typed, show, press]) = ready(
                [
                    (control.as_fd(), READ, end.is_none()),
                    (master, READ, asked),
                    (person, READ, front && keys.is_empty()),
                    (person, WRITE, shows && !shown.is_empty()),
                    (master, WRITE, keyed && !keys.is_empty()),
                ],
                if end.is_some() && asked {
                    Duration::ZERO
                } else {
                    POLL_SLICE
                },
            ) else {
                break;
            };
            // Before the output is taken: XNU revokes the terminal after its last.
            unread = look().unwrap_or(unread);
            if show {
                let poured = pour(&mut shown, person);
                left = left.saturating_sub(if end.is_some() { poured } else { 0 });
            }
            if press {
                unread += pour(&mut keys, master) as u64;
            }
            // A key after the end is the next reader's. At a hang-up there is nothing
            // to wait for: do not spin.
            if typed && !heard && !fill(&mut keys, person)
                || output && !fill(&mut shown, master) && end.is_none()
            {
                std::thread::sleep(POLL_SLICE);
            }
            // So Linux keeps a Ctrl-D that was typed in line mode.
            if cfg!(target_os = "linux") && typed && cooked {
                let ends = keys.iter_mut().filter(|key| **key == 0);
                ends.for_each(|key| *key = 0x04);
            }
            // A supervisor's last, sent for the look above.
            if shown == b"\0" {
                shown.clear();
            }
            if typed {
                let modes = rustix::termios::tcgetattr(&self.master)
                    .map_or(LocalModes::empty(), |modes| modes.local_modes);
                // In raw mode the command has the last key already, if none is left.
                if raw && unread == 0 {
                    (line, bare) = (Some(Vec::new()), 0);
                }
                for keys in keys.split_inclusive(|key| LINE_ENDED.contains(key)) {
                    if let Some((last, more)) = keys.split_last()
                        && LINE_ENDED.contains(last)
                    {
                        let alone = more.is_empty() && line.as_deref() == Some(&[]);
                        bare = if alone { bare + 1 } else { 0 };
                        line = Some(Vec::new());
                    } else {
                        line = line
                            .filter(|_| modes.contains(LocalModes::ECHO))
                            .map(|line| [&line, keys].concat());
                        raw = !modes.contains(LocalModes::ICANON);
                    }
                }
            }
            let ended = asked && shown.is_empty() || left == 0;
            // A terminal that takes nothing is waited for, as by ral's own writes.
            if end.is_some_and(|end| ended || self.scope.is_cancelled() && Instant::now() >= end) {
                break;
            }
            if heard {
                keyed = matches!(rustix::io::read(control, &mut [0]), Ok(1));
                end = (!keyed).then(|| Instant::now() + TEARDOWN_GRACE);
            }
        }
        let _ = leave_line_mode(unread_end);
        unread = look().unwrap_or(unread) + keys.len() as u64;
        let begun = line.as_ref().map_or(0, Vec::len) as u64;
        // Whole at the prompt only if the command read none of it, and all before it.
        *UNENDED.lock_ignore_poison() = match unread {
            _ if owed => None,
            0 => Some(String::new()),
            _ => line
                .filter(|_| (begun..=begun + bare).contains(&unread))
                .and_then(|line| String::from_utf8(line).ok())
                .filter(|line| !line.contains(char::is_control)),
        };
    }

    /// Bring over the size, and raw mode each time ral comes to the front: a shell
    /// may have had the terminal since.
    fn follow(&mut self, front: bool) {
        // Either system signals a change alone.
        if let Ok(size) = rustix::termios::tcgetwinsize(&self.person.input) {
            let _ = rustix::termios::tcsetwinsize(&self.master, size);
        }
        let raw = front.then(|| {
            rustix::termios::tcgetattr(&self.master)
                .map_or(LINE_ENDS, |modes| modes.output_modes & LINE_ENDS)
        });
        if let Some(line_ends) = raw
            && raw != self.raw
        {
            let mut modes = self.home.clone();
            modes.make_raw();
            modes.output_modes = self.home.output_modes.difference(LINE_ENDS) | line_ends;
            let _ = rustix::termios::tcsetattr(&self.person.input, OptionalActions::Now, &modes);
        }
        self.raw = raw;
    }
}

/// A pseudo-terminal: its nonblocking master and its slave.
fn pair() -> io::Result<(OwnedFd, OwnedFd)> {
    let open = |name: &std::ffi::OsStr| -> io::Result<OwnedFd> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).custom_flags(libc::O_NOCTTY);
        Ok(site!(Silent::PrivateTerminal, options => open(name))?.into())
    };
    let master = open("/dev/ptmx".as_ref())?;
    rustix::pty::grantpt(&master)?;
    rustix::pty::unlockpt(&master)?;
    let name = rustix::pty::ptsname(&master, Vec::new())?;
    let slave = open(std::ffi::OsStr::from_bytes(name.as_bytes()))?;
    nonblocking(&master)?;
    Ok((master, slave))
}

fn nonblocking(fd: impl AsFd) -> io::Result<()> {
    let flags = rustix::fs::fcntl_getfl(&fd)?;
    Ok(rustix::fs::fcntl_setfl(&fd, flags | OFlags::NONBLOCK)?)
}

const READ: usize = 0;
const WRITE: usize = 1;

/// Which of those wanted can be read or written; `None` if the system cannot say.
/// macOS polls no `/dev/tty`.
fn ready<const N: usize>(
    ends: [(BorrowedFd<'_>, usize, bool); N],
    patience: Duration,
) -> Option<[bool; N]> {
    let ends = ends.map(|(fd, way, wanted)| (fd.as_raw_fd(), way, wanted));
    let bound = 1 + ends.iter().map(|end| end.0).max().unwrap_or(0);
    let mut sets =
        [READ, WRITE].map(|_| vec![FdSetElement::default(); fd_set_num_elements(N, bound)]);
    for (fd, way, _) in ends.iter().filter(|end| end.2) {
        fd_set_insert(&mut sets[*way], *fd);
    }
    let [reads, writes] = &mut sets;
    let patience = Timespec::try_from(patience).expect("a slice fits a timespec");
    // SAFETY: the borrows hold every descriptor open.
    match unsafe { select(bound, Some(reads), Some(writes), None, Some(&patience)) } {
        Err(Errno::INTR) => return Some([false; N]),
        chosen => chosen.ok()?,
    };
    Some(ends.map(|(fd, way, _)| FdSetIter::new(&sets[way]).any(|at| at == fd)))
}

/// Read what is there; `false` at a hang-up, or if ral does not hold the terminal.
fn fill(queue: &mut Vec<u8>, from: impl AsFd) -> bool {
    let mut chunk = [0; CHUNK];
    match rustix::io::read(from, &mut chunk) {
        Ok(0) => false,
        Ok(n) => {
            queue.extend_from_slice(&chunk[..n]);
            true
        }
        Err(e) => matches!(e, Errno::AGAIN | Errno::INTR),
    }
}

/// Write what is taken, and how much that was. What a closed terminal refuses is dropped.
fn pour(queue: &mut Vec<u8>, to: impl AsFd) -> usize {
    let taken = match rustix::io::write(to, queue) {
        Ok(n) => n,
        Err(Errno::AGAIN | Errno::INTR) => 0,
        Err(_) => queue.len(),
    };
    queue.drain(..taken);
    taken
}
