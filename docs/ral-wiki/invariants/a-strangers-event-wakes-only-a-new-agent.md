# A stranger's event wakes only a new agent

**What an MCP server's events say is read only by an agent born for them, which reaches no other agent, and whose grant is never wider than that of the one that listens.**

## Why

Whoever may comment on an issue writes what the event says, and no wording keeps a model from obeying it. So what bounds the harm is what the reader can do. An agent with bindings, a conversation or wider rights must not read it, and the one that does must not be able to ask such an agent for anything, start another, or wake itself.

## Where

- The woken agent's shell is a fresh one under the grants that `Shell::grants_under` worked out where listening began, met with the launch's as every fresh engine's are (`exarch/src/agent/listen.rs`, `core/src/shell/grant/spawn.rs`). Its memory is `amnemon`.
- `Lineage::Woken` says in the log what it is, so a resume knows it too. `Dispatch::enquire` (`exarch/src/agent/enquiry.rs`) then answers `mcp-list`, `mcp-call`, `exarch-look`, `exarch-context` and `` `reply `` alone, and `Launch::helper` gives it no fuel.
- Its task comes from a `Sender::Wakeup`, to which no reply is owed: so its reply wakes nobody. The one that listens reads it by name, and decides itself what to make of it.
- `Agent::deliberate` (`exarch/src/agent/exchange.rs`) asks the model for no more than 25 answers since a person or an agent spoke to it (`Context::unasked`): counted over its life, or its own workers could keep it going.
- An event is written to the task as one line (`exarch/src/mcp/reply.rs`), so none can pose as the end of the events. No word of the server's is in what the one that listens is told.
- Pinned by the tests of `exarch/src/agent/listen/tests.rs`, `a_resume_misses_no_look_and_reopens_a_woken_agent_as_woken` (`exarch/src/agent/build/tests/resume.rs`) and `an_event_is_one_line_however_it_is_written` (`exarch/src/mcp.rs`).

What the grant leaves open stays open. A woken agent can read the environment that exarch was started in, less the providers' keys ([[invariants/a-provider-key-never-reaches-a-child|a-provider-key-never-reaches-a-child]]), and each `AGENTS.md`, the folder's and the person's own, for they are in its prompt, and send them wherever its grant lets it, if only to the one server: so a token there is within a stranger's reach. A token may allow more inside the server than was meant, and the person or the agent that reads the answer reads a stranger's words at second hand. A person who types `/branch` to a woken agent takes the events into a new session, under the launch's grants.

## See also

[[design/mcp|mcp]], [[design/agents|agents]], [[invariants/a-pushed-layer-only-narrows|a-pushed-layer-only-narrows]].
