//! Unix terminal state capture, handoff, and restoration.

use std::io;
use std::os::fd::OwnedFd;
use std::sync::Arc;

use nix::sys::signal::{SigSet, SigmaskHow};
use rustix::io::Errno;
use rustix::process::Pid;
use rustix::termios::{OptionalActions, Termios};

use super::super::private::Relay;
use crate::io::terminal::ControllingTerminal;
use crate::process::{LeaderGroup, Signal};

#[derive(Debug)]
pub(super) struct Saved {
    terminal: Arc<ControllingTerminal>,
    foreground: Option<Pid>,
    termios: Option<Termios>,
    /// Of the private terminal lent in this one's place.
    relay: Option<Relay>,
}

impl Saved {
    pub(super) fn capture(terminal: Arc<ControllingTerminal>) -> Self {
        // Modes are saved even where the foreground cannot be read.
        Self {
            foreground: rustix::termios::tcgetpgrp(&terminal.input).ok(),
            termios: rustix::termios::tcgetattr(&terminal.input).ok(),
            terminal,
            relay: None,
        }
    }

    /// The private terminal that a command holds instead, opened if it is not yet.
    pub(super) fn private(&mut self) -> io::Result<OwnedFd> {
        let relay = match self.relay.take() {
            Some(relay) => relay,
            // What the drop puts back.
            None => Relay::open(self.termios.clone().ok_or(Errno::NOTTY)?)?,
        };
        self.relay.insert(relay).slave.try_clone()
    }

    pub(super) const fn is_private(&self) -> bool {
        self.relay.is_some()
    }

    /// The command runs: ral, in front, carries it the keys. A pipeline's anchor
    /// gives way until the drop.
    pub(super) fn carry_keys(&self) {
        if let Some(relay) = &self.relay {
            let held = rustix::termios::tcgetpgrp(&self.terminal.input).ok();
            if held == self.foreground {
                let _ = claim(&self.terminal);
            }
            relay.carry_keys();
        }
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
        // During a private loan ral is in front, or else a shell has taken the terminal.
        if self.relay.take().is_some() && !self.terminal.in_foreground() {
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
