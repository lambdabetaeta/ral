# Raise makes a claim

**No value holds a failure's fact: `raise` of any record raises the program's own claim, keeping frame, message, status and site.**

## Why

- A caught failure is plain record data. A witness hidden in a value could not survive a changed record or a seam (JSON, the wire), and a changed record would be indistinguishable from a hand-built one.
- Re-raising therefore restores neither the typed cause nor the hints the cause determined; the message and status the program read are the failure.
- Status 0 is refused (a success is `return`), and a status above 255 is a decode refusal.

## Where

- `claimed_fact` decodes the record to an `ErrorRecord` and `ErrorRecord::claim` makes a `Reason::Raised` (`core/src/shell/builtins/misc.rs`, `core/src/fact/error.rs`).
- Pinned by `a_caught_record_is_raised_as_a_claim_of_its_message` and `raise_of_a_hand_built_record_is_its_claim` (`core/src/shell/builtins/misc.rs`).

## See also

[[decisions/261105_the-error-record|the error record]], [[decisions/261216_runtime-values-are-evaluated-data|runtime values are evaluated data]], [[invariants/no-live-handle-reaches-a-child|no live handle reaches a child]].
