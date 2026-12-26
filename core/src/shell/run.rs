//! Run source text or a registered hook on a persistent [`Shell`].
//!
//! Run-local settings live in a borrowed [`Mooring`]. [`IoLoan`] restores the
//! shell's streams, scope, call-site register, and worker parent on drop,
//! including during unwind.

use crate::authority::policy::Grant;
use crate::diagnostic::Rejection;
use crate::fact::{IoOperation, IoSubject, Reason, StandardStream, StateFailure};
use crate::io::{Captured, Io, RunIo, RunStdin, Sink, Source, Streams, new_buffer};
use crate::process::domain::Session;
use crate::process::{Deadline, Scope, ScopeNode, arm_lifetime};
use crate::protocol::{Program, Run};
use crate::shell::concurrency::{WorkerGroupOwner, WorkerParent, gathered};
use crate::shell::runtime::{
    DeferredSink, DisplacedSite, End, EnquiryHandler, Env, Error, Mooring, Notice, Observation,
    Provenance, Settled, Shell, SurfaceSink, TrailScope, Value, panic_text,
};
use crate::source::FileId;
use crate::typecheck::Unit;
use std::sync::Arc;

mod kept;
mod news;
mod report;
#[cfg(unix)]
pub(crate) use report::ReportFault;

/// Diagnostics from a run rejected before evaluation.
pub enum StaticDiagnostics {
    Compile(Rejection),
    /// A host-level error that stopped the run before it started: hook not
    /// found, non-ground argument, and the like. Spanless, so no text.
    Host(Error),
}

impl StaticDiagnostics {
    /// The run drawn whole.
    pub fn render(&self, hints: &crate::shell::runtime::ExitHints) -> String {
        match self {
            Self::Compile(rejection) => rejection.render(),
            Self::Host(e) => e.render_spanless(hints),
        }
    }
}

/// A protocol [`Run`] and its local host callbacks.
pub struct RunRequest<'a> {
    pub run: Run,
    /// Run-local sink for structured events; `None` is the identity.
    pub surface: Option<SurfaceSink>,
    /// Session-lived destination a settling worker delivers its surface batch
    /// to; `None` drops a worker's surface.
    pub deferred: Option<Arc<dyn DeferredSink>>,
    /// Enquiries are available only on the run's thread.
    pub enquiry: Option<&'a dyn EnquiryHandler>,
}

impl From<Run> for RunRequest<'static> {
    fn from(run: Run) -> Self {
        Self {
            run,
            surface: None,
            deferred: None,
            enquiry: None,
        }
    }
}

/// A run's outcome: static rejection, successful check, or evaluation.
pub enum RunReport {
    /// Rejected before evaluation. The host renders the diagnostics and uses
    /// their exit status.
    Static {
        diagnostics: StaticDiagnostics,
        trail: Vec<Observation>,
    },
    /// The source checked successfully, without evaluation or lease renewal.
    Checked { trail: Vec<Observation> },
    Ran {
        ending: End,
        compact: Option<FileId>,
        captured: Option<Captured>,
        /// Observations from the dispatch scope; empty if unrequested or panicked.
        trail: Vec<Observation>,
    },
}

#[cfg(any(test, feature = "test-util"))]
impl RunReport {
    /// The ending of a run whose source must reach evaluation and report;
    /// a static rejection panics, naming its diagnostic.
    ///
    /// # Panics
    /// On [`Self::Static`] or [`Self::Checked`].
    #[track_caller]
    pub fn expect_ran(self) -> End {
        match self {
            Self::Ran { ending, .. } => ending,
            Self::Checked { .. } => panic!("a check does not reach evaluation"),
            Self::Static { diagnostics, .. } => panic!(
                "the run must reach evaluation, but was refused:\n{}",
                diagnostics.render(&crate::shell::runtime::ExitHints::default())
            ),
        }
    }
}

impl Shell {
    /// Run synchronously under the session's cancellation anchor.
    ///
    /// A panic restores `env`, `dynamic_env`, and the binding ledger. A
    /// panicking source run still advances both session clocks.
    pub fn run<'a>(&mut self, req: impl Into<RunRequest<'a>>) -> RunReport {
        let anchor = self.session.anchor.clone();
        self.run_under(&anchor, req.into())
    }

    /// Run `req` under `under`, which may already be cancelled. A host can create
    /// a scope with [`Shell::run_cancel_handle`] and cancel it from another thread.
    pub(crate) fn run_under(&mut self, under: &Scope, mut req: RunRequest<'_>) -> RunReport {
        if !req.run.aside {
            return self.run_here(under, req);
        }
        req.run.worker_cap = Some(0);
        self.beside(|aside| {
            aside.env = Env::new();
            aside.dynamic_env.handlers.clear();
            // The compiler reads modules, so it too stands under the layer.
            aside.with_layer(Grant::deny_all(), |aside| aside.run_here(under, req))
        })
    }

    /// Run `body` on a join of the session, keeping its trail and the sources
    /// it registers: its report cites them.
    fn beside(&mut self, body: impl FnOnce(&mut Self) -> RunReport) -> RunReport {
        let mut aside = self.join_session();
        let policy = self.local.audit.active_policy();
        aside.local.audit.install_active_policy(policy);
        let report = body(&mut aside);
        for fact in aside.local.audit.take_trail() {
            self.local.audit.push(fact);
        }
        self.session.sources.rejoin(&aside.session.sources);
        report
    }

    /// Close the trail outside `catch_unwind`: rollback excludes `local.audit`.
    /// Discard the closed trail if the run panicked.
    fn run_here(&mut self, under: &Scope, req: RunRequest<'_>) -> RunReport {
        if matches!(req.run.program, Program::Source(_)) {
            self.session.bindings.tick();
            self.session.workers.tick_epoch();
        }
        let checkpoint = (
            self.env.clone(),
            self.dynamic_env.clone(),
            self.session.bindings.clone(),
        );
        let keep_over = req.run.keep_over;
        let scope: Option<TrailScope> = req.run.trail.map(|policy| self.local.audit.open(policy));

        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.dispatch(under, req)));

        let trail = scope.map(|scope| self.local.audit.close(scope));

        let text = match outcome {
            Ok(RunReport::Ran {
                ending: End::Panic(text),
                ..
            }) => text,
            Ok(mut report) => {
                if let Some(trail) = trail {
                    let (RunReport::Static { trail: field, .. }
                    | RunReport::Checked { trail: field }
                    | RunReport::Ran { trail: field, .. }) = &mut report;
                    *field = trail;
                }
                // Past the trail, which is of what the program did.
                if let RunReport::Ran {
                    captured: Some(Streams { stdout, stderr }),
                    ..
                } = &mut report
                    && let Some(over) = keep_over
                {
                    for stream in [stdout, stderr] {
                        if stream.bytes.len() as u64 > over {
                            stream.file = self.keep(&stream.bytes);
                        }
                    }
                }
                return report;
            }
            Err(payload) => panic_text(payload.as_ref()),
        };
        (self.env, self.dynamic_env, self.session.bindings) = checkpoint;
        RunReport::Ran {
            ending: End::Panic(text),
            compact: None,
            captured: None,
            trail: Vec::new(),
        }
    }

    /// Resolve the run's [`Program`] and hand it to the framed scaffold, with
    /// this run's foreground frame minted under `under`.
    fn dispatch(&mut self, under: &Scope, mut req: RunRequest<'_>) -> RunReport {
        // Arm before compiling; clearing signal escalation leaves the deadline
        // armed. Nested runs inherit cancellation from their parent scope.
        let foreground = under.child();
        let wall = req.run.wall.map(|d| arm_lifetime(foreground.clone(), d));

        match req.run.program {
            Program::Source(ref src) | Program::Check(ref src) => {
                let compiled = compile_run(self, src, &req.run.origin);
                // A stop in force outranks a check's answer and a refusal.
                if let Err(stop) = foreground.poll() {
                    return RunReport::Ran {
                        ending: End::settled(Err(stop.into())),
                        compact: None,
                        captured: None,
                        trail: Vec::new(),
                    };
                }
                let (top, root) = match compiled {
                    Ok(parts) => parts,
                    Err(diagnostics) => {
                        return RunReport::Static {
                            diagnostics: *diagnostics,
                            trail: Vec::new(),
                        };
                    }
                };

                if matches!(req.run.program, Program::Check(_)) {
                    return RunReport::Checked { trail: Vec::new() };
                }
                let compact = root
                    .span()
                    .filter(|_| top.is_single_command())
                    .map(|span| span.file);

                // Renew leases only when the source reaches evaluation.
                if self.session.bindings.armed() {
                    self.session.bindings.renew(top.referenced_names());
                }

                self.run_built(req, foreground, wall, Some(root), compact, |m, s| {
                    crate::shell::evaluator::run_phrases(
                        &top,
                        s.env.clone(),
                        crate::shell::evaluator::Mode::Session,
                        m,
                        s,
                    )
                    .outcome
                })
            }
            Program::Hook { ref name, ref args } => {
                let Some(hook) = self.hook(name).cloned() else {
                    return RunReport::Static {
                        diagnostics: StaticDiagnostics::Host(Error::new(Reason::State(Box::new(
                            StateFailure::MissingHook(name.clone()),
                        )))),
                        trail: Vec::new(),
                    };
                };

                // `FOValue` makes hook args first-order; the dispatching host
                // supplies the hook's payload, unchecked here.
                let args: Vec<Value> = args.iter().cloned().map(Value::from).collect();

                // Enforce the registered hook's capture, terminal, and aside policy.
                if hook.policy.io != RunIo::Inherit {
                    req.run.io = hook.policy.io;
                }
                req.run.terminal = hook.policy.terminal;

                let label = name.fault_label();
                let body = move |m: &Mooring, s: &mut Self| {
                    crate::shell::evaluator::apply(&hook.value, args, m, s)
                        .map_err(|brk| brk.map_error(|e| e.with_context(label)))
                };
                if hook.policy.aside {
                    return self
                        .beside(|aside| aside.run_built(req, foreground, wall, None, None, body));
                }
                self.run_built(req, foreground, wall, None, None, body)
            }
        }
    }

    /// Run the resolved program with a stack-local [`Mooring`] borrowed by
    /// the evaluator. Nested runs leave the outer mooring intact.
    fn run_built(
        &mut self,
        req: RunRequest<'_>,
        foreground: ScopeNode,
        wall: Option<Deadline>,
        root: Option<Provenance>,
        compact: Option<FileId>,
        body: impl FnOnce(&Mooring, &mut Self) -> Settled<Value>,
    ) -> RunReport {
        let site = root.unwrap_or_else(|| resolved_base(&req.run));
        let RunRequest {
            run,
            surface,
            deferred,
            enquiry,
        } = req;

        let (sinks, buffers) = (run.io != RunIo::Inherit)
            .then(|| {
                let (mut sinks, buffers) = Streams::both(new_buffer).unzip();
                if run.io == RunIo::Prompt {
                    sinks.stdout = Sink::Prompt(buffers.stdout.clone());
                }
                (sinks, buffers)
            })
            .unzip();

        let stdin = match run.stdin {
            RunStdin::Inherit if self.session.console_stdin => match self.session.runtime.stdin() {
                Ok(stdin) => stdin,
                Err(e) => {
                    return RunReport::Static {
                        diagnostics: StaticDiagnostics::Host(Error::io(
                            IoOperation::Duplicate,
                            IoSubject::Stream(StandardStream::Stdin),
                            &e,
                        )),
                        trail: Vec::new(),
                    };
                }
            },
            RunStdin::Inherit | RunStdin::Empty => Source::Empty,
        };

        let mooring = Mooring {
            surface,
            deferred,
            enquiry,
            home: foreground,
            cleanup_grace: run.cleanup_grace,
            worker_cap: run.worker_cap,
            worker_title: run.worker_title,
            terminal_access: run.terminal,
        };
        let next = build_run(self, sinks, stdin);
        let ending = run_framed(&mooring, self, next, &run, wall, site, body);

        RunReport::Ran {
            ending,
            compact,
            captured: buffers.map(|buffers| buffers.map(|buf| buf.take())),
            // `run_under` fills the trail after closing the scope.
            trail: Vec::new(),
        }
    }
}

/// Restore the shell's byte streams, scope, call site, and worker parent on drop.
struct IoLoan<'s> {
    shell: &'s mut Shell,
    saved: Io,
    saved_scope: Scope,
    /// A panic unwinds past the frames that would give it back.
    saved_workers: WorkerParent,
    /// `Some` until `Drop` restores it.
    saved_site: Option<DisplacedSite>,
}

impl<'s> IoLoan<'s> {
    fn install(shell: &'s mut Shell, next: Io, scope: Scope, base: Provenance) -> Self {
        let saved = std::mem::replace(&mut shell.io, next);
        let saved_scope = std::mem::replace(&mut shell.scope, scope);
        let saved_site = Some(shell.local.audit.enter_site(base));
        let saved_workers = shell.local.worker_parent.clone();
        Self {
            shell,
            saved,
            saved_scope,
            saved_workers,
            saved_site,
        }
    }
}

impl Drop for IoLoan<'_> {
    fn drop(&mut self) {
        // The swap leaves the run's streams in the guard to close on drop.
        std::mem::swap(&mut self.shell.io, &mut self.saved);
        std::mem::swap(&mut self.shell.scope, &mut self.saved_scope);
        std::mem::swap(&mut self.shell.local.worker_parent, &mut self.saved_workers);
        if let Some(site) = self.saved_site.take() {
            self.shell.local.audit.restore_site(site);
        }
    }
}

/// Install `stdin` independently of the output sinks. Inherit shell sinks
/// when `sinks` is `None`; the [`Mooring`] governs terminal access.
pub(crate) fn build_run(shell: &Shell, sinks: Option<Streams<Sink>>, stdin: Source) -> Io {
    let Streams { stdout, stderr } = sinks.unwrap_or_else(|| Streams {
        stdout: shell.io.stdout.clone(),
        stderr: shell.io.stderr.clone(),
    });
    Io {
        stdin,
        stdout,
        stderr,
    }
}

/// Clear signal state, then compile and typecheck `src` against the live
/// session.
///
/// Return the root's live provenance with its checked program, so evaluation
/// installs the same file identity. Register before compiling: a nested module
/// load may register another source before the root's check finishes.
pub(crate) fn compile_run(
    shell: &mut Shell,
    src: &str,
    origin: &crate::source::SourceOrigin,
) -> Result<(Arc<crate::ir::Toplevel>, Provenance), Box<StaticDiagnostics>> {
    crate::process::clear();
    let (file, root) = shell.register_root(origin, src);

    #[cfg(debug_assertions)]
    let t_seed = std::time::Instant::now();
    let schemes = shell.session_schemes();
    #[cfg(debug_assertions)]
    let n_bindings = schemes.bindings.len();
    #[cfg(debug_assertions)]
    crate::dbg_trace!(
        "shell",
        "session_schemes: {n_bindings} names in {:?}",
        t_seed.elapsed()
    );

    #[cfg(debug_assertions)]
    let t_tc = std::time::Instant::now();
    let outcome =
        crate::shell::load::compile_source(src, origin, file, schemes, Unit::Script, shell);
    #[cfg(debug_assertions)]
    crate::dbg_trace!(
        "shell",
        "compile_and_typecheck: {n_bindings} bindings, {} src bytes in {:?}",
        src.len(),
        t_tc.elapsed()
    );
    // A refusal owns its diagnostic text; the registry keeps the root too.
    let top = Arc::new(outcome.map_err(|error| {
        Box::new(StaticDiagnostics::Compile(
            error.reject(crate::source::Source::from_text(origin.clone(), src)),
        ))
    })?);

    Ok((top, root))
}

/// A run's root register: its origin at 1:1.
fn resolved_base(run: &Run) -> Provenance {
    Provenance::resolved(
        match &run.program {
            Program::Source(_) | Program::Check(_) => run.origin.to_string(),
            Program::Hook { name, .. } => name.fault_label(),
        },
        crate::source::CallSite {
            script: run.origin.to_string().into(),
            line: 1,
            col: 1,
        },
    )
}

/// Run `body` in the supplied frame and restore the shell afterward.
pub(crate) fn run_framed(
    mooring: &Mooring,
    shell: &mut Shell,
    next: Io,
    run: &Run,
    wall: Option<Deadline>,
    site: Provenance,
    body: impl FnOnce(&Mooring, &mut Shell) -> Settled<Value>,
) -> End {
    let boundary = site.span().is_some();
    let guard = IoLoan::install(shell, next, Scope::clone(&mooring.home), site);
    let shell = &mut *guard.shell;

    // A trail opened by this run reports the deputy prefixes of the stack it runs under.
    shell.audit_deputy_prefixes();
    let ending = shell.base(&mooring.home, |shell| {
        let result = if run.last {
            gathered(
                WorkerGroupOwner::Gather,
                &mooring.home,
                mooring.cleanup_grace,
                shell,
                |shell| body(mooring, shell),
            )
        } else {
            body(mooring, shell)
        };
        // Disarm the deadline and await an already claimed firing before the
        // closing poll reads the final cause.
        if let Some(claimed) = wall.and_then(Deadline::disarm) {
            claimed.wait();
        }
        result
    });

    // Emit notices for settled source runs before restoring streams so they
    // use this run's sinks and precede its report.
    if boundary && !matches!(ending, End::Panic(_)) {
        shell.emit_ready_boundary_notices(mooring);
    }

    drop(guard);

    ending
}

impl Shell {
    /// Send large-binding warnings and guest session news to stderr. Defer
    /// draining reap notices and pruning bindings until a surface sink is installed.
    fn emit_ready_boundary_notices(&mut self, mooring: &Mooring) {
        // Expiry runs even without a surface sink; the ledger holds its notices.
        self.session.workers.sweep_retention();
        for notice in self.session.bindings.take_large_binding_notices() {
            let _ = self.write_stderr(format!("{notice}\n").as_bytes());
        }
        let notices =
            crate::process::domain::session().map_or_else(Vec::new, Session::take_notices);
        if !notices.is_empty() {
            let _ = self.write_stderr(news::lines(&notices).as_bytes());
        }
        if mooring.surface.is_none() {
            return;
        }
        for reap in self.take_worker_reap_notices() {
            mooring.surface_data(Notice::Reap(reap).to_surface());
        }
        let pruned = self.session.bindings.prune(&mut self.env);
        if !pruned.is_empty() {
            mooring.surface_data(Notice::Prune(pruned).to_surface());
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
pub(crate) mod tests;
