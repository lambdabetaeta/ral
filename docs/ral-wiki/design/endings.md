# Endings

**Every ending is one `Ending` with typed projections per observer; a worker's lifetime is independent of its failure, and a run's status is a function of its ending.** `Ending` describes every ending; an exit case is what a program reads of one as data.

## The type and its projections

```text
Ending<V, F, S> = Ok(V) | Err(F) | Exited(u8) | Stopped(S) | Panic(String)
End             = Ending<Value, Error, Stop>            the machine's own
Done            = Ending<(), ErrorRecord, CancelCause>  worker events and listings
wire Ending     = Ending<FOValue, ErrorFact, CancelCause>
exit case α     = `ok α | `err ErrorRecord | `exited Int | `stopped CancelCause
```

- An exit case (`exit_case_ty`, `exit_case`) is what a `guard` release reads, with `α = Unit`, and what `poll`'s `ready.outcome` carries, with the block's value: `Ending` without `panic`, under its tag table; a unit test pins the closed type to `Done`'s without `panic`. The machine builds a release's from the borrowed body outcome and keeps that outcome to restore after it ([[decisions/261111_a-guard-acquires|a-guard-acquires]]).
- `Stop { cause, owner, at }` keeps the scope that may consume a stop and the location it unwound through. Errors and stops stay distinct types because observers consume them differently.
- `Settled<T> = Result<T, Break>` is the machine's currency in flight, not another ending.
- One tag table names `ok`, `err`, `exited`, `stopped` and `panic` for data and checker labels.
- A caught run panic is the `Panic` ending with the entry checkpoint restored and capture and trail discarded. `Report::Faulted` means only that the report was lost: what ran is unknown.
- A failure appears as `ErrorFact` on the wire, whose `message` (including any resolved `WitnessSite`) and `status` are derived from its reason, and as `ErrorRecord` in `Done` and to a program ([[decisions/261105_the-error-record|the-error-record]]). A run whose value holds a handle or block ends `Ok`: each crosses as an `` `opaque `` placeholder, and the report's `rendered` is a note.
- `Report::Ran` holds the rendering and run context outside the cases; hosts pass it whole. `Ok` carries no status, since a returning run exits 0.
- The wire and Unit encodings are in [[map/core/engine-protocol|engine-protocol]].

## Who consumes what

| Observer | `ok` | `err` | `exited` | `stopped` | `panic` |
|---|---|---|---|---|---|
| Run top (`End`) | value | error | byte | `Stop` | text |
| Wire ending | `FOValue`, placeholders where not data | record | byte | cause | text |
| `poll`'s `ready.outcome` | data | record, including a converted own stop | byte | foreign: cause | resume unwind |
| `audit B` | data | record | passes, trail dropped | passes, trail dropped | unwind |
| `guard` release (exit case) | Unit | record | byte | cause | no release |
| `await`, `race` winner, gather join | return | raise | raise | raise | resume unwind |
| Worker `done`, `workers` row (`Done`) | Unit | record | byte | cause | text |
| Pipeline collector | last value | ranked verdict | tears siblings down, ranks | forgives by stage name; foreign: tears down, ranks | tears down, resumes at the fold |
| Host exit | 0 | failure code | chosen byte | cause's code | 101 |

`first-settled` and `is-done` never inspect an ending. A worker's base converts an in-session `cancelled` or `timed out` stop to its own error before these observations; every other stop remains an escape ([[decisions/261016_delimiters-are-handlers-for-poll|delimiters-are-handlers-for-poll]], [[design/control-operators|control-operators]]). Hosts word and draw each ending in their own presentation, mapped in [[map/core/engine-protocol|engine-protocol]], [[map/exarch/cards|cards]] and [[map/repl/loop|loop]].

## One rendering, one status

**`Ending::render` supplies the diagnostic and hosts print it verbatim.** `Ok`, `Exited` and reader-gone stops draw nothing; `Err` and other stops draw carets or a compact report; `Panic` draws a spanless `run panicked: …`.

**A failure that reports success is unrepresentable.** Two traits split the family by whether success is in range. `FailureCode::failure_code` returns `NonZeroU8` for what can only fail: a cause, `Stop`, `Failure`, `Reason`, `Error`, `ErrorFact`, `ErrorRecord`. `ExitCode::code` returns `u8` for what may succeed: an `Ending` and a `Break`. `Report::code` delegates for a run and reads the stored `NonZeroU8` of a refused or faulted report. The process edge is `ExitCode::from(u8)`. Pinned by [[invariants/a-failure-never-exits-zero|a-failure-never-exits-zero]] and [[invariants/status-is-a-function-of-the-ending|status-is-a-function-of-the-ending]].

| Ending or reason | status |
|---|---:|
| `Ok` | 0 |
| `exit n`, `n` in `0..=255` (anything else is refused) | `n` |
| external `exited n` | `n` clamped into `1..=255` |
| external `signaled s`, not a cancellation | `128 + s`, clamped into `1..=255` |
| `not-found` | 127 |
| `not-runnable` | 126 |
| `raised` claim | the claim's status (1 for `fail`) |
| `timed-out` reason, `TimedOut` stop | 124 |
| `cancelled` reason, `Cancelled` stop | 143 |
| `Interrupted` stop | 130 |
| `Terminated` stop | 143 |
| `Aborted` stop | 131 |
| `ReaderGone` stop | 141 |
| `denied`, `io`, `invalid`, `evaluation`, `state`, `launch`, `protocol`, `host`, `invariant` | 1 |
| `Panic` | 101 |
| a run refused before evaluation | 2 for a parse failure, 1 for a type failure |

- A stop's code is the POSIX shell's for the signal its cause stands for: `128 +` SIGINT, SIGTERM (what `kill` sends), SIGQUIT or SIGPIPE; `TimedOut` is 124, as `timeout(1)`. A cause's code does not depend on whether it met a poll or a torn-down child.
- The clamp's floor is 1, not 0: a Windows `NTSTATUS` read as `i32` may be negative, and a failed command must not become success. `Failure::Exited` keeps its raw `i32` for the message and the denial and limit hints.
- `exit` refuses a number outside `0..=255` rather than clamping, which would silently change a chosen number. `fail` takes text and `raise` reports the record's own claim.
- In code the table is `FailureCode for Reason` and `for CancelCause`, with `Error`, `ErrorFact` and process failures delegating and `ErrorRecord` storing its status. `Reason::stopped` maps the two causes a worker converts, `Cancelled` and `TimedOut`, to their reasons, so a converted stop takes its code and words from the table.
- `exited n` is an ending (the computation ran `exit n`) and, separately, a `Failure` of a process (`process [.., failure: exited n]`); it is not a `Reason`.
- Signal handlers call `failure_code`, which allocates and locks nothing; `Signal::of_status` decodes a status to a signal only where a supervisor left no word ([[invariants/the-ending-is-amended-where-it-is-reaped|the-ending-is-amended-where-it-is-reaped]]).
- A command-audit observation's status is `u8`, since a command can succeed.

## Three lifetimes

| Work | Does its failure count? | When it stops |
|---|---|---|
| WorkerGroup: a gather or worker body's children | yes | the owner joins on return, cancels and drains on halt |
| Loose session `spawn` or `watch` | only an explicit `await`, `race` or `poll` observes it; batch tells of an unclaimed failure | a returning batch waits; a halting session takes it down |
| Top-level `detach` | no | outlives the session |

**Lifetime is independent of failure.** A run that asks for it (`Run.last`, which batch sets) waits for its loose workers inside its own frame, before its closing poll. Only a returning body enters the wait: it claims each unclaimed session worker in birth order, writes its stdout then stderr, and tells stderr of a failure (an error, a panic, a nonzero `exit`). The script keeps its own value and status; cancellation during the wait or a failed replay can still halt the run ([[invariants/a-loose-workers-ending-is-never-the-runs|a-loose-workers-ending-is-never-the-runs]], [[invariants/a-worker-ends-with-its-children|a-worker-ends-with-its-children]]).

- Taking workers down on return would make `spawn { write-report }; echo done` a timing race with silent data loss. Waiting gives a program a stable lifetime without making its independent workers an implicit success condition.
- A halt (`exit`, an uncaught failure, a stop, a panic) skips the wait, and session teardown takes the workers down. Short of a panic, it first tells of the workers that had already failed.
- The cost is explicit: a forgotten `spawn { serve }` holds a returning script open. Cancel it, halt the run, or `detach` an **external** meant to outlive the session; a ral block has no outlive form ([[invariants/nothing-outlives-its-session-but-detach|nothing-outlives-its-session-but-detach]]).

## A notice observes claim state

**A host announces a worker's `done` only if the worker is unclaimed at the instant it would announce.** A worker is unclaimed while `Running` or `Ready`; `Stopping` is claimed, and a consumed worker has no row.

- A claim before the check suppresses the announcement; a later `await` cannot retract one already made.
- The REPL checks at its next prompt and exarch at admission of the surfaced batch; batch, `-c` and stdin scripts announce no completion, only an unclaimed failure as the script ends.
- `Done::said` supplies every host's words. A worker is not a process, so its failure is not worded `exit N`.

See also [[internals/a-run-end-to-end|a-run-end-to-end]], [[design/failure|failure]], [[internals/cancellation|cancellation]]; `docs/SPEC.md` §8, §11, §13.4, §16.3.
