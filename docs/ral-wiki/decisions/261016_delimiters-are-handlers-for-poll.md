---
status: active
amended_by: [decisions/261020_gather, decisions/261105_the-error-record]
verified_at_commit: c6a023bd9
verified_at_date: 2026-12-20
anchors: [Escape, Stop, Break::stopped, Break::rank, final_poll, Shell::poll, Shell::scope, Mooring::home, convert_own_stop, StageObservation::names, Frame::Try, Frame::Cleanup, ExitCode]
---

# Delimiters are handlers for poll

**A stop is an escape owned by one scope node, not a catchable error, and every delimiter with an opinion about cancellation is a handler for `poll`.**

## Context

A cancellation is a fact about the environment, not a value a computation returns, so it is read, not delivered: a computation performs `poll` and halts on a nonzero response. If that halt were an ordinary error, `try` would launder it, a cleanup could do nothing (its first poll would raise the same condition again), and a worker or pipeline stage could not tell its own cancellation from its host's.

## Decision

- **Two sorts of halt.** An error is unlabelled and the nearest `try` takes it. An escape is consumed by one owner and passed by every other frame. `Break` is `Error | Escape`; `Escape` is `Exit n | Stopped { cause, owner, at }`, and a stop is minted only by `Break::stopped`. The cause chooses the stop's message and status and nothing else; the owner is the scope node that attains the join. `try`, `?`, `exits`, `attempt`, `retry`, `tolerate` and `passes` catch errors only ([[invariants/a-try-never-sees-a-stop|a try never sees a stop]]).
- **`poll` is one operation read at step boundaries and in sliced waits.** The delimiters that interpret it are a worker's base, a pipeline's collector, a guard's shield and the top of a run; `try` and `audit` pass a stop ([[design/effects-handlers|effects-handlers]], [[internals/cancellation|cancellation]]). Polling reads the current scope; a strike targets a node independently of that read. A shield replaces the current scope but is never struck.
- **The owner is the outermost node whose own flag attains the join.** This is a declared tie-break, not a record of who struck first, so a cause a collector writes on a stage an ancestor already carries renames nothing ([[decisions/260706_signals-are-causes|signals are causes]]).
- **Owners are argv builtins.** A run's top, a worker and a stage each run their body under one base whose return clause opens with a closing poll (`final_poll`): the owner's node is read once more after the body settled, so a stop that landed after the last poll is not lost. The join supersedes what the body ended in unless that ending outranks it or is the join itself.
- **Consumption is by name.**
  - A worker converts a `Cancelled` or `TimedOut` stop whose owner is any node but the session root into the handle's error (`Reason::Cancelled`, `Reason::TimedOut`); every other stop passes.
  - A pipeline's collector consumes a stop naming one of its stages, including a reader-gone stop raised by the stage's pipe sink. The delegated strike does not delegate consumption ([[decisions/260905_the-cut-is-at-the-write|the-cut-is-at-the-write]]).
  - A stop naming a host node, or none, is a top-level effect: no frame of the program interprets it, and the host reads it off the empty stack as `Ending::Stopped`, as it reads `exit n` as `Ending::Exited`.
- **A stop is level-triggered.** The condition is the node's flag, which only rises ([[invariants/cancellation-is-monotone|cancellation is monotone]]); consuming a stop clears nothing, so the next poll outside the consumer reads it again.
- **A guard's release runs shielded, then re-raises the halt it ran under** (law 3; [[decisions/261111_a-guard-acquires|a guard acquires]], [[invariants/a-strike-buys-one-grace|a strike buys one grace]]).
- **A pipeline's verdict is a fold by `Break::rank`.** A reader-gone stop naming a node contributes nothing (its owner is a collector above); then `Error < Exit < Stopped c`, stops ordered by cause, ties to the earlier stage. An escape out of a stage is a top-level effect in flight, so the collector tears the siblings down as it files it ([[decisions/260905_the-cut-is-at-the-write|the cut is at the write]], [[internals/pipeline-collector|pipeline collector]]).
- **The closed-stdout stop is unowned.** A write to the host's stdout whose reader left raises a `ReaderGone` stop naming no node, minted at each write and striking nothing; it renders to nothing and exits 141. It is caught by no `try`.
- **Panics are defects, not signals.** A panic unwinds to its machine's base; the top reports status 101 after restoring the run's checkpoint, and a collector tears its pipeline down with `Aborted`, no grace, and re-raises at the fold.
- **`par` is prelude code over `gather`**, which cancels and drains its children on every halt, a failure, an `exit` or a stop alike ([[decisions/261020_gather|gather]]).
- **`raise` of a caught record raises what it says**, so `try M { |e| raise $e }` is `M` to a program; a stop is never a record a program holds ([[invariants/raise-makes-a-claim|raise makes a claim]]).
- **Status is a function of the ending.** `ExitCode for Break` maps an error to its failure code, `exit n` to `n`, and a stop to its cause's code ([[invariants/status-is-a-function-of-the-ending|status is a function of the ending]]).

Which construct intercepts which halt is tabulated in [[design/control-operators|control operators]].

## Laws

1. `try (return V) H = return V`; `try (fail e) H = H e`; `try (esc ℓ) H = esc ℓ`, the third covering every stop and every `exit`.
2. `M ? N = try { M } { |_| N }`; `attempt` and `retry` inherit it. `exits` is the same handler for one cause, a listed asserted status, and `tolerate` and `passes` inherit that.
3. `guard (return V) N ≃ shield (N ; return V)` and `guard (halt σ) N ≃ shield (N ; halt σ)`.
4. A stop at a base is consumed only by its named owner, regardless of who struck the node.
5. `code(fail e) = e.failure_code()`; `code(exit n) = n`; `code(stop c) = c.failure_code()`; `code(panic) = 101`.

## Rejected

- **A stop as a catchable error.** `try` launders a cancel for one step, and a handler that settles without polling is caught at the top instead.
- **Ownership by the stop's kind or by cause equality.** Sound only while each kind has one owner on a chain; a name is one pointer.
- **Nearest node on a tie, with causes copied onto stage nodes.** A worker's lease `TimedOut` copied onto a stage inside it names the stage, and `await` would raise an uncatchable stop instead of the lease error.
- **One cell for the owner's node and the current scope.** A terminal loan would strike the shield, and a test could strike nothing but the current scope.
- **A shared wake in place of scope polls.** A sticky self-pipe shared by a stage and its pumps hangs two pollers and loses a re-arm that races a fire; one-shot watches never re-fire a shielded stage. A finite drain request is separate from scope cancellation ([[internals/output-capture-and-detachment|output capture and detachment]]).
- **The kernel as the reader-gone sentinel**, closing the collector's read end so `EPIPE` stops each writer. It hands the verdict to each tool's SIGPIPE disposition, and under a shield that death would be a process failure.
- **A strike for the closed-stdout stop.** Naming the final stage would make it forgivable; naming the run's node needs the node at every stdout write. Its condition is the kernel's broken pipe.
- **Deleting the closing poll.** It reports a key whose stages all survived it.
- **A panic as a stage's error.** A ral program recovering from a ral bug is the one recovery that is never right.

## Consequences

- The one stop a handler can meet is a worker's, converted into the awaiter's error.
- An `exit` in a worker reaches the run that awaits the worker (`await`, `race`) and no further; `poll` reads it as data; an unobserved worker's escape is data on its `done` card.

## Where

- `core/src/shell/runtime/flow.rs`: `Escape`, `Stop`, `Break::stopped`, `Break::rank`, `final_poll`, `ExitCode for Break`.
- `core/src/process/cancel.rs`: `Scope::poll`, `ScopeId`, `POLL_SLICE`; `core/src/shell/runtime/state/mod.rs`: `Shell::poll`, `Shell::shield`; `core/src/shell/runtime/mooring.rs`: `Mooring::home`.
- `core/src/shell/evaluator/machine.rs`: `Frame::Try`, `Frame::Acquire`, `Frame::Cleanup`.
- `core/src/shell/concurrency/birth.rs`: `convert_own_stop`; `core/src/shell/exec/pipeline/collect.rs`: `StageObservation::names`.
- Pinned by `no_delimiter_sees_a_stop` (core/src/shell/run/tests.rs), `a_collector_consumes_only_the_stops_that_name_its_stages` (collect/tests.rs), `sigint_is_not_caught_by_try`, `a_closed_stdout_is_a_stop_no_try_catches` (ral/tests/integration/cli/signals.rs).
