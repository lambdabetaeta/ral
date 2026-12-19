//! Interpreter state partitioned by lifetime.

pub(crate) mod bindings;
mod checks;
mod construct;
pub(crate) mod cwd;
mod dynamic_env;
pub(crate) mod hooks;
mod host;
mod inherit;
pub(crate) mod notice;
mod scope;

use self::bindings::BindingLedger;
pub use self::construct::Runtime;
pub(crate) use self::construct::{Image, Terms};
use super::Env;
use super::audit::{Audit, DisplacedSite};
use super::flow::{Break, Settled};
use super::handler::HandlerStack;
use super::mooring::{Mooring, no_enquiry_handler};
use super::signature::Signature;
use crate::authority::policy::GrantStack;
use crate::environ::EnvVars;
use crate::error::{Error, FrameName, Provenance};
use crate::fact::{HookName, IoOperation, IoSubject, StandardStream};
use crate::io::{Io, WriteFault};
use crate::path::CwdPath;
use crate::process::{CancelCause, Scope, SessionScope};
use crate::shell::concurrency::{WorkerParent, WorkerRegistryHandle};
use crate::source::{CallSite, FileId, Source, SourceDb, SourceOrigin, Span};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// Default cap on the machine's stack: frames, not host stack frames, so it
/// can sit far above what a host stack allows.
pub const DEFAULT_STACK_LIMIT: usize = 100_000;

/// A thread child copies the dynamic environment; same-thread bodies share it.
/// `H` is the handler representation, live or inherited.
#[derive(Debug, Clone)]
pub(crate) struct DynamicEnv<H = HandlerStack> {
    // ── attenuable by within / grant ─────────────────────────────────────
    /// Process env-var overrides set by `within [env: …]`. `PWD` is `cwd`
    /// below.
    pub(crate) env_overrides: EnvVars,
    /// The working-directory cell.  A fork copies it; a same-thread body
    /// shares it, so a `cd` there persists unless a `within [dir: …]` around
    /// it restores the cell.
    cwd: CwdPath,
    /// Capability restrictions, innermost last.
    pub(crate) grants: GrantStack,
    /// `within [handlers: …, handler: …]` effect-handler stack, innermost last.
    pub(crate) handlers: H,

    /// Invocation positionals (`args`), from the command line or `source`.
    pub(crate) args: Vec<String>,
}

/// What outlives every run: one per session, shared or copied into each
/// thread child by `Shell::child`.
pub struct SessionState {
    /// A run's loose workers (`spawn`, `watch`) hang here, not under its
    /// swappable foreground scope, so a foreground cancel never reaches them.
    pub(crate) root: SessionScope,
    /// The scope a run entered through [`Shell::run`](crate::Shell::run) nests
    /// its foreground frame under.
    pub(crate) anchor: Scope,
    /// Durable source registry, read by hosts *after* a run returns to render
    /// its runtime errors.  Append-only for the whole session, so a nested
    /// run's spans can never alias an outer run's [`FileId`].
    pub(crate) sources: SourceDb,
    pub(crate) exit_hints: Arc<crate::shell::runtime::ExitHints>,
    /// The spelling of the directory the front end that booted the session
    /// made for it, which the `scratch` place of a grant anchors to, as `home`
    /// anchors to `HOME`: set once at boot, inherited by every child and
    /// carried over the wire with the session's terms.  `None` where the host
    /// made none, and then a `scratch` place is refused.
    pub(crate) scratch: Option<String>,
    /// What the session's `comparable` variables were fixed to, per unit.
    pub(crate) fixings: Arc<crate::ty::Fixings>,
    /// The binary's half, shared by every session of an engine. Builtin
    /// bodies are Rust fn pointers or captured host closures, hence
    /// process-local: the receiver of a wire shell installs its own.
    pub(crate) runtime: Arc<Runtime>,
    /// Minted only when ral owns the foreground at startup and lent only when
    /// the run's [`TerminalAccess`](crate::process::TerminalAccess) permits.
    pub(crate) terminal_lease: Option<crate::process::TerminalLease>,
    /// Whether [`RunStdin::Inherit`](crate::io::RunStdin::Inherit) reads the
    /// process's stdin: only a console-owning session and its asides do.
    pub(crate) console_stdin: bool,
    /// The ceiling occupies this prefix of `dynamic_env.grants`.
    pub(crate) ceiling_len: usize,
    /// The machine's stack cap: no push takes `stack.len()` past
    /// `stack_limit`.  Counts machine frames, not host stack frames;
    /// `--recursion-limit`/rc's `recursion-limit:` key set it.
    pub(crate) stack_limit: usize,
    /// Soft resource ceilings for children; ral keeps its own limits.
    pub(crate) child_limits: crate::process::ChildLimits,
    /// Only the console session can dispatch hooks. Run rollback preserves them.
    pub(crate) hooks: Option<HashMap<HookName, hooks::Hook>>,
    /// Every worker (`spawn`, `watch`) spawned from this session.
    /// `Shell::spawn_thread` shares the registry into the worker's own shell,
    /// so a nested `spawn` registers alongside its parent; a sub-agent fork
    /// starts fresh, one registry per agent.
    pub(crate) workers: WorkerRegistryHandle,
    /// Inert until a host arms it, then ages every non-baseline top-level name
    /// so long-unused scratch can be pruned.  Unlike [`Self::workers`] it needs
    /// no lock: its one writer is the thread owning `&mut Shell` for every run,
    /// install, and prune.  Workers and asides start inert; a fork is armed on
    /// its parent's terms.
    pub(crate) bindings: BindingLedger,
}

/// This thread's own: rebuilt at every thread birth, shared by every
/// same-thread body.
pub struct LocalState {
    /// The in-flight audit trail and its byte-capture policy.  `grant`,
    /// `within`, `guard`, `try`, and `audit` are collection boundaries, not
    /// observations; the dispatcher posts one observation per real command
    /// through `shell::runtime::audit::fan_out`.
    pub(crate) audit: Audit,
    /// Pipeline stages inherit the worker parent of the enclosing shell.
    pub(crate) worker_parent: WorkerParent,
    /// Machines nested on this host stack, as when a callback re-enters
    /// `fold-lines` or a host builtin.
    /// `machine::run` increments before its `catch_unwind` and decrements right
    /// after, so a panic unwinding out still leaves it lowered before the
    /// payload resumes.
    pub(crate) machine_depth: usize,
    /// Running as an interactive REPL, not merely attached to a tty.
    pub(crate) interactive: bool,
    /// The pipeline group this thread's externals join, never leading one of
    /// their own; `None` outside a stage, where an external may lead its own.
    pub(crate) stage: Option<crate::process::Membership>,
}

/// The runtime, partitioned by lifetime.
///
/// A run checkpoints `env`, `dynamic_env` and the binding ledger and borrows
/// `io` and `scope`. [`SessionState`] outlives runs; [`LocalState`] belongs to
/// the current thread.
pub struct Shell {
    /// The session environment: the machine's focus environment between
    /// runs, extended by every `Define` that lands.
    pub(crate) env: Env,
    pub(crate) dynamic_env: DynamicEnv,
    pub(crate) io: Io,
    /// The scope the computation in focus polls: a thread base sets it to its
    /// mooring's node; `Frame::Cleanup` swaps it for a shield for a cleanup's
    /// extent and restores it, as `Frame::Capture` does `io.stdout`.  A view:
    /// writes aim at `Mooring::home`.
    pub(crate) scope: Scope,
    pub(crate) session: SessionState,
    pub(crate) local: LocalState,
}

impl Shell {
    /// Σ: natives and the frozen prelude, shared through the session's
    /// [`Runtime`] by every fork and spawned worker.
    #[inline]
    pub(crate) fn sig(&self) -> &Signature {
        &self.session.runtime.sig
    }

    /// `poll`: the step boundary's operation.  Raises the stop in force on
    /// the current scope, named for its owner.  `pub`: a host's own
    /// builtins poll it between their steps.
    ///
    /// # Errors
    /// The stop in force, as the escape it is.
    pub fn poll(&self) -> Settled<()> {
        self.scope.poll().map_err(Break::from)
    }

    /// Enter a cleanup: the current scope becomes a shielded child for
    /// `grace` from the strike; the previous one comes back for the frame
    /// to restore.
    pub(crate) fn shield(&mut self, grace: Duration) -> Scope {
        let shielded = self.scope.shielded(grace);
        std::mem::replace(&mut self.scope, shielded)
    }

    /// A call's span becomes the dispatch site, unless it lies outside the
    /// session's sources — the baked prelude's — so a prelude function's
    /// inner command is stamped where the user called the function.
    ///
    /// Returns the register it displaced, for the frame to restore; `None`
    /// when the register was left alone.
    pub(crate) fn enter_frame(
        &mut self,
        name: impl Into<FrameName>,
        span: Option<Span>,
    ) -> Option<DisplacedSite> {
        let span = span.filter(|span| self.session.sources.get(span.file).is_some())?;
        Some(self.local.audit.enter_site(Provenance::live(name, span)))
    }

    /// Run `f` with `span` as the dispatch site, then restore the old one:
    /// what `f` observes is stamped by the syntax that asked for it, not by
    /// whatever a body dispatched last.
    pub(crate) fn at_site<R>(
        &mut self,
        name: impl Into<FrameName>,
        span: Option<Span>,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let saved = self.enter_frame(name, span);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)));
        if let Some(saved) = saved {
            self.local.audit.restore_site(saved);
        }
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// The dispatch register [`Audit`] carries, resolved against the session's
    /// sources.  Returned by value so the caller may hold `&mut audit`
    /// alongside it.
    /// `pub`, not `pub(crate)`: a host entry that builds its own
    /// [`crate::shell::runtime::Observation`] (a grep walk, a read outside any
    /// redirect) needs the same call site core's own entries stamp.
    pub fn call_site(&self) -> CallSite {
        self.local.audit.call_site().site(&self.session.sources)
    }

    /// Ask the host synchronously, using the current scope.
    ///
    /// # Errors
    /// The run has no enquiry handler, or the handler returns an error.
    pub fn enquire(
        &self,
        mooring: &Mooring,
        req: crate::data::FOValue,
    ) -> Settled<crate::data::FOValue> {
        match &mooring.enquiry {
            Some(handler) => handler.enquire(req, &self.scope),
            None => Err(no_enquiry_handler().into()),
        }
    }

    /// Register `text`, read from `origin`, returning the [`FileId`] the
    /// compiled program's spans must carry to resolve back to it.
    pub(crate) fn install_script_context(&mut self, origin: &SourceOrigin, text: &str) -> FileId {
        self.session
            .sources
            .register(Source::from_text(origin.clone(), text))
    }

    /// Register a top-level run's script, returning its file and the base
    /// register spanning it, for [`crate::shell::run::run_framed`] to install.
    pub(crate) fn register_root(
        &mut self,
        origin: &SourceOrigin,
        text: &str,
    ) -> (FileId, Provenance) {
        let file = self.install_script_context(origin, text);
        let base = Provenance::live(
            origin.to_string(),
            Span::new(file, 0, u32::try_from(text.len()).unwrap_or(u32::MAX)),
        );
        (file, base)
    }

    /// Write `bytes` to the current stdout sink.
    ///
    /// # Errors
    /// See [`Self::write_sink`].
    pub(crate) fn write_stdout(&mut self, bytes: &[u8]) -> Settled<()> {
        Self::write_sink(
            &mut self.io.stdout,
            &self.scope,
            bytes,
            StandardStream::Stdout,
        )
    }

    /// Write `bytes` to the current stderr sink — where `warn` and the shell's
    /// own diagnostics land, and what `2> f` rebinds.
    ///
    /// # Errors
    /// See [`Self::write_sink`].
    pub fn write_stderr(&mut self, bytes: &[u8]) -> Settled<()> {
        Self::write_sink(
            &mut self.io.stderr,
            &self.scope,
            bytes,
            StandardStream::Stderr,
        )
    }

    /// The one place a reader leaving becomes the stop it is.  A broken pipe
    /// is the host's reader gone, unnamed, the top's; on stderr alone it is
    /// dropped, as every Unix program drops it.
    pub(crate) fn write_sink(
        sink: &mut crate::io::Sink,
        scope: &Scope,
        bytes: &[u8],
        stream: StandardStream,
    ) -> Settled<()> {
        match sink.write_under(scope, bytes) {
            Ok(()) => Ok(()),
            Err(WriteFault::Stopped(stop)) => Err(stop.into()),
            Err(WriteFault::BrokenPipe) if sink.is_stderr() => Ok(()),
            Err(WriteFault::BrokenPipe) => Err(Break::stopped(CancelCause::ReaderGone, None)),
            Err(WriteFault::Io(e)) => {
                Err(Error::io(IoOperation::Write, IoSubject::Stream(stream), &e).into())
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
