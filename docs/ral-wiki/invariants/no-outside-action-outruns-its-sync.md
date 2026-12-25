# No outside action outruns its sync

**A model attempt, shell dispatch, durable acknowledgement or released result waits for its deciding line to be certified, and certification does not admit a new effect.**

## Why

- A line is readable after append but provisional: the watermark covers only the prefix captured before the flush, and appends proceed during it. A failed sync makes a written post uncertain, not safe to resend.
- New effects check writer health, openness, attachment, seals and scope after any blocking sync. Agent-initiated refreshes, catalog requests and meter reads need admission but no certification.
- Drawing may show provisional lines. A front end asks for the line it needs where it releases it: printing a headless reply, saving a model choice, copying, exporting, walking a settled Synod job.
- A close, dismiss, clear or rebind is certified before any scope it ends is cancelled.

## Where

- `Run::{certify, with_admission}` (`exarch/src/bus/run.rs`); `Agent::round_trip` (`exarch/src/agent/deliberate.rs`); `AgentLog::begin_tool_call` (`exarch/src/bus/session.rs`); `Dispatch::agent_read` (`exarch/src/agent/enquiry/agents.rs`); `Port::certify` (`exarch/src/port.rs`); `AgentAddress::finish_close` (`exarch/src/bus/mailbox/decision.rs`).
- Tests: `certification_ignores_appends_during_a_flush_and_covered_joins_add_no_boundary` (`exarch/src/bus/seam/tests.rs`), `a_cut_during_dispatch_certification_does_not_admit_the_shell_effect` (`exarch/src/agent/shell/tests.rs`), `post_sync_failure_is_queued_possibly_read_and_never_safe_to_resend` (`exarch/src/bus/mailbox/tests/sync.rs`), `a_headless_reply_is_not_printed_when_its_line_cannot_be_certified` (`exarch/src/headless/tests.rs`), `a_model_choice_is_saved_only_after_its_line_is_certified` (`exarch/src/tui/model_picker/tests.rs`), `a_job_whose_settlement_is_not_certified_is_not_walked_and_says_so` (`desktop/src/assistant/attend/tests.rs`).

## See also

[[a-writer-failure-cuts-the-run|a writer failure cuts the run]], [[a-commit-is-published-under-its-append]], [[one-lock-surrounds-the-run]], [[internals/session-record|session-record]].
