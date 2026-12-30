//! REPL session state machine.
//!
//! [`Session`] owns the long-lived state of an interactive shell — the
//! engine's transport, the REPL [`Host`](super::host::ReplHost) and the
//! line-editing [`Frontend`]. It holds no `Shell`.
//!
//! Process setup (signals, terminal claim, panic hook) and frontend
//! construction live in the [`boot`] submodule; this file holds the state
//! machine itself.

mod boot;

#[cfg(unix)]
pub(super) use boot::{claim_terminal, in_its_first_group};

use ral_core::carrier::{IdentityTransport, Transport};
use ral_core::errln;
use ral_core::io::terminal::TerminalState;
use ral_core::path::{Base, abbreviate_home, shown};
use ral_core::process::interrupt_epoch;
use ral_core::sync::LockExt as _;
use std::ops::ControlFlow;
use std::process::ExitCode;
use std::sync::Arc;

use super::exec::{Step, step};
use super::frontend::{Frontend, ReadOutcome};
use super::host::{ReplHost, hook_run, teardown_notice};
use super::prompt::{render as render_prompt, write_terminal_title};
use crate::engine::ENGINE_DEFINITIONS;
use crate::own_failure;
use crate::protocol::STARTUP_HOOK;
use crate::protocol::boot::{Boot, REPL, settle};
use crate::protocol::rc::OutputTheme;

/// Long-lived interactive shell state.
///
/// Teardown (the worker sweep) lives in [`Drop`] so it runs on an unwinding
/// panic too, not only on the orderly `run` exit — a crash must not orphan a
/// running worker.
pub(super) struct Session {
    transport: Arc<IdentityTransport>,
    /// The process's signals, heard as the engine's `Control`.
    _signals: ral_core::process::AmbientForward,
    host: Arc<ReplHost>,
    theme: OutputTheme,
    /// Whether the rc registered a `prompt` hook.
    rc_prompt: bool,
    frontend: Box<dyn Frontend>,
    /// Whether the last line was stopped before its end.
    stopped: bool,
    /// [`interrupt_epoch`] as the last read ended.
    epoch: u64,
    terminal: TerminalState,
    /// Last, so the terminal goes back only after everything above is done
    /// with it.
    _claim: boot::TerminalClaim,
}

impl Session {
    /// Boot the `repl` engine, then dispatch its boot hook and the rc's
    /// `startup` block. `Err(code)` is a boot that ended the session: a
    /// `--capabilities` failure, or an `exit` in a startup file.
    pub(super) fn boot(opts: &crate::cli::InteractiveOpts) -> Result<Self, ExitCode> {
        let claim = boot::setup_signals().map_err(|e| {
            errln!("ral: could not prepare interruptible input: {e}");
            own_failure()
        })?;
        let (interactive_mode, terminal) = crate::platform::probe_terminal(true);
        boot::setup_panic_hook();

        let attach = crate::platform::local_attach(REPL, terminal).map_err(|why| {
            errln!("ral: {why}");
            own_failure()
        })?;
        let transport = Arc::new(
            IdentityTransport::boot(&ENGINE_DEFINITIONS, attach).map_err(|cause| {
                errln!("ral: {cause}");
                own_failure()
            })?,
        );
        let signals = transport.control().forward_signals().map_err(|e| {
            errln!("ral: could not start the thread that hears signals: {e}");
            own_failure()
        })?;
        let host = ReplHost::new();
        transport.set_deferred_sink(host.clone());

        let boot = Boot {
            args: Vec::new(),
            no_rc: opts.no_rc,
            recursion_limit: opts.run.recursion_limit,
            capabilities: Boot::profiles(&opts.run.capabilities).map_err(|e| {
                errln!("{e}");
                own_failure()
            })?,
        };
        *host.history.lock_ignore_poison() = boot::open_history();
        let report = host.dispatch(&*transport, hook_run(boot.program(), None));
        let mut settings = settle(report).map_err(ExitCode::from)?;
        host.install(std::mem::take(&mut settings.plugins));
        if let Some(editor) = opts.editor {
            settings.editor = editor;
        }
        if settings.startup {
            let startup = ral_core::HookName::session(STARTUP_HOOK);
            if let Err(fault) = host.run_hook(&*transport, &startup, vec![]) {
                errln!("{fault}");
            }
        }

        let frontend = boot::create_frontend(
            interactive_mode,
            &settings,
            transport.clone(),
            host.clone(),
            terminal,
        );

        Ok(Self {
            transport,
            _signals: signals,
            host,
            theme: settings.theme,
            rc_prompt: settings.prompt,
            frontend,
            stopped: false,
            epoch: interrupt_epoch(),
            terminal,
            _claim: claim,
        })
    }

    /// Drive the loop until a frontend ends the session or `exit` escapes the
    /// evaluator.  The worker sweep happens in [`Drop`], so it covers a
    /// panic-unwind exit as well as this orderly one.
    pub(super) fn run(mut self) -> ExitCode {
        ral_core::dbg_trace!("repl", "entering REPL loop");
        loop {
            if let ControlFlow::Break(code) = self.iterate() {
                return ExitCode::from(code);
            }
        }
    }

    /// Run one iteration: draw prompt, read, eval.  Breaks with the exit code
    /// when the frontend ends the session, a line exits, or the session has
    /// ended.
    fn iterate(&mut self) -> ControlFlow<u8> {
        let t: &dyn Transport = &*self.transport;
        // A cancelled session scope ends the session.  Cancellation is one-way,
        // so after a SIGTERM/SIGHUP or a Ctrl-\ every future iteration would
        // fail with the same cause; exit with its code instead of dealing the
        // user an unusable prompt.
        if let Ok(Some(code)) = t.session_ended() {
            return ControlFlow::Break(code);
        }

        // Acknowledge handled signals at the prompt boundary: the unwind
        // is done, and a stale escalation tick would otherwise creep the
        // next Ctrl-C toward the third-signal force-exit.
        ral_core::process::clear();
        let cwd = t.cwd().ok().flatten().unwrap_or_default();
        let home = t.base_dir(Base::Home).ok().flatten();
        let title = abbreviate_home(&shown(cwd), home.as_deref());
        write_terminal_title(&self.terminal, &title);
        self.host.announce_settled(t);
        let prompt = render_prompt(t, &self.host, self.rc_prompt);

        // A command that held the terminal took its Ctrl-C itself; ral heard any
        // other, a hook's among them.
        let interrupted = std::mem::take(&mut self.stopped) || interrupt_epoch() != self.epoch;
        let read = self.frontend.read(&prompt, interrupted);
        self.epoch = interrupt_epoch();
        if let Ok(Some(code)) = t.session_ended() {
            return ControlFlow::Break(code);
        }
        match read {
            ReadOutcome::Line(input) => {
                let trimmed = input.trim();
                if trimmed.is_empty() {
                    return ControlFlow::Continue(());
                }
                let kept = self.host.history.lock_ignore_poison().record(trimmed);
                if let Err(why) = kept {
                    errln!("ral: new history is not being kept: {why}");
                }
                self.eval(trimmed)
            }
            ReadOutcome::Again => ControlFlow::Continue(()),
            ReadOutcome::End(code) => ControlFlow::Break(code),
        }
    }

    /// Evaluate one non-empty trimmed input line.
    fn eval(&mut self, trimmed: &str) -> ControlFlow<u8> {
        match step(trimmed, &*self.transport, &self.host, &self.theme) {
            Step::Continue => ControlFlow::Continue(()),
            Step::Interrupted => {
                self.stopped = true;
                ControlFlow::Continue(())
            }
            Step::Exit(code) => ControlFlow::Break(code),
        }
    }
}

impl Drop for Session {
    /// Take down remaining workers, on the orderly `run` return and on a panic
    /// unwinding through the owned `Session`.
    ///
    /// Name, then sweep: a still-running worker is announced here, once, and
    /// taken down — external children and all — when the transport's shell
    /// drops.  Naming never gates or delays the exit it announces.
    fn drop(&mut self) {
        let workers = self.transport.workers().unwrap_or_default();
        if let Some(notice) = teardown_notice(&workers) {
            errln!("{notice}");
        }
    }
}
