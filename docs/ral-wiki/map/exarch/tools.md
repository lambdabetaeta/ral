---
generated_at_commit: 15bf21b56
generated_at_date: 2026-12-30
covers_paths: [exarch/src/agent/tools.rs, exarch/src/agent/tools/, exarch/src/agent/spawn.rs, exarch/src/agent/spawn/, exarch/src/agent/enquiry.rs, exarch/src/agent/enquiry/]
---

# Map: exarch / tools

**`agent/tools.rs` dispatches the `ral` tool; the shell's enquiry handler answers harness builtins, including helper launches.** See [[invariants/the-shell-is-the-only-tool|the-shell-is-the-only-tool]] and [[map/exarch/builtins|builtins]].

- `agent/tools.rs`: `dispatch` selects an advertised tool from `LaunchConfig::tools`; `required_str` and `input_error` handle malformed arguments. The `Toolset` request definitions are on [[map/exarch/provider|provider]].
- `agent/tools/ral.rs`: `parse_args` and `dispatch`, the call boundary through `AgentLog::{begin_tool_call, complete_tool_call}` and `Agent::ral` ([[map/exarch/shell-eval|shell-eval]], [[internals/agent-lifecycle|agent-lifecycle]]).
- `agent/tools/thinking.rs`: the optional thinking relay, recorded as `ViewEvent::Thinking`.
- `agent/spawn.rs`: `park` and `PendingAgent::{attach, admit, activate, abort}` hold thread and birth preparation; `helper`, `child` (which events start one through too) and `human_child` boot a child through `prepare` and launch it through `birth`; `live` and `finish` bound attendance and terminal notification ([[map/exarch/agent|agent]]).

## Enquiry handling

- `agent/enquiry.rs`: `Dispatch<'a>` implements `carrier::Host`, whose listener is the call's `SurfaceApplier`; `finish` leaves that deaf, so a worker that outlives its call writes no row. `row` makes an act's row; `finish` returns committed-act audit text and worker births.
- `agent/enquiry/allowed.rs`: `refusal`, the table of who may ask for what, and `decode`, the only maker of `Allowed`, which `answer` takes from a worker.
- `agent/enquiry/agents.rs`: `answer`, for whoever is the `Asker` (`agent/enquiry.rs`): the agent in its turn, or a worker; and `Dispatch::agent_reply`; `board.rs`, the same for the board; `config.rs`, `context.rs`, `give.rs`, `look.rs`, `mcp.rs`, `pins.rs` and `schedules.rs` answer their respective enquiry families. `mcp.rs` reads the token through `LaunchConfig::mcp_token`, waiting no longer than the exchange or the run's time, and writes and certifies a call's row before it lets the request go ([[design/mcp|mcp]]). `give.rs` judges the name, the giver and the sizes (`TEXT_LIMIT` a file, `MOST_IN_ALL` an exarchate), keeps the file in `app::FILES` of the exarchate and certifies its row before it answers ([[design/guest-machine|guest-machine]]).

See [[internals/session-record|session-record]] for the act rows and [[design/transcript-graphic|transcript-graphic]] for their rendering.
