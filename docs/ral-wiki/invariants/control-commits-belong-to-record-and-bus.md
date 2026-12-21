# Control commits belong to record and bus

**Only `record` and `bus` may construct and append a control decision.**

## Why

- The authority to update durable folds belongs to `record`; `bus` owns the cells and updates their queues and lent inputs in the same decision. Other layers supply requests or data, not control lines.
- A decision leaves each attached queue in the order of its folded pending IDs, including loans. Holding participant cells in ascending agent ID order avoids cyclic waits.

## Where

- `ControlState::{open, step}` (`exarch/src/record/control.rs`), `RunLog::commit_with` (`exarch/src/record/seam.rs`), `Guards::lock` (`exarch/src/bus/mailbox/guard.rs`) and the control operations on `AgentAddress` (`exarch/src/bus/mailbox/decision.rs`).
- Architectural checks: `control_commits_belong_to_record_and_bus`, `control_entry_points_are_matched_as_items_and_imports_too` (`lint/tests/arch/exarch_layering.rs`).

## See also

[[one-judge-admits-every-line]], [[exarch-is-a-dag]], [[internals/session-record|session-record]].
