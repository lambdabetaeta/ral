//! Unix terminal state capture, handoff, and restoration.

use std::io;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Once};

use nix::sys::signal::{SigSet, SigmaskHow};
use rustix::io::Errno;
use rustix::process::Pid;
use rustix::termios::{OptionalActions, Termios};

use super::super::private::Relay;
use crate::io::terminal::ControllingTerminal;
use crate::process::signal::catch;
use crate::process::{LeaderGroup, Pgid, Scope, Signal};

#[derive(Debug)]
pub(super) struct Saved {
    terminal: Arc<ControllingTerminal>,
    foreground: Option<Pid>,
    termios: Option<Termios>,
    /// Of the private terminal lent in this one's place.
    relay: Option<Relay>,
    /// The command's group, if it was lent the foreground.
    lent: Option<Pid>,
    /// [`continued`] at the capture.
    continued: u32,
}

/// How often ral has been continued, from the first call on. A shell takes the
/// terminal from a job only when the job has stopped.
fn continued() -> u32 {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    static CAUGHT: Once = Once::new();
    extern "C" fn count(_: libc::c_int) {
        COUNT.fetch_add(1, Ordering::Relaxed);
    }
    CAUGHT.call_once(|| catch(libc::SIGCONT, count).expect("SIGCONT is catchable"));
    COUNT.load(Ordering::Relaxed)
}

impl Saved {
    pub(super) fn capture(terminal: Arc<ControllingTerminal>) -> Self {
        // Counted first: a shell may take the terminal as the rest is read.
        let continued = continued();
        // Modes are saved even where the foreground cannot be read.
        Self {
            foreground: rustix::termios::tcgetpgrp(&terminal.input).ok(),
            termios: rustix::termios::tcgetattr(&terminal.input).ok(),
            terminal,
            relay: None,
            lent: None,
            continued,
        }
    }

    /// The private terminal that a command holds instead, opened if it is not yet.
    pub(super) fn private(&mut self, home: &Scope) -> io::Result<OwnedFd> {
        let relay = match self.relay.take() {
            Some(relay) => relay,
            // What the drop puts back.
            None => Relay::open(self.termios.clone().ok_or(Errno::NOTTY)?, home.clone())?,
        };
        self.relay.insert(relay).slave.try_clone()
    }

    pub(super) const fn is_private(&self) -> bool {
        self.relay.is_some()
    }

    /// The command runs, in the foreground by `group`, or ral, in front, carries it
    /// the keys: a pipeline's anchor gives way until the drop.
    pub(super) fn lent(mut self, group: Pgid) -> Self {
        if let Some(relay) = &self.relay {
            let held = rustix::termios::tcgetpgrp(&self.terminal.input).ok();
            if held == self.foreground {
                let _ = claim(&self.terminal);
            }
            relay.carry_keys();
        } else {
            self.lent = Some(group.as_pid());
        }
        self
    }

    pub(super) fn terminal(&self) -> Arc<ControllingTerminal> {
        Arc::clone(&self.terminal)
    }

    pub(super) fn hand_over(&self, leader: LeaderGroup<'_>) -> io::Result<()> {
        rustix::termios::tcsetpgrp(&self.terminal.input, leader.label().as_pid())?;
        // A pre-handoff tty access can stop descendants as well as the leader.
        leader.signal(Signal::new(libc::SIGCONT));
        Ok(())
    }
}

/// Take the foreground for the caller's own group. Post-fork: async-signal-safe.
pub(in crate::process) fn claim(terminal: &ControllingTerminal) -> io::Result<()> {
    let _sigttou = SigttouBlock::new();
    Ok(rustix::termios::tcsetpgrp(
        &terminal.input,
        rustix::process::getpgrp(),
    )?)
}

impl Drop for Saved {
    fn drop(&mut self) {
        let private = self.relay.take().is_some();
        let shells = |group| {
            private || rustix::process::getsid(None) == Ok(group) || continued() != self.continued
        };
        // A third group in front is a shell's, or one that the command left there.
        if rustix::termios::tcgetpgrp(&self.terminal.input).is_ok_and(|group| {
            group != rustix::process::getpgrp() && Some(group) != self.lent && shells(group)
        }) {
            return;
        }
        let _sigttou = SigttouBlock::new();
        // Foreground first; drain under the child's modes without flushing input.
        if let Some(foreground) = self.foreground
            && let Err(err) = rustix::io::retry_on_intr(|| {
                rustix::termios::tcsetpgrp(&self.terminal.input, foreground)
            })
        {
            crate::dbg_trace!(
                "fg",
                "release: tcsetpgrp({}) failed: {err}",
                foreground.as_raw_nonzero()
            );
        }
        if let Some(termios) = self.termios.as_ref()
            && let Err(err) = rustix::io::retry_on_intr(|| {
                rustix::termios::tcsetattr(&self.terminal.input, OptionalActions::Drain, termios)
            })
        {
            crate::dbg_trace!("fg", "release: tcsetattr failed: {err}");
        }
    }
}

/// Block SIGTTOU while a background group sets the terminal, then restore the mask.
struct SigttouBlock {
    old: Option<SigSet>,
}

impl SigttouBlock {
    fn new() -> Self {
        let mut block = SigSet::empty();
        block.add(nix::sys::signal::Signal::SIGTTOU);
        Self {
            old: block.thread_swap_mask(SigmaskHow::SIG_BLOCK).ok(),
        }
    }
}

impl Drop for SigttouBlock {
    fn drop(&mut self) {
        if let Some(old) = &self.old {
            let _ = old.thread_set_mask();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sigttou_is_blocked() -> bool {
        SigSet::thread_get_mask()
            .expect("pthread_sigmask query failed")
            .contains(nix::sys::signal::Signal::SIGTTOU)
    }

    #[test]
    fn sigttou_block_restores_signal_mask() {
        let was_blocked = sigttou_is_blocked();
        {
            let _block = SigttouBlock::new();
            assert!(sigttou_is_blocked());
        }
        assert_eq!(sigttou_is_blocked(), was_blocked);
    }
}
