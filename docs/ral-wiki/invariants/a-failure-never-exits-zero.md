# A failure never exits zero

**Every failure maps to a nonzero exit byte: a raw status outside `1..=255` clamps into that range, and `raise` refuses status 0.**

## Why

- A failed command whose status read 0 would be success to every caller. Windows reports `NTSTATUS` values as negative `i32`s, and a negative exit must still be a failure.
- The type carries the rule: what can only fail is projected to `NonZeroU8`, what may succeed to `u8`. `exit n` is a chosen ending, not a failure, so it may be 0.

## Where

- `FailureCode::failure_code` returns `NonZeroU8` for `CancelCause`, `Reason`, `Failure`, `ErrorFact` and `ErrorRecord` (`core/src/fact/ending.rs`).
- `failure_byte` clamps a raw `i32` into `1..=255` (`core/src/process/outcome.rs`).
- `raise` refuses a record with status 0 and one above 255 (`core/src/shell/builtins/misc.rs`); the data decoder for `NonZeroU8` refuses 0 (`core/src/data/datum.rs`).
- Tests: `raise_refuses_status_zero_with_advice_to_return`, `raise_of_a_negative_external_exit_keeps_the_status_its_record_reports` (`core/src/shell/builtins/misc.rs`).

## See also

[[design/endings|endings]] (the exit-status table), [[invariants/status-is-a-function-of-the-ending|status-is-a-function-of-the-ending]], [[decisions/261105_the-error-record|the-error-record]].
