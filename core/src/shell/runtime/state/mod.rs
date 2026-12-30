//! Interpreter state partitioned by lifetime.

pub(crate) mod bindings;
mod checks;
mod construct;
pub(crate) mod cwd;
mod dynamic_env;
pub(crate) mod hooks;
mod host;
mod inherit;
mod scope;

use self::bindings::BindingLedger;
pub use self::construct::Runtime;
pub(crate) use self::construct::{SessionImage, Terms};
use super::Env;
use super::HandlerFrame;
use super::audit::{Audit, DisplacedSite};
use super::flow::{Break, Settled};
use super::mooring::{Mooring, no_enquiry_handler};
use super::signature::Signature;
use crate::authority::policy::GrantStack;
use crate::data::datum::Datum;
use crate::environ::EnvVars;
use crate::error::{Error, FrameName, Provenance};
use crate::fact::{HookName, IoOperation, IoSubject, StandardStream};
use crate::io::{Io, WriteFault};
use crate::path::{CwdPath, RealPath};
use crate::process::{CancelCause, Scope, SessionScope};
use crate::protocol::Fault;
use crate::shell::concurrency::{WorkerParent, WorkerRegistryHandle};
use crate::source::{CallSite, FileId, Source, SourceDb, Span};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// Default cap on evaluator frames.
pub const DEFAULT_STACK_LIMIT: usize = 100_000;

/// A thread child copies the dynamic environment; same-thread bodies share it.
/// A marshalled one has `()` for its handlers, whose frames are sent apart.
#[derive(Debug, Clone, Datum)]
pub(crate) struct DynamicEnv<H = Vec<HandlerFrame>> {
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

/// A session's scratch: as its front end spelled it, and where it lay then, whatever becomes of
/// a link on the way.
#[derive(Clone, Debug, PartialEq, Eq, Datum)]
pub(crate) struct Scratch {
    pub(crate) spelled: String,
    pub(crate) real: RealPath,
}

/// State that outlives a run.
pub struct SessionState {
    /// Loose workers descend from the session scope and survive run-local
    /// foreground cancellation.
    pub(crate) root: SessionScope,
    /// The scope a run entered through [`Shell::run`](crate::Shell::run) nests
    /// its foreground frame under.
    pub(crate) anchor: Scope,
    /// The texts that spans name, swept as a run ends.
    pub(crate) sources: SourceDb,
    pub(crate) exit_hints: Arc<crate::shell::runtime::ExitHints>,
    /// The host-provided base for grant `scratch` paths, inherited by children
    /// and carried in the session image. `None` refuses `scratch` paths.
    pub(crate) scratch: Option<Scratch>,
    /// A folder that an earlier run may have written, so that no grant here or in a child
    /// trusts a link there.
    pub(crate) written_before: Option<RealPath>,
    /// Process-local runtime shared by the engine's sessions. A receiver
    /// installs its own runtime when decoding a session image.
    pub(crate) runtime: Arc<Runtime>,
    /// Minted only for a console session of a ral that started in the
    /// foreground, and used only as the run's
    /// [`TerminalAccess`](crate::process::TerminalAccess) permits.
    pub(crate) terminal_lease: Option<crate::process::TerminalLease>,
    /// Whether [`RunStdin::Inherit`](crate::io::RunStdin::Inherit) reads the
    /// process's stdin: only a console-owning session and its asides do.
    pub(crate) console_stdin: bool,
    /// The ceiling occupies this prefix of `dynamic_env.grants`.
    pub(crate) ceiling_len: usize,
    /// Cap on evaluator frames, set by `--recursion-limit` or `recursion-limit:`.
    pub(crate) stack_limit: usize,
    /// Soft resource ceilings for children; ral keeps its own limits.
    pub(crate) child_limits: crate::process::ChildLimits,
    /// Only the console session can dispatch hooks. Run rollback preserves them.
    pub(crate) hooks: Option<HashMap<HookName, hooks::Hook>>,
    /// Worker registry: `Owned` drains on drop, `Shared` does not. Workers and
    /// pipeline stages share the registry, so nested workers register here.
    /// Asides and unmarshalled child sessions own fresh registries.
    pub(crate) workers: WorkerRegistryHandle,
    /// Per-shell lease ledger, inactive until armed. Workers and asides start
    /// inactive; an unmarshalled child inherits the parent's lease terms.
    pub(crate) bindings: BindingLedger,
}

/// This thread's own: rebuilt at every thread birth, shared by every
/// same-thread body.
pub struct LocalState {
    /// The active audit trail and its byte-capture policy.
    pub(crate) audit: Audit,
    /// Pipeline stages inherit the worker parent of the enclosing shell.
    pub(crate) worker_parent: WorkerParent,
    /// Depth of evaluator re-entry on this thread. Restore on normal return
    /// and before resuming a panic.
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
    /// Scope polled by the current computation. It starts at `Mooring::home`
    /// and is replaced by a shield during cleanup.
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

    /// Poll the current scope, including between steps of host builtins.
    ///
    /// # Errors
    /// The stop in force, as an escape naming its owner.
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
        let span = span.filter(|&span| self.shows(span))?;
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

    /// Whether `span` lies in one of the session's sources, and not in the prelude.
    pub(crate) fn shows(&self, span: Span) -> bool {
        // Asked at every step: most lie in the prelude or in the register's own text.
        let here = self.local.audit.call_site().at();
        span.file != FileId::DUMMY
            && (here.is_some_and(|at| at.file == span.file)
                || self.session.sources.get(span.file).is_some())
    }

    /// The innermost visible frame, holding its text.
    pub(crate) fn frame(&self) -> Provenance {
        self.local.audit.call_site().held(&self.session.sources)
    }

    /// Return the current dispatch site.
    pub fn call_site(&self) -> CallSite {
        self.frame().site()
    }

    /// Ask the host synchronously, using the current scope.
    ///
    /// # Errors
    /// Nobody answers here, the answerer returns an error, or the scope is stopped.
    pub fn enquire(
        &self,
        mooring: &Mooring,
        req: crate::data::FOValue,
    ) -> Settled<crate::data::FOValue> {
        let answer = match (mooring.enquiry, &mooring.session) {
            (Some(run), _) => run(req, &self.scope),
            (None, Some(session)) => session.enquire(req, &self.scope),
            (None, None) => Err(no_enquiry_handler()),
        };
        answer.or_else(|error| {
            // A stop outranks the error that it made of the answer.
            self.scope.poll()?;
            // As if it had crossed a socket.
            Err(Fault::from(error).into_error().into())
        })
    }

    /// Register `text`, read from `origin`, returning the [`FileId`] the
    /// compiled program's spans must carry to resolve back to it.
    #[cfg(test)]
    pub(crate) fn install_script_context(
        &mut self,
        origin: &crate::source::SourceOrigin,
        text: &str,
    ) -> FileId {
        self.session
            .sources
            .register(Arc::new(Source::from_text(origin.clone(), text)))
    }

    /// Register a top-level run's script, returning its file and the base
    /// register spanning it, for `run_framed` to install.
    pub(crate) fn register_root(&mut self, source: &Arc<Source>) -> (FileId, Provenance<Span>) {
        let file = self.session.sources.register(Arc::clone(source));
        let len = u32::try_from(source.as_str().len()).unwrap_or(u32::MAX);
        let base = Provenance::live(source.origin().to_string(), Span::new(file, 0, len));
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

    /// Write all of `bytes` to `sink`, which serves `stream`.
    pub(crate) fn write_sink(
        sink: &mut crate::io::Sink,
        scope: &Scope,
        bytes: &[u8],
        stream: StandardStream,
    ) -> Settled<()> {
        let written = sink.write_under(scope, bytes);
        Self::landed(written, sink, stream)
    }

    /// A broken pipe on a stderr sink is ignored. Other broken pipes become
    /// unnamed `ReaderGone` stops for the host.
    pub(crate) fn landed(
        written: Result<(), WriteFault>,
        sink: &crate::io::Sink,
        stream: StandardStream,
    ) -> Settled<()> {
        match written {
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
