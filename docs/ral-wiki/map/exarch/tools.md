---
generated_at_commit: 8d010598a55ff435145ff7cdbacd5dab1c00f143
generated_at_date: 2026-12-20
covers_paths: [exarch/src/agent/tools.rs, exarch/src/agent/tools/, exarch/src/agent/spawn.rs, exarch/src/agent/spawn/, exarch/src/agent/enquiry.rs, exarch/src/agent/enquiry/]
---

# Map: exarch / tools

**`ral` is exarch's one provider tool, with `thinking` beside it under a hidden flag; `provider/tools.rs` advertises, `agent/tools.rs` dispatches and `agent/spawn.rs` launches.** Every other harness affordance is a ral builtin reached by writing ral inside `ral` ([[invariants/the-shell-is-the-only-tool|the-shell-is-the-only-tool]], [[map/exarch/builtins|builtins]]).

- `provider/tools.rs`: `ToolSpec` (name, description, schema function) with the statics `RAL` and `THINKING`; `RAL_TOOL` names the tool every agent is offered. `Toolset` is a `Copy` slice of specs: `Toolset::offered(thinking)` is `ral`, plus `thinking` when asked, and `Toolset::default()` is empty (`--chat`). Also `CALL_TIMEOUT_SECS` (60), the default of `ral`'s optional `timeout_secs`, and `DESCRIPTION_MAX`.
- `agent/tools.rs`: `dispatch` matches an offered name to its module and answers unknown for any other; `required_str` and `input_error` word every malformed input the same way.
- `agent/tools/ral.rs`: the `ral` call. Its input is a required `command` and a required one-line `description`; `timeout_secs` is optional. It evaluates through `Agent::ral` and [[map/exarch/shell-eval|run_shell]], using `AgentLog` to record dispatch and completion ([[internals/agent-lifecycle|agent-lifecycle]]).
- `agent/tools/thinking.rs`: offered only under `--thinking-tool`; records its one field, `thought`, as a `Display::Thinking` and answers `relayed`.
- `agent/spawn.rs`: `Agent::launch` starts the attending thread and attaches its record sink through `Emitter::attach_with`; `Terminal` publishes the terminal notices. `human_child` births `/new` and `/branch` children through `Agent::born`, each engine booted at the launch's location. The `` exarch-agents `start `` enquiry asks the location for a child engine (`enquiry/agents.rs`) and launches helpers through the same `launch` ([[design/agents|agents]], [[map/exarch/agent|agent]]).
- `LaunchConfig::tools` supplies the same `Toolset` to the provider request (`wire`) and to `agent/tools.rs` (`contains`).

## Enquiry handling

- `agent/enquiry.rs`: `Dispatch<'a>` implements `carrier::Host` for one shell call. It borrows the body mutably and the agent address and fleet immutably, delegates surface events to `SurfaceApplier` and routes decoded enquiries to `enquiry/{agents,context,pins,schedules}.rs` ([[invariants/core-names-no-host|core-names-no-host]]).
- `Dispatch::row` prepares `Display::HarnessCall` and `Forensic::HarnessResult`; `Dispatch::finish` returns the audit of committed `EnquiryAction`s and the worker births ([[map/exarch/shell-eval|shell-eval]]).
- Acts render as acts, not observations ([[design/transcript-graphic|transcript-graphic]]).
- `agent/index.rs`'s `BuiltinIndex` withholds from the prompt the verbs an agent can never use; the handler still checks authority.
