# exarch: an agent as a provider loop over one `ral` tool

**exarch is a provider loop whose only tool evaluates ral in one persistent session under host-installed grant layers, so the language supplies abstraction, confinement and audit.**

- **One tool.** The model is offered a single `ral` tool (`--thinking-tool` adds `thinking`, which touches nothing; `--chat` offers none); each call is one top-level run against the agent's persistent shell. exarch's builtins (`exarch-agents`, `find-files` and the rest) run inside that run ([[invariants/the-shell-is-the-only-tool|the-shell-is-the-only-tool]], [[map/exarch/builtins|builtins]]).
- **A picture reaches the model through the same tool.** A script draws it and calls `exarch-look`, which reads the file under the run's grant, where the shell is; the next request carries it ([[design/context|context]]). The host never opens the path.
- **The loop is provider round-trips**: render the context, stream a reply, run its tool calls, append the results; repeat until a reply has no tool call.
- **An agent is its log**: every enduring fact about it is a fold of its record ([[design/agents|agents]]).

## The sandbox is ral's

- The host pushes the profile's layers onto the engine's session at boot, and again after a yes to a change of a config file; every run evaluates beneath them. No source-level `grant { … }` can widen them.
- The boundary is the [[design/grant|grant]], authority attenuated by meet. External commands meet the same OS sandbox ral uses ([[design/two-enforcers|two-enforcers]]).
- exarch builds its layers from core's public grant values and shows them to the model in core's own `grant` rendering; it never destructures core's representation, so core may change it freely ([[map/exarch/policy|policy]]).

## The session is one evaluation context

- `let`, `cd` and environment persist across tool calls: each run's final state is installed onto the shell.
- Gists in the agent's own words bound a long session, and can be opened again ([[design/context|context]]).
- The shell may be on another machine, while the record and the keys stay here ([[design/places|places]]).
- A sub-agent starts from a snapshot of its parent's shell, and its changes never flow back ([[design/agents|agents]]).

## Why the shape works

The language already supplies what an agent needs, so exarch adds only provider transport and exchange orchestration:

- abstraction: the [[design/cbpv|block]];
- confinement: the [[design/grant|grant]];
- audit: the structural [[design/audit|trail]].

Captured data is never re-lexed, split or globbed, so a model driving the shell cannot confuse data, command name and source.

## See also

[[design/hash-addressed-editing|hash-addressed-editing]], [[internals/a-run-end-to-end|a run, end to end]], [[map/exarch|exarch]].
