# A failure never exits zero

**Every failure maps to a nonzero exit byte: an exit code that no byte holds is 255, and `raise` refuses status 0.**

## Why

- A failed command whose status read 0 would be success to every caller. Windows reports `NTSTATUS` values as negative `i32`s, and a negative exit must be neither success nor the "no" of 1.
- The type carries the rule: what can only fail is projected to `NonZeroU8`, what may succeed to `u8`. `exit n` is a chosen ending, not a failure, so it may be 0.

## Where

- `FailureCode::failure_code` returns `NonZeroU8` for `CancelCause`, `Reason`, `Failure`, `ErrorFact` and `ErrorRecord` (`core/src/fact/ending.rs`).
- `failure_byte` keeps a code in `1..=255` and makes any other 255 (`core/src/process/outcome.rs`).
- `raise` refuses a record with status 0 and one above 255 (`core/src/shell/builtins/misc.rs`); the data decoder for `NonZeroU8` refuses 0 (`core/src/data/datum.rs`).
- Tests: `raise_refuses_what_is_no_failure`, `a_raised_record_is_its_claim` (`core/src/shell/builtins/misc.rs`).

## See also

[[design/endings|endings]] (the exit-status table), [[invariants/status-is-a-function-of-the-ending|status-is-a-function-of-the-ending]], [[decisions/261105_the-error-record|the-error-record]].
