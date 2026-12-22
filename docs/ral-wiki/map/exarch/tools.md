---
generated_at_commit: c592b19a6
generated_at_date: 2026-12-22
covers_paths: [exarch/src/agent/tools.rs, exarch/src/agent/tools/, exarch/src/agent/spawn.rs, exarch/src/agent/spawn/, exarch/src/agent/enquiry.rs, exarch/src/agent/enquiry/]
---

# Map: exarch / tools

**`agent/tools.rs` dispatches the `ral` tool; the shell's enquiry handler answers harness builtins, including helper launches.** See [[invariants/the-shell-is-the-only-tool|the-shell-is-the-only-tool]] and [[map/exarch/builtins|builtins]].

- `agent/tools.rs`: `dispatch` selects an advertised tool from `LaunchConfig::tools`; `required_str` and `input_error` handle malformed arguments. The `Toolset` wire definitions are on [[map/exarch/provider|provider]].
- `agent/tools/ral.rs`: `parse_args` and `dispatch`, the call boundary through `AgentLog::{begin_tool_call, complete_tool_call}` and `Agent::ral` ([[map/exarch/shell-eval|shell-eval]], [[internals/agent-lifecycle|agent-lifecycle]]).
- `agent/tools/thinking.rs`: the optional thinking relay, recorded as `Display::Thinking`.
- `agent/spawn.rs`: `park` and `PendingOwner::{restore_timers, attach, admit, activate, abort}` hold thread and birth preparation; `helper` and `human_child` boot a child through `prepare` and launch it through `birth` and `dismiss` closes one; `live` and `finish` bound attendance and terminal notification ([[map/exarch/agent|agent]]).

## Enquiry handling

- `agent/enquiry.rs`: `Dispatch<'a>` implements `carrier::Host`, delegating surface events to `SurfaceApplier`. `row` prepares typed act rows; `finish` returns committed-act audit text and worker births.
- `agent/enquiry/agents.rs`: helper `launch`, `message`, `agent_stop`, `agent_dismiss`, `agent_reply` and `agent_read` (the certified status read); `context.rs`, `pins.rs` and `schedules.rs` answer their respective enquiry families.

See [[internals/session-record|session-record]] for the act rows and [[design/transcript-graphic|transcript-graphic]] for their rendering.
