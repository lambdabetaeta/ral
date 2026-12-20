# Control commits belong to record and bus

**Only exarch's `record` and `bus` modules construct a control commit, so a control line is appended and its folds stepped in one place.**

## Why

A control commit is one log line that steps an agent's `Mail`, `Schedules` and `Model` folds. If any other module could build one, a fact could be appended without stepping its fold, or the fold stepped without an append, and replaying the log would no longer reproduce the live state ([[invariants/replaying-the-log-rebuilds-the-live-state|replaying-the-log-rebuilds-the-live-state]]).

## Where

- `ControlState` has private fields and exposes only shared borrows of its components outside `record`; `ControlState::{open, step}` stay inside `record` (`exarch/src/record/control.rs`).
- `control_commits_belong_to_record_and_bus` (`lint/tests/arch/exarch_layering.rs`) rejects production calls to `commit_to` outside `record` and `bus`. In `bus`, `Txn::{commit, post_with}` supply the mutable cell state to the seam (`exarch/src/bus/mailbox.rs`).

## See also

[[design/agents|agents]], [[invariants/exarch-is-a-dag|exarch-is-a-dag]], [[internals/session-record|session-record]].
