---
status: active
verified_at_commit: 324b75ddb617dea888588eee45431242be38f98d
verified_at_date: 2026-12-24
anchors: [Reason, Claim, HostCause, HostFailure, WitnessSite, ErrorFact, ErrorFact::record, ErrorRecord, FailureCode, Place, Provenance, Break::locate, DisplacedSite, Error, WireError]
---

# The error record

**A failure is one reason and one provenance; its message and code are projections, and a program reads only the projection.**

## Context

- A stored status duplicates the reason's Unix encoding and needs an agreement check on re-raise; a stored message can contradict the reason. Neither carries information the reason lacks.
- A reason is Rust's closed taxonomy of causes. A program that branched on it would bind itself to that taxonomy and the checker would carry its whole type. A program needs a wording and a status; the reason serves the wire, logs and hosts.
- Independently stamped names and spans can name different frames, and partial sites make observers relocate one failure at `done`, `poll` and `await` instead of observing it.
- A frame name read as the failed program words an external failure from invisible code with the wrong subject.
- Unwind notes encoded in hint strings suppress one another and cannot count discarded bytes.

## Decision

```text
ErrorFact   = [frame: String, reason: Reason, site: CallSite,
               witness: Option<WitnessSite>]                           -- Rust, Datum
ErrorRecord = [frame: String, message: String, status: 1..=255, asserted: Bool,
               site: [script: String, line: Int, col: Int]]            -- Datum + Typed
ErrorFact::record : ErrorFact → ErrorRecord
  message ↦ ErrorFact's Display (Reason's + WitnessSite's),
  status  ↦ FailureCode::failure_code,  asserted ↦ Reason::asserted

fail  : ∀ε α. [message: String, status: Int] → F^ε α   raises that Claim
raise : ∀ε α. ErrorRecord → F^ε α                      raises the record's own Claim
```

- **Errors are not values.** An error is the 0-ary operation `error_r()`, never held as a `Value`: in the machine it is `Err(e)`. Handlers (`try`, `poll`, `audit`, a `guard` release) replace it with a plain-data `ErrorRecord`; `raise` decodes a record into a claim, and a worker's failure crosses as an `ErrorFact` and re-raises live in `await`, never routed through a record value.
- **`Reason` is the one sum.** `process [program, failure]`, `timed-out`, `cancelled`, `raised Claim`, `relayed Claim` and the operational families `denied`, `io`, `invalid`, `evaluation`, `state`, `launch`, `protocol`, `host`, `invariant`; `Claim = [message, status]`. It is `Datum` but never `Typed`, so it never reaches the checker. Operational failures keep closed subjects and causes; downstream host failures cross as opaque `HostFailure { host, message, advice }` projected once through `HostCause` (`HostFailure::of`), keeping host error taxonomies out of core ([[invariants/core-names-no-host|core-names-no-host]]); only an authored failure is `Raised`. Source rejected before evaluation is always a static diagnostic (`LoadError`), never a runtime `Reason`. `Error::new` takes a `Reason` and accepts no implicit string.
- **A program reads the projection.** `ErrorRecord` is `ErrorFact::record()`, `[frame, message, status, asserted, site]`. Its `status` is non-zero by construction, and no type holds both a `Reason` and a `message`. `ErrorFact`'s `Display` is the `Reason`'s with any resolved boundary-admission `WitnessSite` (`Line(Count)` within the same live source file by `FileId`, or `At(CallSite)` otherwise), and the record's `message` is that wording (`$e[message]`; there is no `describe` builtin). A process failure takes `program`, the head as dispatched, as its subject; provenance never enters wording.
- **The code is `FailureCode for Reason`.** The table is in [[design/endings|endings]]. A worker's own stop becomes `timed-out` or `cancelled` through `Reason::stopped`. `fail` has no default status: the program that raises a failure chooses its code.
- **A status is asserted when a program chose it**: an external exited with 1 to 255, or a ral program claimed it. Every other is derived, a word of ral's for a signal, a missing program, a timeout, or an operation refused or gone wrong. Both kinds use 1, so the number cannot tell the "no" of `grep` from a grant that denies `grep`. `Reason::asserted` names every reason, so a new one must choose, and the record says the one bit: what a program can observe of a failure is in its record, or `try M { |e| raise $e }` would not be `M`.
- **`raise` of any record raises it as it stands** ([[invariants/raise-makes-a-claim|raise makes a claim]]). A record that asserts its status is `Raised`, any other `Relayed`. A caught record is plain data, so the typed cause is not restored. Status 0 is refused (use `return`) and a status above 255 is a decode refusal. Two names state two rules: fresh failure and re-raising have different arguments, and one name would need type-directed overloading.
- **One provenance, from the continuation.** `frame` names the innermost visible operation frame, the redex's own included, and is shown with the site. Visible means the span lies in a session source, so the baked prelude is invisible and `last []` names and sites the user's `last`. `Provenance { name, place }` and `Error`'s boundary witness share `Place` (`Live(Span) | Resolved(Box<CallSite>)`), so crossing a shell boundary resolves non-inherited spans once for both. `Break::locate` claims an unset provenance once, with name and span together. The current frame is one total register saved and restored with the continuation; its displaced value is an opaque `DisplacedSite` that only `restore_site` consumes. A failure no inner frame claims is sited at its run's start. Stops carry the same provenance, and a worker completes an unlocated error before publication, so `done`, `poll` and `try` around `await` receive identical records.
- **Report facts are not the value.** Stored hints, context and unwind facts (`Unwound { abandoned_tail, discarded }`) belong to one unwinding and are report-only; hosts attach situational advice at their call sites as stored hints (`with_hint`) or carry it in `HostCause::advice`, hints accumulate in attachment order, and none overrides another. A re-raised record drops them. A resolved site renders without a caret.
- **The record carries no output bytes, arbitrary payload or failure aggregation.** Audit keeps forensic bytes; domain outcomes are values.
- **The wire carries the fact.** `protocol::Ending` is `Ending<FOValue, ErrorFact, CancelCause>`; `Done` carries the `ErrorRecord`. An enquiry refusal carries its typed reason, context and hints but no provenance; the receiving operation supplies its own.
- **`exited n` is an ending and, separately, a process `Failure`.** The reason is `process [...]`, so the two never share a sum.

## Rejected

- **An opaque error type.** Records cross `try`, `poll`, `done` and the wire as ordinary data.
- **A runtime `Status` beside `Reason`.** Two isomorphic sums need conversions and add no information.
- **A default status for `fail`.** With 1, a program that gives up for any reason would say "no" to whoever reads its status as data.
- **A witness that lets `raise` restore the exact reason.** A caught failure is plain data, so a witness could not survive a changed record or a seam, and a changed record would be indistinguishable from a hand-built one.
- **Situational hints overriding reason hints.** It hid true advice: a sandbox denial hid the signal advice.

## Where

- `core/src/fact/error.rs`: `Reason`, `Claim`, `WitnessSite`, `ErrorFact`, `ErrorFact::record`, `ErrorRecord`, `ErrorRecord::claim`; `core/src/fact/error/host.rs`: `HostCause`, `HostFailure`; `core/src/fact/ending.rs`: `FailureCode for Reason`, `Reason::asserted`, `Done`.
- `core/src/error.rs`: `Error`, `Place`, `Provenance`, `Unwound`; `core/src/shell/load.rs`: `LoadError`; `core/src/shell/runtime/flow.rs`: `Break::locate`.
- `core/src/shell/runtime/audit.rs`: `DisplacedSite`, `enter_site`, `restore_site`.
- `core/src/shell/builtins/misc.rs`: `builtin_fail`, `builtin_raise`; `core/src/protocol.rs`: `WireError` (`From<Error>` and `into_error`), `Ending`.
- Pinned by `only_a_chosen_status_is_asserted` (error.rs), `a_raised_record_stands`, `raise_refuses_what_is_no_failure` (misc.rs).

See [[design/failure|failure]], [[design/endings|endings]], [[map/core/diagnostics|diagnostics]] and `docs/SPEC.md` §8.5–§8.6, §13.
