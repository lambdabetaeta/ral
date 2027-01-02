# No outside action outruns its sync

**A model attempt, shell dispatch, durable acknowledgement or released result waits for its deciding line to be certified, and certification does not admit a new effect.**

## Why

- A line is readable after append but provisional: the watermark covers only the prefix captured before the flush, and appends proceed during it. A failed sync makes a written post uncertain, not safe to resend.
- New effects check writer health, openness, attachment, seals and scope after any blocking sync. Agent-initiated refreshes, catalog requests and meter reads need admission but no certification.
- Drawing may show provisional lines. A front end asks for the line it needs where it releases it: printing a headless reply, saving a model choice, copying, exporting, declaring a desktop job done.
- A close, clear or rebind is certified before any scope it ends is cancelled, while a dismissal, as a Stop, strikes what is in hand at once; a reply's line is certified before the script goes on.
- Taking a folder back waits twice: the asking is certified before anything is done, and the line that answers it before anyone is told.

## Where

- `Exarchate::{certify, with_admission}` (`exarch/src/exarchate/state.rs`); `Agent::round_trip` (`exarch/src/agent/exchange.rs`); `AgentLog::begin_tool_call` (`exarch/src/exarchate/agent_log.rs`); `await_reply` (`exarch/src/agent/enquiry/agents.rs`); `AgentDirectory::certify` (`exarch/src/agent_directory.rs`); `AgentAddress::finish` (`exarch/src/exarchate/mailbox/decision.rs`); `Agent::change_folders` (`exarch/src/agent/folder_host.rs`); `AgentMailbox::briefed` (`exarch/src/exarchate/mailbox/ops.rs`).
- Tests: `certification_ignores_appends_during_a_flush_and_covered_joins_add_no_boundary` (`exarch/src/exarchate/emitter/tests.rs`), `a_cut_during_dispatch_certification_does_not_admit_the_shell_effect` (`exarch/src/agent/shell/tests.rs`), `a_post_that_cannot_be_certified_fails_and_stays_queued` (`exarch/src/exarchate/mailbox/tests/sync.rs`), `a_headless_reply_is_not_printed_when_its_line_cannot_be_certified` (`exarch/src/headless/tests.rs`), `the_exarchate_saves_a_landed_switch_and_says_when_it_cannot` (`exarch/src/window/tests.rs`), `a_job_whose_settlement_is_not_certified_is_not_done_and_says_so` `a_disk_that_fails_leaves_the_folder_shown_as_shared` (`desktop/src/assistant/attend/tests.rs`), `a_folder_asked_back_is_not_shared_after_any_cut` (`exarch/src/host/tests/crash.rs`).

## See also

[[a-writer-failure-cuts-the-exarchate|a writer failure cuts the exarchate]], [[a-commit-is-published-under-its-append]], [[one-lock-surrounds-the-exarchate]], [[internals/session-record|session-record]].
