# Raise makes a claim

**No value holds a failure's fact: `raise` of any record raises a claim that says what the record says, whether its status is asserted included.**

## Why

- A caught failure is plain record data. A witness hidden in a value could not survive a changed record or a seam (JSON, the wire), and a changed record would be indistinguishable from a hand-built one.
- Re-raising therefore restores neither the typed cause nor the hints the cause determined; the message, the status and whether it was asserted, as the program read them, are the failure. So `try M { |e| raise $e }` is `M` to a program.
- Status 0 is refused (a success is `return`), and a status above 255 is a decode refusal.

## Where

- `builtin_raise` decodes the record to an `ErrorRecord` and `ErrorRecord::claim` makes a `Reason::Raised` of one that asserts its status, else a `Reason::Relayed` (`core/src/shell/builtins/misc.rs`, `core/src/fact/error.rs`).
- Pinned by `a_raised_record_stands` (`core/src/shell/builtins/misc.rs`) and `tests/run/lang/raise-keeps-its-record.ral`.

## See also

[[decisions/261105_the-error-record|the error record]], [[decisions/261216_runtime-values-are-evaluated-data|runtime values are evaluated data]], [[invariants/no-live-handle-reaches-a-child|no live handle reaches a child]].
