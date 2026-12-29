# The shell is the model's only effectful tool

**The model's only effectful tool is the shell: spawning, messaging, scheduling, pinning, replying and calling an MCP server are ral builtins, answered by the host's enquiry handler.**

## Why

- A harness act as a builtin is typed, so a malformed call is refused from the same scheme the checker reads, before it reaches the host ([[design/builtins|builtins]]).
- It composes with the rest of the language: the model binds a spawn's summary, maps `` exarch-agents `read `` over a list of names, and writes a spec as data instead of as a JSON schema.
- One provider tool means one dispatch table, one result shape and one place a call is recorded. The model reaches the host over the engine's enquiry channel ([[design/engine-protocol|engine-protocol]]), and the enquiry handler answers it.
- A tool call that was not offered is answered `unknown tool` and noted, never dispatched.

## Where

- `exarch/src/provider/tools.rs`: `Toolset` offers `RAL`, and `THINKING` (a relay that acts on nothing) under `--thinking-tool`; `--chat` offers none.
- `exarch/src/agent/tools.rs`: `dispatch` invokes `RAL` or `THINKING` only if offered, answering all other calls as unknown.
- `exarch/src/shell_eval/builtins/harness.rs`: the families `exarch-agents`, `exarch-schedules`, `exarch-pins`, `exarch-config`, `exarch-context`, and `mcp-list` and `mcp-call` ([[design/mcp|mcp]]), each answered by `Dispatch::enquire` (`exarch/src/agent/enquiry.rs`).
- Test: `an_unoffered_tool_is_answered_as_unknown_and_noted` (`exarch/src/agent/exchange/tests/unoffered.rs`).

## See also

[[design/agents|agents]], [[design/exarch-architecture|exarch-architecture]], [[map/exarch/builtins|builtins]], [[map/exarch/tools|tools]].
