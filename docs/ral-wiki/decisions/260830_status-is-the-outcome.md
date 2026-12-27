---
status: active
amended_by: [decisions/261105_the-error-record]
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [ExitCode, Break, FailureCode]
---

# Status is the outcome

**A run's exit status is a pure function of its ending and is stored nowhere, so a returned false exits 0.**

## Context

A stored `$?` is a second copy of the ending. It needs writes at every site, a copy in the protocol, a slot in the run's panic checkpoint, and a reset on lambda entry, and it makes a returned `Bool` a verdict at the process boundary.

## Decision

- `status(Ok _) = 0`; an error's status is its failure code, derived from its reason ([[decisions/261105_the-error-record|the error record]]); `exit n` is `n`; a stop is its cause's code; a panic is 101 ([[invariants/status-is-a-function-of-the-ending|status is a function of the ending]]). The code table is in [[design/endings|endings]].
- Nothing records a status, so nothing folds back and nothing resets. A run that returns exits 0 whatever it returned, so a script whose last statement is `false` exits 0, as [[design/failure|failure]] has it: a `Bool` is data, not a verdict. A successful command's audit observation carries status 0 alongside its value.
- `try` and `?` write nothing to reach this rule; they handle failure only, never a `Bool`.

## Rejected

- **A clause `status(Ok(Bool false)) = 1`, keeping the old exit codes.** It would keep the one place where a `Bool` is again a verdict, the asymmetry this decision removes.

## Where

`impl ExitCode for Break` in `core/src/shell/runtime/flow.rs`; `ExitCode` and `FailureCode` in `core/src/fact/ending.rs`.
