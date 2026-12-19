---
generated_at_commit: dbb9e994d13b56b9476a77a1a14a493f7db25245
generated_at_date: 2026-12-19
covers_paths: [exarch/src/agent/tools.rs, exarch/src/agent/tools/, exarch/src/agent/spawn.rs, exarch/src/agent/spawn/, exarch/src/agent/enquiry.rs, exarch/src/agent/enquiry/]
---

# Map: exarch / tools

**`ral` is exarch's one provider tool, with `thinking` beside it under a hidden flag; `provider/tools.rs` advertises, `agent/tools.rs` dispatches and `agent/spawn.rs` launches.** Every other harness affordance is a ral builtin reached by writing ral inside `ral` ([[invariants/the-shell-is-the-only-tool|the-shell-is-the-only-tool]], [[map/exarch/builtins|builtins]]).

- `provider/tools.rs`: `ToolSpec` (name, description, schema function) with the statics `RAL` and `THINKING`; `RAL_TOOL` names the tool every agent is offered. `Toolset` is a `Copy` slice of specs: `Toolset::offered(thinking)` is `ral`, plus `thinking` when asked, and `Toolset::default()` is empty (`--chat`). Also `CALL_TIMEOUT_SECS` (60), the default of `ral`'s optional `timeout_secs`, and `DESCRIPTION_MAX`.
- `agent/tools.rs`: `dispatch` matches an offered name to its module and answers unknown for any other; `required_str` and `input_error` word every malformed input the same way.
- `agent/tools/ral.rs`: the `ral` call. Its input is a required `command` and a required one-line `description`; `timeout_secs` is optional. It evaluates through `Agent::ral` and [[map/exarch/shell-eval|run_shell]], using `AgentLog` to record dispatch and completion ([[internals/agent-lifecycle|agent-lifecycle]]).
- `agent/tools/thinking.rs`: offered only under `--thinking-tool`; records its one field, `thought`, as a `Display::Thinking` and answers `relayed`.
- `agent/spawn.rs`: `Agent::launch` gives one agent its own joined thread, and `human_child` births the human's `/new` and `/branch` children through `Agent::born`, each engine booted at the launch's location. The `` exarch-agents `start `` enquiry asks the location for a child engine (`enquiry/agents.rs`) and launches helpers through the same `launch` ([[design/agents|agents]], [[map/exarch/agent|agent]]).
- **The advertised toolset is the dispatched set.** The fleet's `Launch` carries one `Toolset`; the provider request puts `Toolset::wire()` on the wire and `dispatch` asks `Toolset::contains` before invoking a tool, so an unadvertised name is answered `unknown tool` and noted. Pinned by `an_unoffered_tool_is_answered_as_unknown_and_noted` (`agent/deliberate/tests/unoffered.rs`).

## Enquiry handling

- `agent/enquiry.rs`: `Agent::ral` builds one `RunHost { enquiries, apply }` per call; `AgentEnquiries` reaches the agent's `Body` only through its loan, and `handle` decodes a request, dispatches it and syncs the record before answering. Verbs live in `enquiry/{agents,context,pins,schedules}.rs`, raising `crate::failure::*` via `Reason::host` and attaching situational hints via `Error::with_hint` ([[invariants/core-names-no-host|core-names-no-host]]).
- `Call` holds the call's committed `EnquiryAction`s: `commit_act` emits a `Display::HarnessCall` for every attempt and files a landed act for `Call::audit`, the sentence a failed run owes the model ([[map/exarch/shell-eval|shell-eval]]). Listings and reads commit none.
- Acts render as acts, not observations ([[design/transcript-graphic|transcript-graphic]]).
- `agent/index.rs`'s `BuiltinIndex` withholds from the prompt the verbs an agent can never use; the handler still checks authority.
