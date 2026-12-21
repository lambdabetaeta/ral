# No outside action outruns its sync

**A model attempt, shell dispatch or durable acknowledgement waits for its deciding prefix to be certified, and certification does not admit a new effect.**

## Why

- A line is readable after append but provisional: the watermark covers only the prefix captured before the flush. A failed sync makes a written post uncertain, not safe to resend.
- New effects check writer health, openness, attachment, seals and scope after any blocking sync. Agent-initiated refreshes, catalog requests and meter reads need admission but do not themselves need certification.
- Drawing can observe provisional lines; releasing a durable result or reading a recorded status cannot.

## Where

- `Log::{ensure_synced, with_admission}` (`exarch/src/record/log.rs`); `Agent::round_trip` (`exarch/src/agent/deliberate.rs`); `AgentLog::begin_tool_call` (`exarch/src/record/session.rs`); `Dispatch::agent_read` (`exarch/src/agent/enquiry/agents.rs`).
- Tests: `certification_ignores_appends_during_a_flush_and_covered_joins_add_no_boundary` (`exarch/src/record/seam/tests.rs`), `a_cut_during_dispatch_certification_does_not_admit_the_shell_effect` (`exarch/src/agent/shell/tests.rs`), `post_sync_failure_is_queued_possibly_read_and_never_safe_to_resend` (`exarch/src/bus/mailbox/tests/sync.rs`).

## See also

[[a-failed-append-ends-the-session|a writer failure cuts the run]], [[a-commit-is-published-under-its-append]], [[internals/session-record|session-record]].
