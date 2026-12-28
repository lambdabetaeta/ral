---
verified_at_commit: 5eeb5c91c
verified_at_date: 2026-12-24
anchors: [Shell::run, Shell::run_under, Engine::run, RunRequest, RunReport, Program, Mooring, IoLoan, compile_run, run_framed, run_phrases, dispatch_to_report]
---

# A run, end to end

**Every host evaluates a top-level program the same way: a run enters the shell, compiles under the run's wall, evaluates in a frame split into a fixed mooring and loaned streams, and reports one ending; hosts differ only in the request.**

A run is one synchronous call against a persistent `Shell`. The host-facing entry is `Shell::run`; the engine's own is `Shell::run_under`, which `Engine::run` enters under the scope the dispatch was given, so a cancel can land before the run's frame exists. No host reimplements evaluation: a front-end dispatches a `Run` through a transport and renders the `Report` it gets back ([[design/engine-protocol|engine-protocol]]).

## The request

- A `Run` is policy that crosses the protocol: a `Program`, its origin, the wall, the cleanup grace, the worker cap and title policy, the byte regime, the terminal request, stdin, the trail policy, `last` and `aside`.
- A `Program` is source text to run, source text to check, or a registered hook applied to first-order arguments. A hook is a value in the session's hook table, so a host conveys data, never closures.
- A `RunRequest<'a>` adds the run's surface sink, the session's deferred sink and a borrow of the foreground enquiry handler. These capabilities do not cross the protocol.

## The steps

1. **Entry.** For a run aside, `run_under` first makes a sibling shell with an empty environment, no handler, the empty grant and no room for a worker, so that all below happens there, the compiler's reading of modules included; it takes back only the source registry, since a block it returns may name a text registered there. A run that ends on a shell on which no machine is running sweeps that registry ([[invariants/a-text-lives-as-long-as-a-block-or-an-error-of-it|a-text-lives-as-long-as-a-block-or-an-error-of-it]]). `run_here` then forgets the run's picture of `PATH` (a command is located once per name within a run), ticks the session's two clocks for a source run, whether or not it later compiles ([[internals/binding-leases|binding-leases]]), checkpoints `(env, context)` and the binding ledger that annotates `env`, opens a trail scope when the request asks for one, and runs everything below under `catch_unwind`. The trail scope is held outside the `catch_unwind` because the checkpoint does not cover the audit state.
2. **Frame and wall.** `dispatch` mints the run's foreground scope as a child of the scope it was entered under, so a wall or interrupt never reaches a loose session worker ([[internals/cancellation|cancellation]]), and arms the wall before compiling: it bounds the whole run, compile and typecheck included. A wall is a `TimedOut` stop, not a separate flag.
3. **Resolve the program.**
   - `compile_run` registers the root text, then compiles and typechecks against the live session's schemes ([[internals/compilation-ladder|compilation-ladder]]). A refusal is `RunReport::Static` carrying the compile `Rejection`; the `Rejection` holds the text ([[invariants/a-diagnostic-is-sent-rendered|a-diagnostic-is-sent-rendered]]). A check returns `RunReport::Checked` here and evaluates nothing; reaching evaluation is what renews a lease.
   - A hook is looked up by name; a missing one is a `Static` host error. The hook's registered policy decides capture and terminal authority, and an `aside` hook runs on a sibling shell joined to the session, so nothing flows back.
4. **Moor and loan.** `run_built` mints capture buffers if asked, picks the stdin source (an inherited stdin reads the process's only in a session that owns the console, else empty), and builds the `Mooring`: what the run fixes once (surface, deferred sink, enquiry handler, foreground scope, cleanup grace, worker cap and title policy, terminal authority). It is an owned local on this stack frame, so an outer run's mooring returns when the frame ends. What changes during the run is taken on loan: the byte streams, the current cancel scope and the call-site register.
5. **Evaluate.** `run_framed` installs the loan through `IoLoan`, which restores it on `Drop`, and calls the body as the run's base: `run_phrases` over the checked program for a source run, or `apply` of the resolved hook ([[internals/evaluator-machine|evaluator-machine]]). Each `let` is written to `shell.env` as its `Define` lands; there is no install step after the run ([[invariants/a-failed-run-keeps-its-bindings|a-failed-run-keeps-its-bindings]]).
6. **Close.** With `last`, the body is a gather's: its workers are joined, or cancelled and drained, before the base returns ([[invariants/a-loose-workers-ending-is-never-the-runs|a-loose-workers-ending-is-never-the-runs]]). The wall is then disarmed, and the base's closing poll reads the run's scope once more, so a stop that landed after the body's last poll is not lost. The result folds into one ending: value, error, exit, stop or panic.
7. **Ready boundary.** A source run that did not panic does its housekeeping while its frame is still installed, so everything rides the run's own streams and precedes its report: settled workers past retention are swept; large-binding warnings and session news go to stderr; and, only when the run has a surface sink, reaped workers are reported and expired leased bindings are pruned from `env`, each as a notice.
8. **Report.** `IoLoan` drops and restores the streams. `RunReport::Ran` carries the ending, the compact file for a single command, and any captured bytes. `run_here` closes the trail scope and attaches its observations; a panic closes it and discards them, restores `(env, context)` and the binding ledger to the entry checkpoint and reports `Ran` with a panic ending ([[invariants/a-loan-restores-on-unwind|a-loan-restores-on-unwind]]).
9. **Projection.** `Engine::run` calls `into_report`, the one lossy step to the protocol: the value becomes first-order data (a block or handle in it becomes a placeholder, and `rendered` a note; the run has not failed), and any other ending is rendered in core against the texts the error holds. `protocol::Ending` carries the value, an error's fact or a stop's cause ([[design/endings|endings]]).

## How hosts differ

- The REPL dispatches `Run::foreground` on the identity transport: inherited streams, the terminal leased, stdin inherited, no wall. Plugin hooks, the prompt and `pre-exec`, `chpwd` and `post-exec` are `Program::Hook` dispatches of their own ([[map/repl/loop|loop]]).
- Batch dispatches the script as one run with `last` set, inherited streams, terminal access keyed to whether it owns the terminal, `Program::Check` under `--check`, and the trail under `--audit` ([[map/repl/startup|startup]]).
- exarch's tool call is `Run::captured` with a wall, a two-second cleanup grace, a worker cap, a required worker title and `CapturePolicy::Off` for the trail, drained through `dispatch_to_report` against the call's host ([[map/exarch/shell-eval|shell-eval]]). The session's host-installed grant layers are the sandbox, not a source-level `grant` the model could leave ([[design/exarch-architecture|exarch-architecture]]); how an agent holds and lends the shell across calls is [[internals/agent-lifecycle|agent-lifecycle]].

## See also

[[map/core/shell-state|shell-state]] (the shell's state by lifetime), [[map/core/engine-protocol|engine-protocol]], [[design/audit|audit]].
